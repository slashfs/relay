use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nym_sdk::mixnet::{MixnetClient, MixnetMessageSender};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

#[derive(Debug, clap::Args)]
pub struct ProbeArgs {
    #[arg(long, default_value_t = 20)]
    n: usize,
    #[arg(long, default_value_t = 64)]
    size: usize,
}

fn report(name: &str, samples: &mut [Duration]) {
    samples.sort();
    let at = |p: f64| samples[((samples.len() as f64 - 1.0) * p).round() as usize].as_millis();
    println!(
        "RESULT {name} n={} p50_ms={} p95_ms={} max_ms={}",
        samples.len(),
        at(0.5),
        at(0.95),
        at(1.0)
    );
}

pub async fn probe(args: ProbeArgs) -> Result<()> {
    let mut selfie = MixnetClient::connect_new().await?;
    let addr = *selfie.nym_address();
    let mut samples = Vec::new();
    for i in 0..args.n {
        let tag = format!("{i}:");
        let mut payload = tag.clone().into_bytes();
        payload.resize(args.size.max(payload.len()), b'x');
        let started = Instant::now();
        selfie.send_plain_message(addr, payload).await?;
        'wait: loop {
            let msgs = timeout(Duration::from_secs(120), selfie.wait_for_messages())
                .await?
                .context("client closed")?;
            for m in msgs {
                if m.message.starts_with(tag.as_bytes()) {
                    break 'wait;
                }
            }
        }
        samples.push(started.elapsed());
    }
    report("self_send_roundtrip", &mut samples);
    selfie.disconnect().await;

    let mut server = MixnetClient::connect_new().await?;
    let server_addr = *server.nym_address();
    let mut listener = server.listener()?;
    tokio::spawn(async move {
        while let Some(mut stream) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let mut client = MixnetClient::connect_new().await?;
    let started = Instant::now();
    let mut stream = client.open_stream(server_addr, None).await?;
    stream.wait_established(Duration::from_secs(120)).await?;
    println!("RESULT stream_open_ms={}", started.elapsed().as_millis());
    let mut samples = Vec::new();
    let payload = vec![7u8; args.size];
    let mut buf = vec![0u8; args.size];
    for _ in 0..args.n {
        let started = Instant::now();
        stream.write_all(&payload).await?;
        timeout(Duration::from_secs(120), stream.read_exact(&mut buf)).await??;
        samples.push(started.elapsed());
    }
    report("stream_echo_roundtrip", &mut samples);
    Ok(())
}
