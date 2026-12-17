use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::Method;
use nym_sdk::mixnet::Recipient;
use nym_smolmix::Tunnel;
use tokio::sync::{Mutex, mpsc};
use tokio::time::timeout;

use crate::blob;
use crate::client::{Dialer, SseEvent, Tls, subscribe};

const MIB: usize = 1024 * 1024;
const OP_TIMEOUT: Duration = Duration::from_secs(1800);

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Via {
    Direct,
    Nym,
    Smol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Test {
    Rtt,
    Blob,
    Push,
    Soak,
    Conc,
    Poll,
    Wiki,
}

#[derive(Debug, clap::Args)]
pub struct BenchArgs {
    #[arg(long, value_enum)]
    via: Via,
    #[arg(long)]
    addr: Option<SocketAddr>,
    #[arg(long, default_value = "relay.spike")]
    host: String,
    #[arg(long)]
    pin: Option<String>,
    #[arg(long)]
    plain: bool,
    #[arg(long)]
    relay: Option<Recipient>,
    #[arg(long, default_value_t = 10)]
    surbs: u32,
    #[arg(long)]
    ipr: Option<Recipient>,
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        default_value = "rtt,blob,push,conc"
    )]
    tests: Vec<Test>,
    #[arg(long, default_value_t = 100)]
    n: usize,
    #[arg(long, default_value_t = 660)]
    soak_secs: u64,
    #[arg(long, value_delimiter = ',', default_value = "1,8,32")]
    conc: Vec<usize>,
    #[arg(long, value_delimiter = ',', default_value = "4,16")]
    blob_mib: Vec<usize>,
    #[arg(long)]
    wiki_addr: Option<SocketAddr>,
    #[arg(long, default_value = "/v2/stream/recentchange")]
    wiki_path: String,
    #[arg(long)]
    write_cap: Option<usize>,
    #[arg(long)]
    send_delay_ms: Option<u64>,
    #[arg(long)]
    no_conc_streams: bool,
}

fn pct(samples: &mut [Duration], p: f64) -> Duration {
    samples.sort();
    let idx = ((samples.len() as f64 - 1.0) * p).round() as usize;
    samples.get(idx).copied().unwrap_or_default()
}

fn summary(name: &str, samples: &mut [Duration]) {
    let n = samples.len();
    let p50 = pct(samples, 0.5);
    let p95 = pct(samples, 0.95);
    let max = samples.last().copied().unwrap_or_default();
    println!(
        "RESULT {name} n={n} p50_ms={} p95_ms={} max_ms={}",
        p50.as_millis(),
        p95.as_millis(),
        max.as_millis()
    );
}

async fn make_dialer(args: &BenchArgs) -> Result<Dialer> {
    let tls = if args.plain {
        None
    } else {
        Some(Tls::new(&args.host, args.pin.clone())?)
    };
    let started = Instant::now();
    let dialer = match args.via {
        Via::Direct => Dialer::Direct {
            addr: args.addr.context("--addr")?,
            tls,
        },
        Via::Nym => {
            let client = nym_sdk::mixnet::MixnetClientBuilder::new_ephemeral()
                .debug_config(crate::server::debug_config(args.send_delay_ms))
                .build()?
                .connect_to_mixnet()
                .await?;
            println!("client nym address {}", client.nym_address());
            Dialer::Nym {
                client: Arc::new(Mutex::new(client)),
                relay: args.relay.context("--relay")?,
                surbs: args.surbs,
                write_cap: args.write_cap,
            }
        }
        Via::Smol => {
            let mut builder = Tunnel::builder();
            if let Some(ipr) = args.ipr {
                builder = builder.ipr_address(ipr);
            }
            let tunnel = builder.build().await?;
            println!("smolmix ips {:?}", tunnel.allocated_ips());
            Dialer::Smol {
                tunnel: Arc::new(tunnel),
                addr: args.addr.context("--addr")?,
                tls,
            }
        }
    };
    println!(
        "RESULT transport_setup_ms={}",
        started.elapsed().as_millis()
    );
    Ok(dialer)
}

pub async fn bench(args: BenchArgs) -> Result<()> {
    let dialer = make_dialer(&args).await?;
    let started = Instant::now();
    let mut conn = timeout(OP_TIMEOUT, dialer.connect(&args.host)).await??;
    println!("RESULT connect_ms={}", started.elapsed().as_millis());
    let started = Instant::now();
    let pong = conn.text(Method::GET, "/ping", Bytes::new()).await?;
    println!(
        "RESULT first_request_ms={} body={pong}",
        started.elapsed().as_millis()
    );

    for test in &args.tests {
        let res = match test {
            Test::Rtt => rtt(&dialer, &args).await,
            Test::Blob => blobs(&dialer, &args).await,
            Test::Push => push(&dialer, &args).await,
            Test::Soak => soak(&dialer, &args).await,
            Test::Conc => conc(&dialer, &args).await,
            Test::Poll => poll(&dialer, &args).await,
            Test::Wiki => wiki(&dialer, &args).await,
        };
        if let Err(e) = res {
            println!("RESULT {test:?} failed: {e:#}");
        }
    }
    Ok(())
}

async fn rtt(dialer: &Dialer, args: &BenchArgs) -> Result<()> {
    let mut conn = dialer.connect(&args.host).await?;
    conn.text(Method::GET, "/ping", Bytes::new()).await?;
    let mut samples = Vec::with_capacity(args.n);
    for _ in 0..args.n {
        let started = Instant::now();
        timeout(OP_TIMEOUT, conn.text(Method::GET, "/ping", Bytes::new())).await??;
        samples.push(started.elapsed());
    }
    summary("rtt", &mut samples);
    Ok(())
}

async fn blobs(dialer: &Dialer, args: &BenchArgs) -> Result<()> {
    for &mib in &args.blob_mib {
        let len = mib * MIB;
        let mut conn = dialer.connect(&args.host).await?;
        let started = Instant::now();
        let resp = timeout(
            OP_TIMEOUT,
            conn.send(Method::GET, &format!("/blob/{len}"), Bytes::new(), None),
        )
        .await??;
        let headers = started.elapsed();
        let mut body = resp.into_body();
        let mut got = 0usize;
        let mut first = None;
        let read = async {
            while let Some(frame) = body.frame().await {
                let frame = frame?;
                if let Some(data) = frame.data_ref() {
                    if first.is_none() {
                        first = Some(started.elapsed());
                    }
                    if data
                        .iter()
                        .enumerate()
                        .any(|(i, b)| *b != blob::byte_at(got + i))
                    {
                        bail!("blob content mismatch at {got}");
                    }
                    got += data.len();
                }
            }
            Ok(())
        };
        timeout(OP_TIMEOUT, read).await??;
        let total = started.elapsed();
        if got != len {
            bail!("blob length {got} != {len}");
        }
        println!(
            "RESULT get_blob mib={mib} headers_ms={} ttfb_ms={} total_ms={} mib_per_s={:.3}",
            headers.as_millis(),
            first.unwrap_or_default().as_millis(),
            total.as_millis(),
            mib as f64 / total.as_secs_f64()
        );

        let payload = Bytes::from(blob::pattern(len));
        let expect = format!("{len} {}", blake3::hash(&payload).to_hex());
        let started = Instant::now();
        let reply = timeout(OP_TIMEOUT, conn.text(Method::PUT, "/blob", payload)).await??;
        let total = started.elapsed();
        if reply != expect {
            bail!("put reply {reply} != {expect}");
        }
        println!(
            "RESULT put_blob mib={mib} total_ms={} mib_per_s={:.3}",
            total.as_millis(),
            mib as f64 / total.as_secs_f64()
        );
    }
    Ok(())
}

async fn last_id(dialer: &Dialer, host: &str) -> Result<u64> {
    let mut conn = dialer.connect(host).await?;
    Ok(conn
        .text(Method::POST, "/events", Bytes::from("mark"))
        .await?
        .parse()?)
}

fn spawn_subscriber(
    conn: crate::client::Conn,
    last_event_id: Option<u64>,
) -> (
    mpsc::UnboundedReceiver<SseEvent>,
    tokio::task::JoinHandle<Result<usize>>,
) {
    spawn_stream(
        conn,
        "/events".to_owned(),
        last_event_id.map(|id| id.to_string()),
    )
}

fn spawn_stream(
    conn: crate::client::Conn,
    path: String,
    last_event_id: Option<String>,
) -> (
    mpsc::UnboundedReceiver<SseEvent>,
    tokio::task::JoinHandle<Result<usize>>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(subscribe(conn, path, last_event_id, tx));
    (rx, task)
}

async fn wait_for(rx: &mut mpsc::UnboundedReceiver<SseEvent>, id: u64) -> Result<SseEvent> {
    loop {
        let event = timeout(OP_TIMEOUT, rx.recv())
            .await?
            .context("stream ended")?;
        if event.seq() >= id {
            return Ok(event);
        }
    }
}

async fn push(dialer: &Dialer, args: &BenchArgs) -> Result<()> {
    let subscriber = make_dialer(args).await?;
    let mark = last_id(dialer, &args.host).await?;
    let (mut rx, _task) = spawn_subscriber(subscriber.connect(&args.host).await?, Some(mark));
    let mut poster = dialer.connect(&args.host).await?;
    let probe: u64 = poster
        .text(Method::POST, "/events", Bytes::from("probe"))
        .await?
        .parse()?;
    wait_for(&mut rx, probe).await?;
    let mut samples = Vec::with_capacity(args.n);
    let mut post_rtt = Vec::with_capacity(args.n);
    for i in 0..args.n {
        let started = Instant::now();
        let id: u64 = timeout(
            OP_TIMEOUT,
            poster.text(Method::POST, "/events", Bytes::from(format!("push {i}"))),
        )
        .await??
        .parse()?;
        post_rtt.push(started.elapsed());
        let event = wait_for(&mut rx, id).await?;
        samples.push(event.at.duration_since(started));
    }
    summary("push_latency", &mut samples);
    summary("push_post_rtt", &mut post_rtt);
    Ok(())
}

async fn soak(dialer: &Dialer, args: &BenchArgs) -> Result<()> {
    let subscriber = make_dialer(args).await?;
    let mark = last_id(dialer, &args.host).await?;
    let (mut rx, task) = spawn_subscriber(subscriber.connect(&args.host).await?, Some(mark));
    let mut poster = dialer.connect(&args.host).await?;
    let started = Instant::now();
    let mut expected = Vec::new();
    let mut seen = HashMap::new();
    while started.elapsed() < Duration::from_secs(args.soak_secs) {
        let id: u64 = poster
            .text(Method::POST, "/events", Bytes::from("soak"))
            .await?
            .parse()?;
        expected.push(id);
        let event = wait_for(&mut rx, id).await?;
        seen.insert(event.seq(), event.at);
        println!("soak t={}s event={id} ok", started.elapsed().as_secs());
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    println!(
        "RESULT soak secs={} events={} received={} stream_alive={}",
        started.elapsed().as_secs(),
        expected.len(),
        seen.len(),
        !task.is_finished()
    );
    let last_seen = *expected.last().context("no soak events")?;
    task.abort();
    drop(rx);

    let mut missed = Vec::new();
    for _ in 0..3 {
        let id: u64 = poster
            .text(Method::POST, "/events", Bytes::from("missed"))
            .await?
            .parse()?;
        missed.push(id);
    }
    let started = Instant::now();
    let (mut rx, _task) = spawn_subscriber(subscriber.connect(&args.host).await?, Some(last_seen));
    let mut resumed = Vec::new();
    for _ in 0..3 {
        let event = timeout(OP_TIMEOUT, rx.recv())
            .await?
            .context("stream ended")?;
        resumed.push(event.seq());
    }
    println!(
        "RESULT resume missed={missed:?} resumed={resumed:?} gapless={} reconnect_to_backlog_ms={}",
        resumed == missed,
        started.elapsed().as_millis()
    );
    Ok(())
}

async fn conc(dialer: &Dialer, args: &BenchArgs) -> Result<()> {
    for &k in &args.conc {
        let started = Instant::now();
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..k {
            let dialer = dialer.clone();
            let host = args.host.clone();
            set.spawn(async move {
                let started = Instant::now();
                let mut conn = dialer.connect(&host).await?;
                conn.text(Method::GET, "/ping", Bytes::new()).await?;
                anyhow::Ok(started.elapsed())
            });
        }
        let mut ok = Vec::new();
        let mut errors = 0;
        while let Some(res) = timeout(OP_TIMEOUT, set.join_next()).await? {
            match res {
                Ok(Ok(d)) => ok.push(d),
                Ok(Err(e)) => {
                    errors += 1;
                    eprintln!("conc error: {e:#}");
                }
                Err(e) => {
                    errors += 1;
                    eprintln!("conc join: {e}");
                }
            }
        }
        println!(
            "RESULT conc_requests k={k} ok={} errors={errors} wall_ms={}",
            ok.len(),
            started.elapsed().as_millis()
        );
        summary(&format!("conc_requests_k{k}_connect_and_ping"), &mut ok);
        if args.no_conc_streams {
            continue;
        }

        let mut streams = Vec::new();
        let mark = last_id(dialer, &args.host).await?;
        let mut open_errors = 0;
        let mut opens = tokio::task::JoinSet::new();
        for _ in 0..k {
            let dialer = dialer.clone();
            let host = args.host.clone();
            opens.spawn(async move { dialer.connect(&host).await });
        }
        while let Some(res) = opens.join_next().await {
            match res {
                Ok(Ok(conn)) => streams.push(spawn_subscriber(conn, Some(mark))),
                _ => open_errors += 1,
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        let mut poster = dialer.connect(&args.host).await?;
        let started = Instant::now();
        let id: u64 = poster
            .text(Method::POST, "/events", Bytes::from("fanout"))
            .await?
            .parse()?;
        let mut delivered = Vec::new();
        for (rx, _) in &mut streams {
            if let Ok(Ok(event)) = timeout(Duration::from_secs(120), wait_for(rx, id)).await {
                delivered.push(event.at.duration_since(started));
            }
        }
        println!(
            "RESULT conc_streams k={k} opened={} open_errors={open_errors} delivered={}",
            streams.len(),
            delivered.len()
        );
        summary(&format!("conc_streams_k{k}_fanout"), &mut delivered);
        for (_, task) in streams {
            task.abort();
        }
    }
    Ok(())
}

async fn poll(dialer: &Dialer, args: &BenchArgs) -> Result<()> {
    let waiter = make_dialer(args).await?;
    let mut poster = dialer.connect(&args.host).await?;
    let mut last = last_id(dialer, &args.host).await?;
    let mut wait_conn = waiter.connect(&args.host).await?;
    let mut samples = Vec::with_capacity(args.n);
    for i in 0..args.n {
        let path = format!("/wait/{last}");
        let held = tokio::spawn(async move {
            let res = wait_conn.text(Method::GET, &path, Bytes::new()).await;
            (wait_conn, res, Instant::now())
        });
        tokio::time::sleep(Duration::from_secs(4)).await;
        let started = Instant::now();
        let id: u64 = timeout(
            OP_TIMEOUT,
            poster.text(Method::POST, "/events", Bytes::from(format!("poll {i}"))),
        )
        .await??
        .parse()?;
        let (conn, res, at) = timeout(OP_TIMEOUT, held).await??;
        wait_conn = conn;
        let got: u64 = res?.parse()?;
        if got != id {
            bail!("long poll returned {got}, posted {id}");
        }
        samples.push(at.duration_since(started));
        last = id;
    }
    summary("poll_push_latency", &mut samples);
    Ok(())
}

fn field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":\"");
    let start = json.find(&pat)? + pat.len();
    let end = json[start..].find('"')? + start;
    Some(&json[start..end])
}

async fn wiki(dialer: &Dialer, args: &BenchArgs) -> Result<()> {
    let host = "stream.wikimedia.org";
    let addr = args.wiki_addr.context("--wiki-addr")?;
    let dialer = dialer
        .retarget(addr, Some(Tls::new(host, None)?))
        .context("wiki test needs --via direct or smol")?;
    let path = args.wiki_path.clone();
    let started = Instant::now();
    let (mut rx, task) = spawn_stream(dialer.connect(host).await?, path.clone(), None);
    let mut count = 0usize;
    let mut last: Option<SseEvent> = None;
    let mut max_gap = Duration::ZERO;
    while started.elapsed() < Duration::from_secs(args.soak_secs) {
        let Ok(Some(event)) = timeout(Duration::from_secs(120), rx.recv()).await else {
            println!(
                "RESULT wiki stream ended after {}s",
                started.elapsed().as_secs()
            );
            break;
        };
        if let Some(prev) = &last {
            max_gap = max_gap.max(event.at.duration_since(prev.at));
        }
        count += 1;
        if count % 100 == 0 || args.wiki_path != "/v2/stream/recentchange" {
            println!("wiki t={}s events={count}", started.elapsed().as_secs());
        }
        last = Some(event);
    }
    let last = last.context("no wiki events")?;
    println!(
        "RESULT wiki_soak secs={} events={count} max_gap_ms={} stream_alive={}",
        started.elapsed().as_secs(),
        max_gap.as_millis(),
        !task.is_finished()
    );
    task.abort();
    drop(rx);
    tokio::time::sleep(Duration::from_secs(30)).await;
    let started = Instant::now();
    let (mut rx, _task) = spawn_stream(dialer.connect(host).await?, path, Some(last.id.clone()));
    let first = timeout(OP_TIMEOUT, rx.recv())
        .await?
        .context("resumed stream ended")?;
    println!(
        "RESULT wiki_resume last_dt={} first_resumed_dt={} reconnect_ms={}",
        field(&last.data, "dt").unwrap_or("?"),
        field(&first.data, "dt").unwrap_or("?"),
        started.elapsed().as_millis()
    );
    Ok(())
}
