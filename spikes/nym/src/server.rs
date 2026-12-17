use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, put};
use bytes::Bytes;
use futures_util::stream::{self, Stream, StreamExt};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use hyper_util::service::TowerToHyperService;
use nym_client_core::client::base_client::storage::OnDiskGatewaysDetails;
use nym_sdk::mixnet::{
    EmptyReplyStorage, EphemeralCredentialStorage, MixnetClient, MixnetClientBuilder,
    MixnetClientStorage, OnDiskKeys, StoragePaths,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_rustls::TlsAcceptor;

use crate::blob;

const MAX_BLOB: usize = 64 * 1024 * 1024;

#[derive(Debug)]
struct AppState {
    log: Mutex<Vec<(u64, String)>>,
    tx: broadcast::Sender<(u64, String)>,
    subscribers: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct CountGuard(Arc<AtomicUsize>);

impl CountGuard {
    fn new(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(counter))
    }
}

impl Drop for CountGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug, clap::Args)]
pub struct ServeArgs {
    #[arg(long)]
    tls: Option<SocketAddr>,
    #[arg(long)]
    plain: Option<SocketAddr>,
    #[arg(long)]
    nym_dir: Option<PathBuf>,
    #[arg(long)]
    nym_ephemeral: bool,
    #[arg(long)]
    gateway: Option<String>,
    #[arg(long)]
    keys_only: bool,
    #[arg(long)]
    write_cap: Option<usize>,
    #[arg(long)]
    send_delay_ms: Option<u64>,
    #[arg(long, default_value = "relay.spike")]
    tls_name: String,
}

pub async fn serve(args: ServeArgs) -> Result<()> {
    let (tx, _) = broadcast::channel(1024);
    let state = Arc::new(AppState {
        log: Mutex::new(Vec::new()),
        tx,
        subscribers: Arc::new(AtomicUsize::new(0)),
        connections: Arc::new(AtomicUsize::new(0)),
    });
    let router = Router::new()
        .route("/ping", get(|| async { "pong" }))
        .route("/blob/{len}", get(get_blob))
        .route("/blob", put(put_blob))
        .route("/events", get(events).post(post_event))
        .route("/wait/{after}", get(wait_event))
        .layer(DefaultBodyLimit::max(MAX_BLOB))
        .with_state(Arc::clone(&state));

    let mut tasks = tokio::task::JoinSet::new();
    if let Some(addr) = args.tls {
        let acceptor = tls_acceptor(&args.tls_name)?;
        let listener = TcpListener::bind(addr).await?;
        println!("tls listening on {addr}");
        tasks.spawn(accept_tcp(
            listener,
            Some(acceptor),
            router.clone(),
            Arc::clone(&state),
        ));
    }
    if let Some(addr) = args.plain {
        let listener = TcpListener::bind(addr).await?;
        println!("plain listening on {addr}");
        tasks.spawn(accept_tcp(
            listener,
            None,
            router.clone(),
            Arc::clone(&state),
        ));
    }
    if let Some(dir) = args.nym_dir {
        let storage = if args.keys_only {
            Storage::KeysOnly(dir)
        } else {
            Storage::Full(dir)
        };
        tasks.spawn(serve_nym(
            storage,
            args.gateway,
            args.send_delay_ms,
            args.write_cap,
            router.clone(),
            Arc::clone(&state),
        ));
    } else if args.nym_ephemeral {
        tasks.spawn(serve_nym(
            Storage::Ephemeral,
            args.gateway,
            args.send_delay_ms,
            args.write_cap,
            router.clone(),
            Arc::clone(&state),
        ));
    }
    tasks.spawn(report(Arc::clone(&state)));
    while let Some(res) = tasks.join_next().await {
        res??;
    }
    Ok(())
}

async fn report(state: Arc<AppState>) -> Result<()> {
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    loop {
        tick.tick().await;
        println!(
            "state connections={} subscribers={} events={}",
            state.connections.load(Ordering::Relaxed),
            state.subscribers.load(Ordering::Relaxed),
            state.log.lock().map(|l| l.len()).unwrap_or_default(),
        );
    }
}

fn tls_acceptor(name: &str) -> Result<TlsAcceptor> {
    let certified = rcgen::generate_simple_self_signed(vec![name.to_owned()])?;
    let der = certified.cert.der().clone();
    println!("tls pin {}", crate::client::fingerprint(&der));
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(certified.key_pair.serialize_der().into());
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(vec![der], key)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

async fn accept_tcp(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    router: Router,
    state: Arc<AppState>,
) -> Result<()> {
    loop {
        let (tcp, _) = listener.accept().await?;
        tcp.set_nodelay(true)?;
        let router = router.clone();
        let tls = tls.clone();
        let guard = CountGuard::new(&state.connections);
        tokio::spawn(async move {
            let _guard = guard;
            match tls {
                Some(acceptor) => match acceptor.accept(tcp).await {
                    Ok(stream) => serve_conn(stream, router).await,
                    Err(e) => eprintln!("tls accept: {e}"),
                },
                None => serve_conn(tcp, router).await,
            }
        });
    }
}

#[derive(Debug)]
enum Storage {
    Full(PathBuf),
    KeysOnly(PathBuf),
    Ephemeral,
}

#[derive(Clone)]
struct KeysOnly {
    keys: OnDiskKeys,
    replies: EmptyReplyStorage,
    credentials: EphemeralCredentialStorage,
    gateways: OnDiskGatewaysDetails,
}

impl MixnetClientStorage for KeysOnly {
    type KeyStore = OnDiskKeys;
    type ReplyStore = EmptyReplyStorage;
    type CredentialStore = EphemeralCredentialStorage;
    type GatewaysDetailsStore = OnDiskGatewaysDetails;

    fn into_runtime_stores(
        self,
    ) -> (
        EmptyReplyStorage,
        EphemeralCredentialStorage,
        OnDiskGatewaysDetails,
    ) {
        (self.replies, self.credentials, self.gateways)
    }
    fn key_store(&self) -> &OnDiskKeys {
        &self.keys
    }
    fn reply_store(&self) -> &EmptyReplyStorage {
        &self.replies
    }
    fn credential_store(&self) -> &EphemeralCredentialStorage {
        &self.credentials
    }
    fn gateway_details_store(&self) -> &OnDiskGatewaysDetails {
        &self.gateways
    }
}

pub fn debug_config(send_delay_ms: Option<u64>) -> nym_sdk::DebugConfig {
    let mut config = nym_sdk::DebugConfig::default();
    if let Some(ms) = send_delay_ms {
        config.traffic.message_sending_average_delay = Duration::from_millis(ms);
    }
    config
}

async fn connect<S>(
    builder: MixnetClientBuilder<S>,
    gateway: Option<String>,
    send_delay_ms: Option<u64>,
) -> Result<MixnetClient>
where
    S: MixnetClientStorage + Clone + 'static,
    S::ReplyStore: Send + Sync,
    S::GatewaysDetailsStore: Sync,
    <S::ReplyStore as nym_sdk::mixnet::ReplyStorageBackend>::StorageError: Sync + Send,
    <S::CredentialStore as nym_sdk::mixnet::CredentialStorage>::StorageError: Send + Sync,
    <S::GatewaysDetailsStore as nym_sdk::mixnet::GatewaysDetailsStore>::StorageError: Sync + Send,
{
    let builder = builder.debug_config(debug_config(send_delay_ms));
    let builder = match gateway {
        Some(gateway) => builder.request_gateway(gateway),
        None => builder,
    };
    Ok(builder.build()?.connect_to_mixnet().await?)
}

async fn serve_nym(
    storage: Storage,
    gateway: Option<String>,
    send_delay_ms: Option<u64>,
    write_cap: Option<usize>,
    router: Router,
    state: Arc<AppState>,
) -> Result<()> {
    let mut client = match storage {
        Storage::Full(dir) => {
            let builder =
                MixnetClientBuilder::new_with_default_storage(StoragePaths::new_from_dir(&dir)?)
                    .await?;
            connect(builder, gateway, send_delay_ms).await
        }
        Storage::KeysOnly(dir) => {
            std::fs::create_dir_all(&dir)?;
            let paths = StoragePaths::new_from_dir(&dir)?;
            let storage = KeysOnly {
                keys: paths.on_disk_key_storage_spec(),
                replies: EmptyReplyStorage::default(),
                credentials: EphemeralCredentialStorage::default(),
                gateways: paths.on_disk_gateway_details_storage().await?,
            };
            connect(
                MixnetClientBuilder::new_with_storage(storage),
                gateway,
                send_delay_ms,
            )
            .await
        }
        Storage::Ephemeral => {
            connect(MixnetClientBuilder::new_ephemeral(), gateway, send_delay_ms).await
        }
    }
    .context("connecting the relay's nym client")?;
    println!("nym address {}", client.nym_address());
    let mut listener = client.listener()?;
    while let Some(stream) = listener.accept().await {
        let router = router.clone();
        let guard = CountGuard::new(&state.connections);
        tokio::spawn(async move {
            let _guard = guard;
            match write_cap {
                Some(max) => serve_conn(crate::capped::Capped::new(stream, max), router).await,
                None => serve_conn(stream, router).await,
            }
        });
    }
    client.disconnect().await;
    Ok(())
}

async fn serve_conn<S>(io: S, router: Router)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let svc = TowerToHyperService::new(router);
    if let Err(e) = auto::Builder::new(TokioExecutor::new())
        .serve_connection(TokioIo::new(io), svc)
        .await
    {
        eprintln!("connection ended: {e}");
    }
}

async fn get_blob(Path(len): Path<usize>) -> Result<Bytes, StatusCode> {
    if len > MAX_BLOB {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(Bytes::from(blob::pattern(len)))
}

async fn put_blob(body: Bytes) -> String {
    format!("{} {}", body.len(), blake3::hash(&body).to_hex())
}

async fn post_event(State(state): State<Arc<AppState>>, body: String) -> String {
    let id = {
        let Ok(mut log) = state.log.lock() else {
            return "0".to_owned();
        };
        let id = log.len() as u64 + 1;
        log.push((id, body.clone()));
        id
    };
    let _ = state.tx.send((id, body));
    id.to_string()
}

async fn events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let last: u64 = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let rx = state.tx.subscribe();
    let backlog: Vec<(u64, String)> = state
        .log
        .lock()
        .map(|log| log.iter().filter(|(id, _)| *id > last).cloned().collect())
        .unwrap_or_default();
    let after = backlog.last().map_or(last, |(id, _)| *id);
    let guard = CountGuard::new(&state.subscribers);
    let live = stream::unfold((rx, after, guard), |(mut rx, after, guard)| async move {
        loop {
            match rx.recv().await {
                Ok((id, data)) if id > after => return Some(((id, data), (rx, after, guard))),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    let events = stream::iter(backlog)
        .chain(live)
        .map(|(id, data)| Ok(Event::default().id(id.to_string()).data(data)));
    Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn wait_event(
    State(state): State<Arc<AppState>>,
    Path(after): Path<u64>,
) -> Result<String, StatusCode> {
    let mut rx = state.tx.subscribe();
    let known = state
        .log
        .lock()
        .map(|log| log.len() as u64)
        .unwrap_or_default();
    if known > after {
        return Ok((after + 1).to_string());
    }
    let deadline = tokio::time::sleep(Duration::from_secs(60));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => return Err(StatusCode::NO_CONTENT),
            msg = rx.recv() => match msg {
                Ok((id, _)) if id > after => return Ok(id.to_string()),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return Err(StatusCode::SERVICE_UNAVAILABLE),
            },
        }
    }
}
