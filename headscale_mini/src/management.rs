//! Single-writer administration over the isolated guest link. There is no
//! Internet-facing listener, file path, remote shell, or credential in an RPC.
use crate::{control::Controller, state, sync};
use anyhow::{Context, Result};
use control_proto::{
    admin::{Change, Receipt, Request, Status, GUEST_PORT, HOST_PORT},
    Key, Message, MAX_FRAME,
};
use std::{
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::UdpSocket, sync::watch};

fn apply(
    app: &Controller,
    command: &Request,
    keys: &watch::Sender<Vec<String>>,
) -> Result<(Status, u64, bool)> {
    let browser = command.change.is_browser();
    let mut db = app
        .db
        .lock()
        .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
    let status = db.manage(&command.change, &app.config)?;
    let table = db.table();
    let generation = table.0;
    if !browser && !matches!(command.change, Change::Inspect(_)) {
        app.updates.send_if_modified(|old| {
            if old.0 == generation {
                return false;
            }
            *old = table;
            true
        });
        let descriptors = db.authorized_descriptors(&app.config.discovery)?;
        keys.send_if_modified(|old| {
            if *old == descriptors {
                return false;
            }
            *old = descriptors;
            true
        });
    }
    Ok((status, generation, browser))
}

async fn serve(
    socket: &UdpSocket,
    app: Arc<Controller>,
    keys: &watch::Sender<Vec<String>>,
    authority: &Key,
    signer: &Key,
    hub: &Key,
) -> Result<()> {
    let mut buf = [0u8; MAX_FRAME + 1];
    loop {
        let n = socket.recv(&mut buf).await?;
        let body = &buf[..n];
        let Ok(command) = Request::verify(body, authority) else {
            continue;
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        if command.check(hub, now).is_err() {
            continue;
        }
        let controller = app.clone();
        let updates = keys.clone();
        // Serialize administration and registration, and keep checkpoint I/O
        // off the relay and sync tasks. Timeouts never spawn duplicate work.
        let outcome =
            tokio::task::spawn_blocking(move || apply(&controller, &command, &updates)).await;
        let (status, generation, browser) = match outcome {
            Ok(Ok(reply)) => reply,
            _ => {
                eprintln!("headscale_mini: administration could not confirm a durable update");
                (Status::Unavailable, 0, false)
            }
        };
        let applied = browser || (generation != 0 && sync::acknowledged(generation));
        let response = Receipt::new(body, status, generation, applied)
            .sign(signer)
            .map_err(|_| anyhow::anyhow!("cannot sign receipt"))?;
        // A lost receipt can be requested again using the same serial and digest.
        let _ = socket.send(&response).await;
    }
}

pub async fn run(dir: &Path, app: Arc<Controller>, keys: watch::Sender<Vec<String>>) -> Result<()> {
    if !dir.join("operator.pub").try_exists()? {
        // Old deployments have no admin authority. Keep the ordinary reader
        // path operational, without opening a management socket.
        return std::future::pending().await;
    }
    let authority = state::read_key(dir, "operator.pub")?;
    control_proto::update::validate_pin(&authority)
        .map_err(|_| anyhow::anyhow!("invalid operator pin"))?;
    let signer = state::read_key(dir, "lease.key")?;
    let hub = state::node_key(&app.config.hub_key)?;
    let local = SocketAddr::new(app.config.sync_bind.ip(), GUEST_PORT);
    let remote = SocketAddr::new(app.config.sync_hub.ip(), HOST_PORT);
    let mut delay = 1;
    loop {
        let result: Result<()> = async {
            let socket = UdpSocket::bind(local).await.context("management socket")?;
            socket.connect(remote).await?;
            serve(&socket, app.clone(), &keys, &authority, &signer, &hub).await
        }
        .await;
        if result.is_err() {
            eprintln!("headscale_mini: private management link unavailable, retrying");
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
        delay = (delay * 2).min(30);
    }
}

#[cfg(all(test, not(feature = "ts2021")))]
mod tests {
    use super::*;
    use crate::state::{random, read_key, Config, Registry};
    use control_proto::{admin::VALID_FOR, public};
    use sha2::{Digest, Sha256};
    use std::{fs, os::unix::fs::DirBuilderExt, sync::Mutex};

    async fn exchange(
        socket: &UdpSocket,
        signed: &[u8],
        lease: &Key,
        status: Status,
    ) -> Result<Receipt> {
        socket.send(signed).await?;
        let mut buf = [0u8; MAX_FRAME + 1];
        let n = tokio::time::timeout(Duration::from_secs(3), socket.recv(&mut buf)).await??;
        let receipt = Receipt::verify(&buf[..n], lease).unwrap();
        receipt.check(signed).unwrap();
        assert_eq!(receipt.status, status);
        Ok(receipt)
    }

    #[tokio::test]
    async fn live_control_survives_loss_and_keeps_registration_and_revoke_in_sync() -> Result<()> {
        let dir = std::env::temp_dir().join(hex::encode(random()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let db = Registry::open(&dir, true)?;
        let hub = x25519_dalek::x25519([8; 32], x25519_dalek::X25519_BASEPOINT_BYTES);
        let authority = random()?;
        let signer = read_key(&dir, "lease.key")?;
        let lease = public(&signer);
        let guest = UdpSocket::bind("127.0.0.1:0").await?;
        let host = UdpSocket::bind("127.0.0.1:0").await?;
        guest.connect(host.local_addr()?).await?;
        host.connect(guest.local_addr()?).await?;
        let config = Config {
            hub_key: format!("nodekey:{}", hex::encode(hub)),
            endpoint: "203.0.113.2:51820".parse()?,
            sync_bind: guest.local_addr()?,
            sync_hub: host.local_addr()?,
            discovery: vec![format!("descriptor:x25519:{}", "a".repeat(52))],
            nickname: None,
        };
        let (tx, rx) = watch::channel(config.discovery.clone());
        let (updates, peers) = watch::channel(db.table());
        let app = Arc::new(Controller {
            traversal: crate::rendezvous::channel().0,
            psk_root: read_key(&dir, "psk-root.key")?,
            config,
            secret: signer,
            db: Mutex::new(db),
            updates,
        });
        let runner = app.clone();
        let task = tokio::spawn(async move {
            serve(&guest, runner, &tx, &public(&authority), &signer, &hub).await
        });
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let token = format!("reader-{}", hex::encode(random()?));
        let digest: Key = Sha256::digest(token.as_bytes()).into();
        let change = Change::Issue {
            digest,
            descriptor: format!("descriptor:x25519:{}a", "b".repeat(51))
                .as_str()
                .try_into()
                .unwrap(),
        };
        let id = change.serial();
        let sign = |change: Change| {
            Request {
                change,
                hub,
                nonce: random().unwrap(),
                expires: now + VALID_FOR,
            }
            .sign(&authority)
            .unwrap()
        };
        let issue = sign(change);
        let mut invalid = issue.clone();
        invalid[12] ^= 16;
        host.send(&invalid).await?;
        let expired = Request {
            hub,
            nonce: random()?,
            expires: now,
            change: Change::Revoke(id),
        }
        .sign(&authority)
        .unwrap();
        host.send(&expired).await?;
        exchange(&host, &issue, &lease, Status::Issued).await?;
        host.send(&expired).await?;
        exchange(&host, &issue, &lease, Status::Issued).await?;
        assert_eq!(rx.borrow().len(), 2);
        let machine = random()?;
        let node = x25519_dalek::x25519([5; 32], x25519_dalek::X25519_BASEPOINT_BYTES);
        {
            let mut db = app.db.lock().unwrap();
            assert_eq!(db.list_serials()?.len(), 1);
            db.register(machine, node, &token)?;
            assert!(db.register([6; 32], [7; 32], &token).is_err());
            app.updates.send_replace(db.table());
        }
        assert_eq!(peers.borrow().1.len(), 1);
        let enrolled = exchange(&host, &issue, &lease, Status::Enrolled).await?;
        let revoke = sign(Change::Revoke(id));
        let revoked = exchange(&host, &revoke, &lease, Status::Revoked).await?;
        assert!(revoked.generation > enrolled.generation);
        assert_eq!(peers.borrow().1.len(), 0);
        assert_eq!(rx.borrow().len(), 1);
        let replay = exchange(&host, &issue, &lease, Status::Revoked).await?;
        assert_eq!(replay.generation, revoked.generation);
        let browser_id = control_proto::admin::BrowserId::from([83; 16]);
        let browser_digest: Key = Sha256::digest(b"browser invite digest fixture").into();
        let browser_issue = sign(Change::BrowserIssue {
            id: browser_id,
            digest: browser_digest,
            expires_at: now + 600,
        });
        let browser_receipt = exchange(&host, &browser_issue, &lease, Status::Issued).await?;
        assert!(browser_receipt.hub_applied);
        assert_eq!(browser_receipt.generation, revoked.generation);
        assert_eq!(peers.borrow().1.len(), 0);
        assert_eq!(rx.borrow().len(), 1);
        task.abort();
        let _ = task.await;
        drop(app);
        let mut reopened = Registry::open(&dir, false)?;
        assert_eq!(reopened.list_serials()?[0].status, "revoked");
        assert_eq!(reopened.list_browser_invites()?.len(), 1);
        assert!(reopened.register(machine, node, &token).is_err());
        drop(reopened);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn browser_management_is_durable_without_peer_or_relay_sync() -> Result<()> {
        use crate::state::{random, read_key};
        use control_proto::admin::BrowserId;
        use std::os::unix::fs::DirBuilderExt;

        let dir = std::env::temp_dir().join(hex::encode(random()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let db = Registry::open(&dir, true)?;
        let generation = db.table().0;
        let hub = x25519_dalek::x25519([8; 32], x25519_dalek::X25519_BASEPOINT_BYTES);
        let config = Config {
            hub_key: format!("nodekey:{}", hex::encode(hub)),
            endpoint: "203.0.113.2:51820".parse()?,
            sync_bind: "127.0.0.1:9002".parse()?,
            sync_hub: "127.0.0.2:9003".parse()?,
            discovery: vec![format!("descriptor:x25519:{}", "a".repeat(52))],
            nickname: None,
        };
        let (updates, mut peers) = watch::channel(db.table());
        let (keys, mut subscriptions) = watch::channel(config.discovery.clone());
        let app = Controller {
            traversal: crate::rendezvous::channel().0,
            psk_root: read_key(&dir, "psk-root.key")?,
            secret: read_key(&dir, "lease.key")?,
            config,
            db: Mutex::new(db),
            updates,
        };
        let command = Request {
            hub,
            nonce: random()?,
            expires: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + VALID_FOR,
            change: Change::BrowserIssue {
                id: BrowserId::from([71; 16]),
                digest: random()?,
                expires_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 600,
            },
        };

        let (status, returned_generation, browser) = apply(&app, &command, &keys)?;
        assert_eq!(status, Status::Issued);
        assert_eq!(returned_generation, generation);
        assert!(browser, "browser mutations are acknowledged locally");
        assert!(!peers.has_changed()?);
        assert!(!subscriptions.has_changed()?);
        assert_eq!(app.db.lock().unwrap().table().0, generation);

        drop(app);
        let restored = Registry::open(&dir, false)?;
        assert_eq!(restored.table().0, generation);
        assert_eq!(restored.list_browser_invites()?.len(), 1);
        drop(restored);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
