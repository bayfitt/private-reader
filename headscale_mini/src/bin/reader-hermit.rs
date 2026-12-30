//! One-image Private Reader backend for Hermit.
//!
//! The broker, Arti onion service, WireGuard hub, pinned library reader, and
//! in-process PDF renderer share one guest. The only host mappings are the
//! public, read-only catalog and this VM's private durable state directory.

#[path = "../browser_http.rs"]
mod browser_http;
#[path = "../compact.rs"]
mod control;
#[path = "../management.rs"]
mod management;
#[path = "../nostr.rs"]
mod nostr;
#[path = "../onion.rs"]
mod onion;
#[path = "../raw.rs"]
mod raw;
#[path = "../rendezvous.rs"]
mod rendezvous;
#[path = "../slots.rs"]
mod slots;
#[path = "../state.rs"]
mod state;
#[path = "../sync.rs"]
mod sync;
#[path = "../tor_relay.rs"]
mod tor_relay;

use anyhow::{ensure, Context, Result};
use control::Controller;
use state::{read_key, Config, Registry};
use std::{
    fs,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::{net::UdpSocket, sync::watch};

impl browser_http::RegistryAccess for Controller {
    fn registry(&self) -> &Mutex<Registry> {
        &self.db
    }
}

fn configured(dir: &Path) -> Result<Config> {
    let config = Config::read(dir)?;
    onion::config(&config.discovery, config.nickname.as_deref())?;
    Ok(config)
}

async fn run_broker(
    dir: &Path,
    mut db: Registry,
    snapshot: Arc<reader_hub::catalog::Snapshot>,
    cookie_name: String,
    public_reader: bool,
    trusted_proxy_ip: Option<IpAddr>,
    config: Config,
    keys: sync::Keys,
    secret: state::Key,
    nostr_binding: watch::Sender<Option<nostr::NostrBinding>>,
    route_ready: watch::Sender<bool>,
) -> Result<()> {
    let web_address = SocketAddr::new(config.sync_bind.ip(), browser_http::HTTP_PORT);
    let socket = UdpSocket::bind(config.sync_bind).await?;
    socket.connect(config.sync_hub).await?;
    let recovery = db.monitor_writes();
    let (updates, peers) = watch::channel(db.table());
    let (authorized, subscriptions) = watch::channel(db.authorized_descriptors(&config.discovery)?);
    ensure!(
        db.table()
            .1
            .iter()
            .all(|peer| format!("nodekey:{}", hex::encode(peer.key)) != config.hub_key),
        "hub key reserved"
    );
    let (traversal, jobs) = rendezvous::channel();
    let app = Arc::new(Controller {
        traversal,
        psk_root: keys.psk_root,
        config,
        secret,
        db: Mutex::new(db),
        updates,
    });
    tokio::select! {
        _ = recovery => anyhow::bail!("registry checkpoint unconfirmed, reopen durable state"),
        result = sync::run_with_jobs(socket, keys, peers, jobs) => result,
        result = management::run(dir, app.clone(), authorized) => result,
        result = onion::run(dir, app.clone(), subscriptions) => result,
        result = browser_http::run(
            web_address,
            app.clone(),
            snapshot,
            &cookie_name,
            public_reader,
            trusted_proxy_ip,
        ) => result,
        result = nostr::run_with_binding(dir, app, nostr_binding, route_ready) => result,
    }
}

async fn supervise_hub(exit: tokio::sync::oneshot::Receiver<Result<()>>) -> Result<()> {
    let result = exit
        .await
        .context("Reader hub thread ended without reporting status")?;
    result.context("Reader hub failed")?;
    anyhow::bail!("Reader hub stopped unexpectedly")
}

#[cfg(target_os = "hermit")]
fn main() -> Result<()> {
    let startup = browser_http::parse_startup_args(std::env::args().skip(1))?;
    let pin = startup.manifest_sha256;
    let cookie_name = startup.cookie_name;
    let public_reader = startup.public_reader;
    let trusted_proxy_ip = startup.trusted_proxy_ip;
    let state_root = Path::new("/state");
    let reader = state_root.join("reader");
    raw::attach("/state/reader.slots", false).context("attach private durable state")?;

    let snapshot = Arc::new(
        reader_hub::catalog::load(Path::new("/root"), &pin, true)
            .context("verify pinned read-only Reader catalog")?,
    );
    let config = configured(&reader)?;
    let keys = sync::Keys::load(&reader, &config)?;
    let secret = read_key(&reader, "lease.key")?;
    let mut broker = Registry::open(&reader, false)?;
    broker.new_session()?;

    let bind = match config.sync_bind.ip() {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(_) => anyhow::bail!("single-image backend requires a private IPv4 bind"),
    };
    let broker_address = SocketAddr::new(IpAddr::V4(bind), 9000);
    let hub_keys = reader.join("hub");
    let stun_path = hub_keys.join("stun.txt");
    let stun = if stun_path.try_exists()? {
        Some(fs::read_to_string(stun_path)?)
    } else {
        None
    };
    let public_v6 = reader_hub::service::configured_public_v6(&hub_keys)?;
    let (nostr_binding_tx, nostr_binding_rx) = watch::channel(None);
    let (route_ready_tx, _route_ready_rx) = watch::channel(false);
    let (hub_exit, hub_done) = tokio::sync::oneshot::channel();
    let snapshot_for_hub = snapshot.clone();
    let route_ready_for_hub = route_ready_tx.clone();
    let hub = std::thread::Builder::new()
        .name("reader-hub".into())
        .spawn(move || {
            let result = reader_hub::service::serve_direct_shared(
                &hub_keys,
                snapshot_for_hub,
                bind,
                broker_address,
                public_v6,
                stun.as_deref(),
                nostr_binding_rx,
                route_ready_for_hub,
            );
            let _ = hub_exit.send(result);
        })?;
    drop(hub);

    eprintln!("reader-hermit: one-image backend starting; catalog and state checks passed");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::select! {
            result = run_broker(
                &reader,
                broker,
                snapshot.clone(),
                cookie_name,
                public_reader,
                trusted_proxy_ip,
                config,
                keys,
                secret,
                nostr_binding_tx,
                route_ready_tx,
            ) => result,
            result = supervise_hub(hub_done) => result,
        }
    })
}

#[cfg(not(target_os = "hermit"))]
fn main() {
    eprintln!("reader-hermit must be built for x86_64-unknown-hermit");
}
