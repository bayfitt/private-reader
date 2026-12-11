mod catalog;
mod editions;
mod enrollment;
mod limits;
#[cfg(target_os = "linux")]
mod pairing;
#[cfg(target_os = "linux")]
mod pid1;
mod proofs;
mod rendezvous;
mod updates;

use anyhow::{bail, Context, Result};
use catalog::Database;
use futures_util::StreamExt;
use iroh::endpoint::{Connection, PathList, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{EndpointId, TransportAddr};
use limits::{Limiter, Rate};
use reader_shared::pairing::Role;
use reader_shared::rendezvous::{descriptor, keys};
use reader_shared::{endpoint, identity, Read, Reply, ALPN, MAX_REQUEST};
use rendezvous::Allowlist;
use std::net::IpAddr;
use std::path::Path;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::Semaphore;
use tokio::time::timeout;

#[derive(Debug)]
struct Reader {
    db: Database,
    approval: Option<Allowlist>,
    connections: Semaphore,
    requests: Arc<Semaphore>,
    connection_rate: Mutex<Limiter<EndpointId>>,
    request_rate: Mutex<Limiter<EndpointId>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PeerPath {
    Direct(IpAddr),
    Relay,
    Unknown,
}

impl PeerPath {
    fn selected(paths: &PathList<'_>) -> Self {
        paths
            .iter()
            .find(|path| path.is_selected())
            .map_or(Self::Unknown, |path| match path.remote_addr() {
                TransportAddr::Ip(address) => Self::Direct(address.ip().to_canonical()),
                TransportAddr::Relay(_) => Self::Relay,
                _ => Self::Unknown,
            })
    }

    fn ip(self) -> Option<IpAddr> {
        match self {
            Self::Direct(ip) => Some(ip),
            _ => None,
        }
    }

    fn log(self, event: &str, key: EndpointId) {
        match self {
            Self::Direct(ip) => {
                println!("Reader connection {event} peer_key={key} transport=direct client_ip={ip}")
            }
            Self::Relay => println!(
                "Reader connection {event} peer_key={key} transport=relay client_ip=unavailable"
            ),
            Self::Unknown => println!(
                "Reader connection {event} peer_key={key} transport=unknown client_ip=unavailable"
            ),
        }
    }
}

async fn log_path_changes(connection: &Connection, mut previous: PeerPath) {
    let key = connection.remote_id();
    let mut updates = connection.paths_stream();
    while let Some(paths) = updates.next().await {
        let path = PeerPath::selected(&paths);
        if path != previous && path != PeerPath::Unknown {
            path.log("path_changed", key);
            previous = path;
        }
    }
}

impl Reader {
    async fn session(&self, connection: &Connection) {
        let key = connection.remote_id();
        while let Ok(Ok((send, recv))) =
            timeout(Duration::from_secs(180), connection.accept_bi()).await
        {
            let ip = PeerPath::selected(&connection.paths()).ip();
            if !self
                .request_rate
                .lock()
                .is_ok_and(|mut rate| rate.take(key, ip, Instant::now()))
            {
                reject_stream(send, recv, 429).await;
                continue;
            }
            let Ok(slot) = self.requests.clone().try_acquire_owned() else {
                reject_stream(send, recv, 503).await;
                continue;
            };
            let db = self.db.clone();
            tokio::spawn(async move {
                let _slot = slot;
                if let Err(error) = serve(db, send, recv).await {
                    eprintln!("Reader stream closed: {error}");
                }
            });
        }
        connection.close(0u32.into(), b"reader session ended");
    }
}

impl ProtocolHandler for Reader {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let key = connection.remote_id();
        let path = PeerPath::selected(&connection.paths());
        if !self
            .connection_rate
            .lock()
            .is_ok_and(|mut rate| rate.take(key, path.ip(), Instant::now()))
        {
            connection.close(3u32.into(), b"rate limited");
            return Ok(());
        }
        let Ok(_slot) = self.connections.try_acquire() else {
            connection.close(2u32.into(), b"busy");
            return Ok(());
        };
        if self.approval.as_ref().is_some_and(|allowlist| {
            !allowlist
                .read()
                .is_ok_and(|allowed| allowed.contains_key(&key))
        }) {
            let _ = timeout(Duration::from_secs(4), reject_unapproved(&connection)).await;
            connection.close(1u32.into(), b"unauthorized");
            return Ok(());
        }
        path.log("accepted", key);
        tokio::select! {
            () = self.session(&connection) => (),
            () = log_path_changes(&connection, path) => (),
        }
        Ok(())
    }
}

async fn reject_stream(send: SendStream, mut recv: RecvStream, code: u16) {
    let _ = recv.stop(2u32.into());
    let _ = send_reply(send, code, "text/plain", b"").await;
}

async fn reject_unapproved(connection: &Connection) -> Result<()> {
    let (mut send, mut recv) = connection.accept_bi().await?;
    recv.read_to_end(MAX_REQUEST).await?;
    let response = postcard::to_allocvec(&Reply {
        code: 403,
        content_type: "text/plain",
        body: b"",
    })?;
    send.write_all(&response).await?;
    send.finish()?;
    send.stopped().await?;
    Ok(())
}

async fn send_reply(
    mut send: SendStream,
    code: u16,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let bytes = postcard::to_allocvec(&Reply {
        code,
        content_type,
        body,
    })?;
    timeout(Duration::from_secs(16), send.write_all(&bytes)).await??;
    send.finish()?;
    Ok(())
}

async fn serve(db: Database, send: SendStream, mut recv: RecvStream) -> Result<()> {
    let frame = timeout(Duration::from_secs(8), recv.read_to_end(MAX_REQUEST)).await??;
    let response = tokio::task::spawn_blocking(move || {
        let Ok((read, remainder)) = postcard::take_from_bytes::<Read<'_>>(&frame) else {
            return catalog::Response::empty(400);
        };
        if !remainder.is_empty() {
            return catalog::Response::empty(400);
        }
        match db.read(read.target) {
            Ok(response) => response,
            Err(error) => {
                eprintln!("Reader database operation unavailable: {error:#}");
                catalog::Response::empty(503)
            }
        }
    })
    .await?;
    send_reply(send, response.code, response.content_type, &response.body).await
}

async fn watch_dhcp(child: Option<Child>) {
    if let Some(mut child) = child {
        let mut clock = tokio::time::interval(Duration::from_secs(2));
        loop {
            clock.tick().await;
            match child.try_wait() {
                Ok(None) => (),
                Ok(Some(status)) => {
                    eprintln!("DHCP client exited ({status})");
                    break;
                }
                Err(error) => {
                    eprintln!("Unable to monitor DHCP: {error}");
                    break;
                }
            }
        }
    }
    std::future::pending::<()>().await;
}

fn main() -> Result<()> {
    #[cfg(target_os = "linux")]
    if std::process::id() == 1 {
        let dhcp = pid1::initialize()?;
        return run(
            Path::new("/opt/app/reader.sqlite"),
            Path::new("/var/lib/iroh/server.key"),
            Path::new("/var/lib/iroh/allowed_clients"),
            false,
            Some(dhcp),
        );
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        #[cfg(target_os = "linux")]
        [event]
            if matches!(
                event.as_str(),
                "bound" | "renew" | "deconfig" | "nak" | "leasefail"
            ) =>
        {
            return pid1::dhcp_event(event);
        }
        [action, path] if action == "init-key" => {
            println!("{}", identity::create(Path::new(path))?.public());
            return Ok(());
        }
        [action, path] if action == "public-id" => {
            println!("{}", identity::load(Path::new(path))?.public());
            return Ok(());
        }
        [action, path] if action == "pairing-code" => {
            println!(
                "{}",
                Role::Server.encode(descriptor(&identity::load(Path::new(path))?)?)
            );
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        [action, path, code] if action == "allow-device" => {
            if pairing::approve(Path::new(path), code)? {
                println!("Device approved. Restart the VM to load the updated allowlist.");
            } else {
                println!("This device is already on the allowlist.");
            }
            return Ok(());
        }
        _ => (),
    }
    let [action, db, key, allowed, options @ ..] = args.as_slice() else {
        bail!("usage: private-reader-iroh init-key KEY | pairing-code KEY | allow-device ALLOWLIST CODE|- | serve DATABASE KEY ALLOWLIST [--direct-test]");
    };
    let direct_test = options == ["--direct-test"];
    anyhow::ensure!(
        action == "serve" && (options.is_empty() || direct_test),
        "invalid arguments"
    );
    run(
        Path::new(db),
        Path::new(key),
        Path::new(allowed),
        direct_test,
        None,
    )
}

fn approval_required(key_path: &Path) -> Result<bool> {
    let path = key_path.with_file_name("device-approval");
    match std::fs::read_to_string(&path) {
        Ok(value) => match value.trim() {
            "required" => Ok(true),
            "off" => Ok(false),
            _ => bail!("device-approval must be required or off"),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

fn run(
    db: &Path,
    key_path: &Path,
    allowlist: &Path,
    direct_test: bool,
    dhcp: Option<Child>,
) -> Result<()> {
    let key = identity::load(key_path)?;
    let signing_keys = keys(&key)?;
    let approval = approval_required(key_path)?
        .then(|| rendezvous::load_allowlist(allowlist))
        .transpose()?;
    let verifier = if approval.is_some() {
        enrollment::Verifier::load(&key_path.with_file_name("enrollment-verifier"))?
    } else {
        None
    };
    let relays = if direct_test {
        Vec::new()
    } else {
        rendezvous::load_relays(key_path)?
    };
    #[cfg(target_os = "linux")]
    if std::process::id() == 1 {
        pid1::drop_privileges()?;
    }
    let db = Database::open(db).context("open immutable snapshot")?;
    let update_directory = if std::process::id() == 1 {
        Some(std::path::PathBuf::from("/opt/releases"))
    } else {
        std::env::var_os("READER_UPDATE_DIR").map(std::path::PathBuf::from)
    };
    let updates = update_directory.and_then(|directory| {
        match updates::Updates::load(&directory, approval.clone()) {
            Ok(updates) => updates,
            Err(error) => {
                eprintln!("Reader update disk unavailable: {error:#}");
                None
            }
        }
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let endpoint = endpoint(key, direct_test).await?;
        let reader = Reader {
            db,
            approval: approval.clone(),
            connections: Semaphore::new(48),
            requests: Arc::new(Semaphore::new(6)),
            connection_rate: Mutex::new(Limiter::new(
                Rate::per_minute(240, 48),
                Rate::per_minute(12, 6),
                Some(Rate::per_minute(60, 18)),
            )),
            request_rate: Mutex::new(Limiter::new(
                Rate::per_minute(1_200, 192),
                Rate::per_minute(240, 48),
                Some(Rate::per_minute(600, 96)),
            )),
        };
        let mut router = Router::builder(endpoint.clone()).accept(ALPN, reader);
        if let Some(updates) = updates {
            router = router.accept(reader_shared::updates::ALPN, updates);
            println!("Reader update channel ready (one transfer, 5 Mbps)");
        }
        let can_enroll = verifier.is_some();
        if let (Some(allowed), Some(verifier)) = (&approval, verifier) {
            router = router.accept(
                reader_shared::enrollment::ALPN,
                enrollment::Enrollment {
                    server: endpoint.id(),
                    allowed: allowed.clone(),
                    verifier,
                    pending: Semaphore::new(4),
                },
            );
            println!("Android automatic approval enabled");
        }
        let router = router.spawn();
        let policy = if let Some(allowed) = &approval {
            let count = allowed
                .read()
                .map_err(|_| anyhow::anyhow!("reader allowlist unavailable"))?
                .len();
            format!("{count} approved device keys")
        } else {
            "device approval off, read-only".to_owned()
        };
        println!("Reader endpoint {} ready ({policy})", endpoint.id());
        let mut relay_workers =
            rendezvous::start(endpoint.clone(), signing_keys, approval, relays, can_enroll);
        if direct_test {
            for ip in endpoint.addr().ip_addrs() {
                println!("Direct test address {ip}");
            }
        } else {
            tokio::spawn(async move {
                endpoint.online().await;
                for relay in endpoint.addr().relay_urls() {
                    println!("Manual Iroh relay endpoint: {relay}");
                }
            });
        }
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            _ = terminate.recv() => (),
            _ = tokio::signal::ctrl_c() => (),
            _ = watch_dhcp(dhcp) => (),
        }
        relay_workers.shutdown().await;
        router.shutdown().await?;
        Ok(())
    })
}
