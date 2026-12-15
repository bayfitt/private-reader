//! Private control link. The owner process keeps the signing and vault keys.
//! The namespace worker forwards signed, bounded packets with no credentials.
use crate::{
    disk::{Guest, save_json, sync},
    sign::command,
};
use anyhow::{Context, Result, ensure};
use control_proto::{
    Key, MAX_FRAME, Message,
    admin::{Change, GUEST_PORT, HOST_PORT, Receipt, Request, VALID_FOR},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    net::UdpSocket,
    os::unix::{
        fs::{FileTypeExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[derive(Deserialize, Serialize)]
pub struct Site {
    pub hub: String,
    pub onion: String,
    pub lease_key: String,
}

fn fresh<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0; N];
    getrandom::fill(&mut buf).map_err(|_| anyhow::anyhow!("private entropy unavailable"))?;
    Ok(buf)
}
pub(crate) fn private(path: &Path) -> Result<Zeroizing<Key>> {
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_file() && m.len() == 32 && m.permissions().mode() & 0o077 == 0,
        "invalid operator key"
    );
    let mut bytes = Zeroizing::new([0; 32]);
    File::open(path)?.read_exact(&mut *bytes)?;
    ensure!(*bytes != [0; 32], "invalid operator identity");
    Ok(bytes)
}
fn create(path: &Path, key: &Key) -> Result<()> {
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(key)?;
    f.sync_all()?;
    sync(path.parent().context("missing parent")?)
}

/// Initial deployment or an explicit offline upgrade under Guest's disk lock.
/// Never replace the authority on retry. Both key files stay outside the VM.
pub fn provision(guest: &Guest) -> Result<()> {
    let base = &guest.base;
    let root = &guest.reader;
    let pin = root.join("operator.pub");
    for leaf in ["operator.seed", "invite.vault"] {
        let path = base.join(leaf);
        if !path.try_exists()? {
            ensure!(!pin.try_exists()?, "missing existing authority key");
            create(&path, &Zeroizing::new(fresh()?))?;
        }
    }
    let seed = private(&base.join("operator.seed"))?;
    ensure!(
        *seed != *private(&base.join("invite.vault"))?,
        "separate vault key required"
    );
    let public = control_proto::public(&seed);
    if pin.try_exists()? {
        ensure!(fs::read(&pin)? == public, "operator authority mismatch");
    } else {
        create(&pin, &public)?;
    }
    let cfg: serde_json::Value = serde_json::from_reader(File::open(root.join("config.json"))?)?;
    let hub = cfg["hub_key"]
        .as_str()
        .and_then(|s| s.strip_prefix("nodekey:"))
        .context("missing hub")?;
    let lease = String::from_utf8(command(Command::new(&guest.admin).arg("public").arg(root))?)?;
    let site = Site {
        hub: hub.to_owned(),
        onion: fs::read_to_string(root.join("hostname"))?.trim().to_owned(),
        lease_key: lease.trim().to_owned(),
    };
    let identity = base.join("management.json");
    if identity.try_exists()? {
        let old: Site = serde_json::from_reader(File::open(&identity)?)?;
        ensure!(
            old.hub == site.hub && old.lease_key == site.lease_key && old.onion == site.onion,
            "unexpected service identity change"
        );
    }
    save_json(&identity, &site)?;
    Ok(())
}

fn endpoint(base: &Path) -> PathBuf {
    base.join("state/manage.sock")
}
fn read_frame(stream: &mut UnixStream) -> Result<Vec<u8>> {
    let mut len = [0; 2];
    stream.read_exact(&mut len)?;
    let size = u16::from_be_bytes(len) as usize;
    ensure!(
        (69..=MAX_FRAME).contains(&size),
        "bad management frame size"
    );
    let mut data = vec![0; size];
    stream.read_exact(&mut data)?;
    Ok(data)
}
fn send_frame(stream: &mut UnixStream, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= MAX_FRAME, "oversized management frame");
    stream.write_all(&(data.len() as u16).to_be_bytes())?;
    stream.write_all(data)?;
    Ok(())
}
fn from_hex(value: &str) -> Result<Key> {
    let mut key = [0; 32];
    hex::decode_to_slice(value, &mut key)?;
    ensure!(key != [0; 32], "empty key");
    Ok(key)
}

pub fn call(base: &Path, change: Change) -> Result<Receipt> {
    let site: Site = serde_json::from_reader(File::open(base.join("management.json"))?)?;
    let seed = private(&base.join("operator.seed"))?;
    let request = Request {
        hub: from_hex(&site.hub)?,
        nonce: fresh()?,
        expires: crate::events::now()
            .checked_add(VALID_FOR - control_proto::update::CLOCK_MARGIN)
            .context("clock overflow")?,
        change,
    };
    let frame = request
        .sign(&seed)
        .map_err(|_| anyhow::anyhow!("admin signature failed"))?;
    let mut stream =
        UnixStream::connect(endpoint(base)).context("private control socket unavailable")?;
    stream.set_read_timeout(Some(Duration::from_secs(14)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    send_frame(&mut stream, &frame)?;
    let ack = Receipt::verify(&read_frame(&mut stream)?, &from_hex(&site.lease_key)?)
        .map_err(|_| anyhow::anyhow!("invalid broker signature"))?;
    ack.check(&frame)
        .map_err(|_| anyhow::anyhow!("unrelated broker receipt"))?;
    Ok(ack)
}

fn forward(mut client: UnixStream, socket: &UdpSocket, verifier: &Key) -> Result<()> {
    client.set_read_timeout(Some(Duration::from_secs(2)))?;
    client.set_write_timeout(Some(Duration::from_secs(2)))?;
    let frame = read_frame(&mut client)?;
    let mut buf = [0; MAX_FRAME + 1];
    // The broker serializes writes. Retry the same command on loss, never
    // allocate a second credential in response to an uncertain outcome.
    for wait in [1u64, 3, 7] {
        socket.send(&frame)?;
        let end = Instant::now() + Duration::from_secs(wait);
        while let Some(budget) = end.checked_duration_since(Instant::now()) {
            socket.set_read_timeout(Some(budget.max(Duration::from_millis(1))))?;
            let n = match socket.recv(&mut buf) {
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e.into()),
            };
            if let Ok(receipt) = Receipt::verify(&buf[..n], verifier) {
                if receipt.check(&frame).is_ok() {
                    return send_frame(&mut client, &buf[..n]);
                }
            }
        }
    }
    anyhow::bail!("broker did not confirm the command")
}

/// Called only inside the already isolated network namespace after the
/// supervisor acquires the instance lock. No listener on the physical LAN.
pub fn start_relay(base: &Path) -> Result<()> {
    if !base.join("management.json").try_exists()? {
        return Ok(());
    }
    let site: Site = serde_json::from_reader(File::open(base.join("management.json"))?)?;
    let verifier = from_hex(&site.lease_key)?;
    let socket = UdpSocket::bind(("10.0.2.2", HOST_PORT))?;
    socket.connect(("10.0.2.15", GUEST_PORT))?;
    let path = endpoint(base);
    if path.try_exists()? {
        ensure!(
            path.symlink_metadata()?.file_type().is_socket(),
            "unexpected management path"
        );
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    thread::Builder::new()
        .name("private-admin".to_owned())
        .spawn(move || {
            for client in listener.incoming() {
                match client {
                    Ok(client) => {
                        let _ = forward(client, &socket, &verifier);
                    }
                    Err(_) => thread::sleep(Duration::from_millis(250)),
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use control_proto::admin::Status;

    #[test]
    fn bridge_ignores_an_old_receipt_and_retries_identical_bytes_on_loss() -> Result<()> {
        let (mut owner, relay) = UnixStream::pair()?;
        let host = UdpSocket::bind("127.0.0.1:0")?;
        let guest = UdpSocket::bind("127.0.0.1:0")?;
        host.connect(guest.local_addr()?)?;
        guest.connect(host.local_addr()?)?;
        guest.set_read_timeout(Some(Duration::from_secs(5)))?;
        owner.set_read_timeout(Some(Duration::from_secs(5)))?;
        let signing = fresh()?;
        let pinned = control_proto::public(&signing);
        let worker = thread::spawn(move || forward(relay, &host, &pinned));
        let frame = Request {
            hub: fresh()?,
            nonce: fresh()?,
            expires: crate::events::now() + VALID_FOR,
            change: Change::Inspect([7; 12]),
        }
        .sign(&fresh()?)
        .unwrap();
        send_frame(&mut owner, &frame)?;
        let mut buf = [0; MAX_FRAME];
        let n = guest.recv(&mut buf)?;
        assert_eq!(&buf[..n], frame);
        // First reply lost. An old response, even when signed by the right
        // authority, and a forged response must not complete the command.
        guest.send(
            &Receipt::new(b"stale", Status::Issued, 1, true)
                .sign(&signing)
                .unwrap(),
        )?;
        guest.send(
            &Receipt::new(&frame, Status::Issued, 1, true)
                .sign(&fresh()?)
                .unwrap(),
        )?;
        let n = guest.recv(&mut buf)?;
        assert_eq!(&buf[..n], frame);
        let answer = Receipt::new(&frame, Status::Enrolled, 2, true)
            .sign(&signing)
            .unwrap();
        guest.send(&answer)?;
        assert_eq!(read_frame(&mut owner)?, answer);
        worker.join().unwrap()?;
        Ok(())
    }
}
