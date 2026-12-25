//! Tor is the only public control entry point. The other socket speaks
//! authenticated datagrams to one stateless hub on a private link.
mod boot;
#[cfg(feature = "ts2021")]
mod control;
#[cfg(not(feature = "ts2021"))]
#[path = "compact.rs"]
mod control;
mod management;
#[cfg(feature = "ts2021")]
mod noise;
#[cfg(feature = "nostr-backend")]
mod nostr;
#[cfg(feature = "arti-probe")]
mod offline;
mod onion;
#[cfg(feature = "arti-probe")]
mod probe;
mod provision;
mod raw;
mod rendezvous;
mod sandbox;
mod slots;
mod state;
mod sync;
#[cfg(all(test, feature = "ts2021"))]
mod tests;
mod tor_relay;

use anyhow::{bail, ensure, Result};
use control::Controller;
use state::{read_key, Config, Registry};
use std::{
    fs,
    net::Ipv4Addr,
    os::unix::fs::DirBuilderExt,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::{net::UdpSocket, sync::watch};

fn configured(dir: &Path) -> Result<Config> {
    let cfg = Config::read(dir)?;
    onion::config(&cfg.discovery, cfg.nickname.as_deref())?;
    Ok(cfg)
}

fn remove_revoked_discovery_keys(dir: &Path, revoked: &[String]) -> Result<()> {
    if revoked.is_empty() {
        return Ok(());
    }
    let mut cfg = Config::read(dir)?;
    let before = cfg.discovery.len();
    let mut recovery = true;
    cfg.discovery.retain(|candidate| {
        if recovery {
            recovery = false;
            true
        } else {
            !revoked
                .iter()
                .any(|key| key.eq_ignore_ascii_case(candidate))
        }
    });
    if cfg.discovery.len() != before {
        state::atomic_write(&dir.join("config.json"), &serde_json::to_vec(&cfg)?)?;
        raw::checkpoint()?;
    }
    Ok(())
}

async fn run(
    dir: &Path,
    mut db: Registry,
    config: Config,
    key: sync::Keys,
    secret: state::Key,
) -> Result<()> {
    let sock = UdpSocket::bind(config.sync_bind).await?;
    sock.connect(config.sync_hub).await?;
    let recovery = db.monitor_writes();
    let (updates, rx) = watch::channel(db.table());
    let (authorized, subscriptions) = watch::channel(db.authorized_descriptors(&config.discovery)?);
    ensure!(
        db.table()
            .1
            .iter()
            .all(|p| format!("nodekey:{}", hex::encode(p.key)) != config.hub_key),
        "hub key reserved"
    );
    let (traversal, jobs) = rendezvous::channel();
    #[cfg(feature = "ts2021")]
    let _guard = traversal;
    let app = Arc::new(Controller {
        #[cfg(not(feature = "ts2021"))]
        traversal,
        #[cfg(not(feature = "ts2021"))]
        psk_root: key.psk_root,
        config,
        secret,
        db: Mutex::new(db),
        updates,
    });
    #[cfg(feature = "nostr-backend")]
    let nostr = nostr::run(dir, app.clone());
    #[cfg(not(feature = "nostr-backend"))]
    let nostr = async { futures_util::future::pending::<Result<()>>().await };
    tokio::select! {
        _=recovery=>bail!("registry checkpoint unconfirmed, reopen durable state"),
        result=sync::run_with_jobs(sock,key,rx,jobs)=>result,
        result=management::run(dir,app.clone(),authorized)=>result,
        result=onion::run(dir,app.clone(),subscriptions)=>result,
        result=nostr=>result,
        _=tokio::signal::ctrl_c()=>Ok(()),
        _=async { if let Ok(mut s)=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()){ s.recv().await; } }=>Ok(()),
    }
}

fn smoke() -> Result<()> {
    let dir = Path::new("/state/hsm-smoke");
    let new = !dir.try_exists()?;
    if new {
        fs::DirBuilder::new().mode(0o700).create(dir)?;
    }
    let mut db = Registry::open(dir, new)?;
    let key = x25519_dalek::x25519([1; 32], x25519_dalek::X25519_BASEPOINT_BYTES);
    if new {
        let invite = db.issue()?;
        db.register([9; 32], key, &invite)?;
    }
    raw::checkpoint()?;
    let (generation, peers) = db.table();
    ensure!(
        peers.len() == 1 && peers[0].ip == [100, 64, 0, 2],
        "registry restore failed"
    );
    let signer = read_key(dir, "update.key")?;
    let nonce = state::random()?;
    let pubkey = read_key(dir, "broker-update.pub")?;
    let hub_key = [7; 32];
    let mut hub = control_proto::update::Receiver::new(pubkey, hub_key, nonce)
        .map_err(|_| anyhow::anyhow!("bad test pin"))?;
    let entries = [control_proto::update::Entry {
        peer: peers[0],
        client_endpoint: None,
    }];
    let frames = control_proto::update::pages(&signer, hub_key, nonce, generation, 300, &entries)
        .map_err(|_| anyhow::anyhow!("could not sign"))?;
    ensure!(
        hub.accept(&frames[0], 1, |table| {
            if table != entries {
                return Err(control_proto::Error::Identity);
            }
            Ok(())
        })
        .map_err(|_| anyhow::anyhow!("peer update rejected"))?,
        "incomplete update"
    );
    let _sock = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    eprintln!(
        "headscale_mini: boot verified (state={}, generation={generation})",
        if new { "new" } else { "restored" }
    );
    Ok(())
}

fn start(guest: bool) -> Result<()> {
    if guest {
        boot::init()?;
        #[cfg(feature = "arti-probe")]
        if fs::read_to_string("/proc/cmdline")?
            .split_ascii_whitespace()
            .any(|s| s == "hsm.arti_probe=1")
        {
            return probe::run();
        }
        if fs::read_to_string("/proc/cmdline")?
            .split_ascii_whitespace()
            .any(|s| s == "hsm.smoke=1")
        {
            sandbox::self_test()?;
            eprintln!("headscale_mini: AF_PACKET blocked with SIGSYS");
            sandbox::install_guest_seccomp()?;
            return smoke();
        }
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    let dir = if guest {
        Path::new("/state/reader")
    } else {
        ensure!(
            args.len() >= 2,
            "usage: headscale_mini init|hub-init|update-init|public|issue|issue-reader|abort-invites|list-serials|revoke-serial|check|run|run-confined|revoke|pair-hub|check-pair|pack-raw|unpack-raw DIR [argument]"
        );
        Path::new(&args[1])
    };
    let cmd = if guest { "run" } else { args[0].as_str() };
    if !guest {
        let count = match cmd {
            "pair-hub" | "check-pair" | "pack-raw" | "unpack-raw" | "revoke" | "revoke-serial"
            | "issue-reader" => 3,
            _ => 2,
        };
        ensure!(args.len() == count, "wrong number of command arguments");
    }
    if cmd == "unpack-raw" {
        return raw::export(dir, Path::new(&args[2]));
    }
    if cmd == "hub-init" {
        return state::init_hub(dir);
    }
    if cmd == "init" {
        if !dir.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(dir)?;
        }
        Registry::open(dir, true)?;
        return Ok(());
    }
    #[cfg(feature = "arti-probe")]
    if cmd == "provision-onion" && args.len() == 2 {
        let _lock = Registry::open(dir, false)?;
        let cfg = configured(dir)?;
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async { offline::provision(dir, &cfg) });
    }
    if cmd == "pack-raw" && args.len() == 3 {
        let _lock = Registry::open(dir, false)?;
        sync::Keys::load(dir, &configured(dir)?)?;
        return raw::create(dir, Path::new(&args[2]));
    }
    let mut db = Registry::open(dir, false)?;
    match cmd {
        "pair-hub" | "check-pair" => {
            provision::pair(
                dir,
                Path::new(&args[2]),
                &configured(dir)?,
                cmd == "pair-hub",
            )?;
            println!("Hub and broker pairing verified");
        }
        "abort-invites" => {
            let (count, discovery_keys) = db.abort_invites()?;
            remove_revoked_discovery_keys(dir, &discovery_keys)?;
            println!("Invalidated {count} outstanding invitations");
        }
        "list-serials" => println!("{}", serde_json::to_string(&db.list_serials()?)?),
        "revoke-serial" => {
            let discovery_keys = db.revoke_serial(&args[2])?;
            remove_revoked_discovery_keys(dir, &discovery_keys)?;
        }
        "update-init" => state::update_keys(dir)?,
        "public" => println!(
            "{}",
            hex::encode(control_proto::public(&read_key(dir, "lease.key")?))
        ),
        "issue" => println!("{}", db.issue()?),
        "issue-reader" => {
            // Offline only. The same exclusive registry lock guards discovery
            // and invitation issuance. Only public X25519 data enters argv.
            let mut cfg = configured(dir)?;
            let label = args[2].clone();
            ensure!(
                !cfg.discovery.iter().any(|k| k.eq_ignore_ascii_case(&label)),
                "duplicate discovery key"
            );
            cfg.discovery.push(label);
            onion::config(&cfg.discovery, cfg.nickname.as_deref())?;
            let invite = db.issue_for_discovery(&args[2])?;
            state::atomic_write(&dir.join("config.json"), &serde_json::to_vec(&cfg)?)?;
            raw::checkpoint()?;
            println!("{invite}");
        }
        "revoke" if args.len() == 3 => {
            let discovery_keys = db.revoke(state::node_key(&args[2])?)?;
            remove_revoked_discovery_keys(dir, &discovery_keys)?;
        }
        "check" => {
            let cfg = configured(dir)?;
            sync::Keys::load(dir, &cfg)?;
            read_key(dir, "noise.key")?;
            read_key(dir, "lease.key")?;

            println!("Configuration valid");
        }
        "run" | "run-confined" => {
            let cfg = configured(dir)?;
            let keys = sync::Keys::load(dir, &cfg)?;
            let secret = read_key(
                dir,
                if cfg!(feature = "ts2021") {
                    "noise.key"
                } else {
                    "lease.key"
                },
            )?;
            if guest || cmd == "run-confined" {
                sandbox::install_guest_seccomp()?;
                eprintln!("headscale_mini: guest seccomp active before Tokio");
            }
            db.new_session()?;
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?
                .block_on(run(dir, db, cfg, keys, secret))?;
        }
        _ => bail!("unknown command or missing argument"),
    }
    Ok(())
}

fn main() -> Result<()> {
    // Install the broker's chosen provider explicitly before any Arti runtime.
    // This is the pinned redb413 TLS baseline. The separate X-Wing envelope
    // protects PSK provisioning, not this classical TLS connection.
    #[allow(
        deprecated,
        reason = "ring has no hybrid TLS group; use the pinned baseline"
    )]
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("unexpected preinstalled TLS provider"))?;
    let init = std::process::id() == 1;
    let guest_child =
        cfg!(feature = "asterinas") && std::env::args_os().skip(1).eq(["run-asterinas-guest"]);
    if guest_child {
        ensure!(
            fs::read_to_string("/proc/cmdline")?
                .split_ascii_whitespace()
                .any(|arg| arg == "hsm.single_guest=1"),
            "guest service requires hsm.single_guest=1"
        );
    }
    let guest = init || guest_child;
    let result = start(guest);
    if guest {
        if let Err(e) = &result {
            eprintln!("headscale_mini: startup or service failure: {e}");
        }
    }
    if init {
        // PID 1 cannot exit normally. Flush the state disk before stopping.
        unsafe {
            libc::sync();
            libc::reboot(sandbox::SHUTDOWN_CMD);
        }
        loop {
            std::thread::park();
        }
    }
    result
}

#[cfg(test)]
#[path = "../tests/asterinas/lab.rs"]
mod lab;

#[cfg(test)]
mod serial_cli_tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    #[test]
    fn revoke_cleanup_preserves_initial_recovery_discovery_key() -> Result<()> {
        let dir = std::env::temp_dir().join(hex::encode(state::random()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let hub = x25519_dalek::x25519([8; 32], x25519_dalek::X25519_BASEPOINT_BYTES);
        let cfg = Config {
            hub_key: format!("nodekey:{}", hex::encode(hub)),
            endpoint: "203.0.113.2:51820".parse()?,
            sync_bind: "127.0.0.1:9001".parse()?,
            sync_hub: "10.0.2.2:51820".parse()?,
            discovery: vec!["recovery-key".into(), "client-key".into()],
            nickname: None,
        };
        state::atomic_write(&dir.join("config.json"), &serde_json::to_vec(&cfg)?)?;

        remove_revoked_discovery_keys(&dir, &["CLIENT-KEY".into()])?;
        let restored = Config::read(&dir)?;
        assert_eq!(restored.discovery, vec!["recovery-key"]);
        remove_revoked_discovery_keys(&dir, &["recovery-key".into()])?;
        let restored = Config::read(&dir)?;
        assert_eq!(restored.discovery, vec!["recovery-key"]);

        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
