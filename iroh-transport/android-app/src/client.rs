use crate::updates;
use anyhow::{Context, Result};
use iroh::{endpoint::Connection, Endpoint, EndpointAddr, TransportAddr};
use reader_shared::pairing::Role;
use reader_shared::rendezvous::{self, Descriptor, RelayStatus};
use reader_shared::{endpoint, http, identity, Read, Reply, ALPN, MAX_REPLY};
use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as SyncMutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Semaphore};
use tokio::time::timeout;

pub fn device_code(directory: &Path) -> Result<String> {
    identity::private_dir(directory)?;
    let secret = identity::create(&directory.join("client.key"))?;
    Ok(Role::Device.encode(rendezvous::descriptor(&secret)?))
}

pub struct Client {
    pub endpoint: Endpoint,
    server: Descriptor,
    manual: Option<TransportAddr>,
    keys: nostr::key::Keys,
    connection: Mutex<Option<Session>>,
    update_connection: Mutex<Option<Connection>>,
    remembered: PathBuf,
    discovery: SyncMutex<Discovery>,
    #[cfg(target_os = "android")]
    auto_enroll: bool,
    #[cfg(target_os = "android")]
    approvals: Mutex<Option<(std::time::Instant, ConnectionStage)>>,
}

#[derive(Clone)]
struct Session {
    connection: Connection,
    address: EndpointAddr,
}

struct Discovery {
    route: &'static str,
    relays: Vec<(String, RelayStatus)>,
}

#[derive(Debug, Clone, Copy)]
enum ConnectionStage {
    Discovery,
    Dial,
    Request,
    #[cfg(target_os = "android")]
    EnrollmentDenied,
    #[cfg(target_os = "android")]
    EnrollmentUnavailable,
}

impl std::fmt::Display for ConnectionStage {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str(match self {
            Self::Discovery => "Nostr discovery failed",
            Self::Dial => "Iroh connection failed",
            Self::Request => "Iroh request failed",
            #[cfg(target_os = "android")]
            Self::EnrollmentDenied => "Android approval could not be verified",
            #[cfg(target_os = "android")]
            Self::EnrollmentUnavailable => "Android approval is temporarily unavailable",
        })
    }
}

const MAX_REMEMBERED_ADDRESS: u64 = 16 * 1024;
static ENDPOINT_FILE_WRITE: SyncMutex<()> = SyncMutex::new(());

fn unavailable(reason: &str) -> Vec<u8> {
    format!("HTTP/1.0 503 Reader unavailable\r\nX-Reader-Connection: {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

impl Client {
    pub async fn start(
        directory: &Path,
        server: Descriptor,
        manual: Option<TransportAddr>,
        relays: Vec<String>,
        _auto_enroll: bool,
    ) -> Result<Self> {
        identity::private_dir(directory)?;
        let key = identity::create(&directory.join("client.key"))?;
        let keys = rendezvous::keys(&key)?;
        let relayless = matches!(manual, Some(TransportAddr::Ip(_)));
        let route = if manual.is_some() { "manual" } else { "idle" };
        Ok(Self {
            endpoint: endpoint(key, relayless).await?,
            server,
            manual,
            keys,
            connection: Mutex::new(None),
            update_connection: Mutex::new(None),
            remembered: directory.join(format!("{}.addr", server.iroh)),
            discovery: SyncMutex::new(Discovery {
                route,
                relays: relays
                    .into_iter()
                    .map(|url| (url, RelayStatus::Idle))
                    .collect(),
            }),
            #[cfg(target_os = "android")]
            auto_enroll: _auto_enroll,
            #[cfg(target_os = "android")]
            approvals: Mutex::new(None),
        })
    }

    pub fn set_relays(&self, relays: Vec<String>) {
        if let Ok(mut discovery) = self.discovery.lock() {
            discovery.relays = relays
                .into_iter()
                .map(|url| {
                    let status = discovery
                        .relays
                        .iter()
                        .find(|(relay, _)| relay == &url)
                        .map_or(RelayStatus::Idle, |(_, status)| *status);
                    (url, status)
                })
                .collect();
        }
    }

    pub fn relay_status(&self) -> String {
        use std::fmt::Write as _;
        let Ok(discovery) = self.discovery.lock() else {
            return String::new();
        };
        let mut snapshot = discovery.route.to_owned();
        for (url, status) in &discovery.relays {
            let _ = write!(snapshot, "\n{url}\t{}", status.label());
        }
        snapshot
    }

    fn set_route(&self, route: &'static str) {
        if let Ok(mut discovery) = self.discovery.lock() {
            discovery.route = route;
        }
    }

    fn remember(&self, address: &EndpointAddr) -> Result<()> {
        let bytes = postcard::to_allocvec(&(self.server.nostr.to_bytes(), address))?;
        let _guard = ENDPOINT_FILE_WRITE
            .lock()
            .map_err(|_| anyhow::anyhow!("endpoint state unavailable"))?;
        let temporary = self.remembered.with_extension("addr.tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(temporary, &self.remembered)?;
        Ok(())
    }

    fn remembered(&self) -> Option<EndpointAddr> {
        let mut bytes = Vec::new();
        fs::File::open(&self.remembered)
            .ok()?
            .take(MAX_REMEMBERED_ADDRESS + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_REMEMBERED_ADDRESS {
            return None;
        }
        let ((nostr, address), remaining) =
            postcard::take_from_bytes::<([u8; 32], EndpointAddr)>(&bytes).ok()?;
        (remaining.is_empty()
            && nostr == self.server.nostr.to_bytes()
            && address.id == self.server.iroh
            && !address.is_empty()
            && address.addrs.len() <= 32)
            .then_some(address)
    }

    async fn dial(&self, address: EndpointAddr, seconds: u64) -> Result<Connection> {
        Ok(timeout(
            Duration::from_secs(seconds),
            self.endpoint.connect(address, ALPN),
        )
        .await
        .context(ConnectionStage::Dial)?
        .context(ConnectionStage::Dial)?)
    }

    async fn session(&self, address: EndpointAddr, seconds: u64) -> Result<Session> {
        let connection = self.dial(address.clone(), seconds).await?;
        Ok(Session {
            connection,
            address,
        })
    }

    async fn discover(&self) -> Result<EndpointAddr> {
        let relays = {
            let mut discovery = self
                .discovery
                .lock()
                .map_err(|_| anyhow::anyhow!("relay status unavailable"))?;
            discovery.route = "discovering";
            discovery
                .relays
                .iter_mut()
                .map(|(url, status)| {
                    *status = RelayStatus::Idle;
                    url.clone()
                })
                .collect::<Vec<_>>()
        };
        let outcome = rendezvous::lookup(
            &self.keys,
            self.endpoint.id(),
            self.server,
            &relays,
            |url, status| {
                if let Ok(mut discovery) = self.discovery.lock() {
                    if let Some((_, relay_status)) =
                        discovery.relays.iter_mut().find(|(relay, _)| relay == url)
                    {
                        *relay_status = status;
                    }
                }
            },
        )
        .await;
        if let Ok(mut discovery) = self.discovery.lock() {
            discovery.route = if outcome.is_ok() {
                "discovered"
            } else {
                "failed"
            };
            for (_, status) in &mut discovery.relays {
                if matches!(status, RelayStatus::Connecting | RelayStatus::Waiting) {
                    *status = RelayStatus::Skipped;
                }
            }
        }
        outcome.context(ConnectionStage::Discovery)
    }

    async fn connected(&self) -> Result<Session> {
        let mut saved = self.connection.lock().await;
        if let Some(connection) = saved
            .as_ref()
            .filter(|c| c.connection.close_reason().is_none())
        {
            return Ok(connection.clone());
        }
        let connection = if let Some(address) = self.manual.clone() {
            self.session(EndpointAddr::from_parts(self.server.iroh, [address]), 12)
                .await?
        } else {
            if let Some(address) = self.remembered() {
                self.set_route("saved");
                if let Ok(connection) = self.session(address, 6).await {
                    *saved = Some(connection.clone());
                    return Ok(connection);
                }
            }
            let address = self.discover().await?;
            let connection = self.session(address.clone(), 12).await?;
            let _ = self.remember(&address);
            connection
        };
        *saved = Some(connection.clone());
        Ok(connection)
    }

    pub(crate) async fn update_connection(&self) -> Result<Connection> {
        let mut saved = self.update_connection.lock().await;
        if let Some(connection) = saved
            .as_ref()
            .filter(|connection| connection.close_reason().is_none())
        {
            return Ok(connection.clone());
        }
        let session = self.connected().await?;
        let connection = timeout(
            Duration::from_secs(8),
            self.endpoint
                .connect(session.address, reader_shared::updates::ALPN),
        )
        .await??;
        *saved = Some(connection.clone());
        Ok(connection)
    }

    #[cfg(target_os = "android")]
    async fn automatically_approve(&self, session: &Session) -> Result<()> {
        use reader_shared::enrollment::{self, APPROVED, DENIED, MAX_CERTIFICATES};
        let mut approvals = self.approvals.lock().await;
        if let Some((time, failure)) = *approvals {
            if time.elapsed() < Duration::from_secs(10) {
                return Err(anyhow::anyhow!("recent enrollment attempt failed").context(failure));
            }
        }
        if self
            .connection
            .lock()
            .await
            .as_ref()
            .is_none_or(|current| current.connection.stable_id() != session.connection.stable_id())
        {
            return Ok(());
        }
        let exchange = async {
            let connection = self
                .endpoint
                .connect(session.address.clone(), enrollment::ALPN)
                .await?;
            let (mut send, mut recv) = connection.open_bi().await?;
            let key = self.keys.public_key();
            send.write_all(&key.to_bytes()).await?;
            let mut nonce = [0; 32];
            recv.read_exact(&mut nonce).await?;
            let challenge = enrollment::challenge(nonce, self.server.iroh, self.endpoint.id(), key);
            let certificates =
                tokio::task::spawn_blocking(move || crate::android::attest(challenge))
                    .await?
                    .context(ConnectionStage::EnrollmentDenied)?;
            anyhow::ensure!(
                certificates.len() <= MAX_CERTIFICATES,
                "Android attestation exceeded the limit"
            );
            send.write_all(certificates.as_bytes()).await?;
            send.finish()?;
            let mut status = [0];
            recv.read_exact(&mut status).await?;
            connection.close(0u32.into(), b"enrollment complete");
            Ok::<_, anyhow::Error>(status[0])
        };
        let result = timeout(Duration::from_secs(45), exchange).await;
        let stage = match result {
            Ok(Ok(APPROVED)) => {
                *approvals = None;
                self.discard(session).await;
                return Ok(());
            }
            Ok(Ok(DENIED)) => ConnectionStage::EnrollmentDenied,
            Ok(Err(error)) if error.is::<ConnectionStage>() => ConnectionStage::EnrollmentDenied,
            _ => ConnectionStage::EnrollmentUnavailable,
        };
        *approvals = Some((std::time::Instant::now(), stage));
        Err(anyhow::anyhow!("enrollment failed").context(stage))
    }

    async fn exchange(connection: &Connection, target: &str) -> Result<Vec<u8>> {
        let response = async {
            let (mut send, mut recv) = connection.open_bi().await?;
            send.write_all(&postcard::to_allocvec(&Read { target })?)
                .await?;
            send.finish()?;
            let bytes = recv.read_to_end(MAX_REPLY).await?;
            Ok(http::response(postcard::from_bytes::<Reply<'_>>(&bytes)?))
        }
        .await;
        if response.is_err()
            && connection.close_reason().is_some_and(|e| {
                matches!(e, iroh::endpoint::ConnectionError::ApplicationClosed(close)
                if close.error_code.into_inner() == 1)
            })
        {
            return Ok(http::empty(403));
        }
        response
    }

    pub async fn fetch(&self, target: &str) -> Result<Vec<u8>> {
        let mut failure = None;
        for _attempt in 0..2 {
            let session = self.connected().await?;
            match timeout(
                Duration::from_secs(12),
                Self::exchange(&session.connection, target),
            )
            .await
            {
                Ok(Ok(bytes)) => {
                    #[cfg(target_os = "android")]
                    if _attempt == 0 && self.auto_enroll && bytes.starts_with(b"HTTP/1.0 403 ") {
                        self.automatically_approve(&session).await?;
                        continue;
                    }
                    return Ok(bytes);
                }
                Ok(Err(error)) => failure = Some(error),
                Err(error) => failure = Some(error.into()),
            }
            // A retry may replace the shared connection, but never discard a newer one.
            self.discard(&session).await;
        }
        Err(failure
            .context("reader connection failed")?
            .context(ConnectionStage::Request))
    }

    async fn discard(&self, session: &Session) {
        let mut saved = self.connection.lock().await;
        if saved
            .as_ref()
            .is_some_and(|old| old.connection.stable_id() == session.connection.stable_id())
        {
            saved.take();
        }
    }

    #[cfg(not(target_os = "android"))]
    pub async fn selected_paths(&self) -> Vec<&'static str> {
        let saved = self.connection.lock().await;
        let Some(connection) = saved.as_ref() else {
            return Vec::new();
        };
        connection
            .connection
            .paths()
            .iter()
            .filter(|path| path.is_selected())
            .map(|path| match path.remote_addr() {
                iroh::TransportAddr::Ip(addr) if addr.is_ipv6() => "direct IPv6",
                iroh::TransportAddr::Ip(_) => "direct IPv4",
                iroh::TransportAddr::Relay(_) => "encrypted relay",
                _ => "custom transport",
            })
            .collect()
    }
}

pub fn bind(path: &Path) -> Result<UnixListener> {
    match std::fs::remove_file(path) {
        Ok(()) => (),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
        Err(err) => return Err(err.into()),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

async fn serve_request(mut socket: UnixStream, client: Arc<Client>) -> Result<()> {
    let bytes = timeout(Duration::from_secs(8), http::read_request(&mut socket)).await??;
    let request = http::parse(&bytes)?;
    if request.method == "GET" && request.body.is_empty() {
        if let Some(path) = request.path.strip_prefix("/__reader_updates/") {
            let (mut read, mut write) = socket.split();
            let mut extra = [0];
            return tokio::select! {
                result = updates::serve(&client, path, &mut write) => result,
                _ = read.read(&mut extra) => Ok(()),
            };
        }
    }
    let response = if request.method == "GET" && request.body.is_empty() {
        // Closing the app-private socket cancels outstanding operations on this stream.
        let mut extra = [0];
        tokio::select! {
            result = client.fetch(request.path) => result.unwrap_or_else(|error| {
                let reason = match error.downcast_ref::<ConnectionStage>() {
                    Some(ConnectionStage::Discovery) => "discovery",
                    Some(ConnectionStage::Dial) => "dial",
                    #[cfg(target_os = "android")]
                    Some(ConnectionStage::EnrollmentDenied) => "approval-denied",
                    #[cfg(target_os = "android")]
                    Some(ConnectionStage::EnrollmentUnavailable) => "approval-unavailable",
                    _ => "request",
                };
                unavailable(reason)
            }),
            _ = socket.read(&mut extra) => return Ok(()),
        }
    } else {
        http::empty(405)
    };
    timeout(Duration::from_secs(16), socket.write_all(&response)).await??;
    Ok(())
}

pub async fn serve(listener: UnixListener, client: Arc<Client>) -> Result<()> {
    let requests = Arc::new(Semaphore::new(8));
    loop {
        let (socket, _) = listener.accept().await?;
        let client = client.clone();
        if let Ok(slot) = requests.clone().try_acquire_owned() {
            tokio::spawn(async move {
                let _slot = slot;
                let _ = serve_request(socket, client).await;
            });
        } else {
            let _ = socket.try_write(&unavailable("busy"));
        }
    }
}
