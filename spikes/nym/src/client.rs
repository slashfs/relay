use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1::SendRequest;
use hyper::{Method, Request, Response, body::Incoming};
use hyper_util::rt::TokioIo;
use nym_sdk::mixnet::{MixnetClient, Recipient};
use nym_smolmix::Tunnel;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Mutex;
use tokio_rustls::TlsConnector;

pub trait Io: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Io for T {}

pub fn fingerprint(der: &CertificateDer<'_>) -> String {
    hex::encode(Sha256::digest(der.as_ref()))
}

#[derive(Clone)]
pub struct Tls {
    connector: TlsConnector,
    name: ServerName<'static>,
}

impl Tls {
    pub fn new(host: &str, pin: Option<String>) -> Result<Self> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?;
        let config = match pin {
            Some(pin) => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PinVerifier { pin, provider }))
                .with_no_client_auth(),
            None => {
                let mut roots = rustls::RootCertStore::empty();
                roots.extend(webpki_roots().iter().cloned());
                builder.with_root_certificates(roots).with_no_client_auth()
            }
        };
        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
            name: ServerName::try_from(host.to_owned())?,
        })
    }

    async fn wrap<S: Io>(&self, io: S) -> Result<Box<dyn IoDyn>> {
        Ok(Box::new(
            self.connector.connect(self.name.clone(), io).await?,
        ))
    }
}

fn webpki_roots() -> &'static [rustls::pki_types::TrustAnchor<'static>] {
    webpki_roots::TLS_SERVER_ROOTS
}

#[derive(Debug)]
struct PinVerifier {
    pin: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if fingerprint(end_entity) == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("certificate pin mismatch".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub trait IoDyn: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> IoDyn for T {}

#[derive(Clone)]
pub enum Dialer {
    Direct {
        addr: SocketAddr,
        tls: Option<Tls>,
    },
    Nym {
        client: Arc<Mutex<MixnetClient>>,
        relay: Recipient,
        surbs: u32,
        write_cap: Option<usize>,
    },
    Smol {
        tunnel: Arc<Tunnel>,
        addr: SocketAddr,
        tls: Option<Tls>,
    },
}

impl std::fmt::Debug for Dialer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Direct { addr, .. } => write!(f, "direct {addr}"),
            Self::Nym { relay, .. } => write!(f, "nym {relay}"),
            Self::Smol { addr, .. } => write!(f, "smolmix {addr}"),
        }
    }
}

#[derive(Debug)]
pub struct Conn {
    sender: SendRequest<Full<Bytes>>,
    host: String,
}

impl Dialer {
    pub fn retarget(&self, addr: SocketAddr, tls: Option<Tls>) -> Option<Self> {
        match self {
            Self::Direct { .. } => Some(Self::Direct { addr, tls }),
            Self::Smol { tunnel, .. } => Some(Self::Smol {
                tunnel: Arc::clone(tunnel),
                addr,
                tls,
            }),
            Self::Nym { .. } => None,
        }
    }

    pub async fn connect(&self, host: &str) -> Result<Conn> {
        let mut last = None;
        for attempt in 1..=3 {
            let res = tokio::time::timeout(Duration::from_secs(120), self.connect_inner(host))
                .await
                .context("connect timed out after 120 s")
                .and_then(|r| r);
            match res {
                Ok(conn) => return Ok(conn),
                Err(e) => {
                    println!("CONNECT_FAIL attempt={attempt} error={e:#}");
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("connect failed")))
    }

    async fn connect_inner(&self, host: &str) -> Result<Conn> {
        let io: Box<dyn IoDyn> = match self {
            Self::Direct { addr, tls } => {
                let tcp = tokio::net::TcpStream::connect(addr).await?;
                tcp.set_nodelay(true)?;
                match tls {
                    Some(tls) => tls.wrap(tcp).await?,
                    None => Box::new(tcp),
                }
            }
            Self::Nym {
                client,
                relay,
                surbs,
                write_cap,
            } => {
                let mut stream = client
                    .lock()
                    .await
                    .open_stream(*relay, Some(*surbs))
                    .await?;
                stream
                    .wait_established(Duration::from_secs(60))
                    .await
                    .context("nym stream not established")?;
                match write_cap {
                    Some(max) => Box::new(crate::capped::Capped::new(stream, *max)),
                    None => Box::new(stream),
                }
            }
            Self::Smol { tunnel, addr, tls } => {
                let tcp = tunnel.tcp_connect(*addr).await?;
                match tls {
                    Some(tls) => tls.wrap(tcp).await?,
                    None => Box::new(tcp),
                }
            }
        };
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io)).await?;
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                eprintln!("client connection ended: {e}");
            }
        });
        Ok(Conn {
            sender,
            host: host.to_owned(),
        })
    }
}

impl Conn {
    pub async fn send(
        &mut self,
        method: Method,
        path: &str,
        body: Bytes,
        last_event_id: Option<String>,
    ) -> Result<Response<Incoming>> {
        self.sender.ready().await?;
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", &self.host)
            .header(
                "user-agent",
                "slashfs-nym-spike/0.0 (https://github.com/slashfs/relay)",
            );
        if let Some(id) = last_event_id {
            req = req.header("last-event-id", id);
        }
        Ok(self.sender.send_request(req.body(Full::new(body))?).await?)
    }

    pub async fn text(&mut self, method: Method, path: &str, body: Bytes) -> Result<String> {
        let resp = self.send(method, path, body, None).await?;
        if !resp.status().is_success() {
            bail!("{path}: status {}", resp.status());
        }
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok(String::from_utf8(bytes.to_vec())?)
    }
}

#[derive(Debug, Clone)]
pub struct SseEvent {
    pub id: String,
    pub data: String,
    pub at: Instant,
}

impl SseEvent {
    pub fn seq(&self) -> u64 {
        self.id.parse().unwrap_or_default()
    }
}

#[derive(Debug, Default)]
struct SseParser {
    buf: Vec<u8>,
    keepalives: usize,
}

impl SseParser {
    fn push(&mut self, chunk: &[u8], at: Instant) -> Result<Vec<SseEvent>> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(end) = self.buf.windows(2).position(|w| w == b"\n\n") {
            let block: Vec<u8> = self.buf.drain(..end + 2).collect();
            let text = String::from_utf8(block)?;
            let mut id = None;
            let mut data = String::new();
            for line in text.lines() {
                if line.starts_with(':') {
                    self.keepalives += 1;
                } else if let Some(v) = line.strip_prefix("id:") {
                    id = Some(v.trim().to_owned());
                } else if let Some(v) = line.strip_prefix("data:") {
                    data.push_str(v.trim_start());
                }
            }
            if let Some(id) = id {
                out.push(SseEvent { id, data, at });
            }
        }
        Ok(out)
    }
}

pub async fn subscribe(
    mut conn: Conn,
    path: String,
    last_event_id: Option<String>,
    tx: tokio::sync::mpsc::UnboundedSender<SseEvent>,
) -> Result<usize> {
    let resp = conn
        .send(Method::GET, &path, Bytes::new(), last_event_id)
        .await?;
    if !resp.status().is_success() {
        return Err(anyhow!("events: status {}", resp.status()));
    }
    let mut body = resp.into_body();
    let mut parser = SseParser::default();
    while let Some(frame) = body.frame().await {
        let frame = frame?;
        let Some(data) = frame.data_ref() else {
            continue;
        };
        for event in parser.push(data, Instant::now())? {
            if tx.send(event).is_err() {
                return Ok(parser.keepalives);
            }
        }
    }
    Ok(parser.keepalives)
}
