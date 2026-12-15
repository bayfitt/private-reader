//! Explicit network test. Uses a temporary restricted onion and a loopback hub.
//! Run with the compact controller executable in READER_TEST_BROKER.
use anyhow::{ensure, Context, Result};
use control_proto::{public, Bootstrap, Key, Message, Site, HUB_IP};
use reader_client::{DirectSession, Reader, Route};
use std::{
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{Child, Command},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::UdpSocket,
    time::{sleep, timeout},
};
use tor_hscrypto::pk::HsId;
use wg_link::{hub::Hub, managed::ManagedHub};

fn key() -> Key {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).unwrap();
    bytes
}
struct Fixture {
    broker: Option<Child>,
    dir: PathBuf,
}
impl Fixture {
    fn stop(&mut self) {
        if let Some(mut child) = self.broker.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}
async fn echo(mut hub: ManagedHub, data: UdpSocket) -> Result<()> {
    let mut packet = [0u8; 2048];
    loop {
        let (n, from) = data.recv_from(&mut packet).await?;
        let mut outputs = Vec::new();
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        if let Ok(Some(mut ip)) = hub.receive(from, &packet[..n], now, |d| outputs.push(d)) {
            ensure!(ip[16..20] == HUB_IP);
            let (hdr, tail) = ip.split_at_mut(16);
            hdr[12..16].swap_with_slice(&mut tail[..4]);
            outputs.push(hub.send_ipv4(&ip)?);
        }
        for out in outputs {
            data.send_to(&out.bytes, out.endpoint).await?;
        }
    }
}
async fn probe(t: &mut DirectSession) -> Result<()> {
    let mut ip = vec![0u8; 32];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&32u16.to_be_bytes());
    ip[8] = 64;
    ip[9] = 253;
    ip[12..16].copy_from_slice(&t.assigned_ip().octets());
    ip[16..20].copy_from_slice(&HUB_IP);
    let mut sum: u32 = ip[..20]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|n| u16::from_be_bytes([n[0], n[1]]) as u32)
        .sum();
    while sum > 65535 {
        sum = (sum >> 16) + (sum & 65535)
    }
    ip[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    getrandom::fill(&mut ip[20..]).unwrap();
    t.send_ipv4(&ip).await?;
    let response = timeout(Duration::from_secs(3), t.receive_ipv4()).await??;
    ensure!(
        response[12..16] == HUB_IP && response[20..] == ip[20..],
        "probe mismatch"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the Tor network and the compact controller binary"]
async fn restricted_bootstrap_wireguard_and_brokerless_reopen() -> Result<()> {
    let exe =
        env::var_os("READER_TEST_BROKER").context("READER_TEST_BROKER must name headscale_mini")?;
    let dir = env::temp_dir().join(format!("reader-live-{}", hex::encode(key())));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let mut fixture = Fixture { broker: None, dir };
    let server = fixture.dir.join("broker");
    let mobile = fixture.dir.join("mobile");
    let wg = key();
    let fixed = x25519_dalek::x25519(wg, x25519_dalek::X25519_BASEPOINT_BYTES);
    let root = key();
    let mut reader = Reader::open(&mobile, public(&root), fixed)?;
    let descriptor = reader.discovery_descriptor();
    let data = UdpSocket::bind("127.0.0.1:51820").await?;
    let hub_signer = key();
    let bind = UdpSocket::bind("127.0.0.1:0").await?.local_addr()?;

    let admin = |cmd: &str| -> Result<String> {
        let out = Command::new(&exe).arg(cmd).arg(&server).output()?;
        ensure!(out.status.success(), "broker {cmd} failed");
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    };
    admin("init")?;
    fs::write(
        server.join("config.json"),
        format!(
            r#"{{"hub_key":"nodekey:{}","endpoint":"127.0.0.1:51820","sync_bind":"{bind}","sync_hub":"{}","discovery":["{descriptor}"]}}"#,
            hex::encode(fixed),
            data.local_addr()?
        ),
    )?;
    fs::write(server.join("hub-update.pub"), public(&hub_signer))?;
    admin("check")?;
    let token = hex::decode(&admin("issue")?[7..])?.try_into().unwrap();
    let lease_key = hex::decode(admin("public")?)?.try_into().unwrap();
    let broker_pin = fs::read(server.join("broker-update.pub"))?
        .try_into()
        .unwrap();
    let hub = Hub::new(
        wg,
        fs::read(server.join("psk-root.key"))?.try_into().unwrap(),
    )?;
    let hub = ManagedHub::new(hub, bind.ip(), broker_pin, hub_signer, key())?;
    let mode = if env::var_os("READER_TEST_CONFINED").is_some() {
        "run-confined"
    } else {
        "run"
    };
    fixture.broker = Some(Command::new(exe).arg(mode).arg(&server).spawn()?);
    let responder = tokio::spawn(echo(hub, data));
    let name = server.join("hostname");
    for _ in 0..120 {
        if name.is_file() {
            break;
        }
        ensure!(
            fixture.broker.as_mut().unwrap().try_wait()?.is_none(),
            "broker exited"
        );
        sleep(Duration::from_secs(1)).await;
    }
    let id: HsId = fs::read_to_string(name)?.trim().parse()?;
    let profile = Bootstrap {
        epoch: 1,
        expires: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 1200,
        hub: fixed,
        primary: Site {
            onion_id: id.into(),
            lease_key,
        },
        standby: None,
    };
    reader.rotate(&profile.sign(&root).unwrap())?;
    // Give the directory time to publish the disposable descriptor.
    sleep(Duration::from_secs(10)).await;
    let mut retries = 2;
    let mut session = loop {
        match reader
            .dial_with_status(Some(token), |s| eprintln!("{s:?}"))
            .await
        {
            Ok((Route::Primary, s)) => break s,
            Ok(_) => anyhow::bail!("unexpected cached lease"),
            Err(e) if retries > 0 => {
                eprintln!("{e}");
                retries -= 1;
                sleep(Duration::from_secs(5)).await;
            }
            Err(e) => return Err(e),
        }
    };
    probe(&mut session).await?;
    drop((session, reader));
    fixture.stop();
    let mut reopened = Reader::open(&mobile, public(&root), fixed)?;
    let (route, mut second) = timeout(
        Duration::from_secs(4),
        reopened.dial_with_status(None, |s| eprintln!("{s:?}")),
    )
    .await??;
    assert_eq!(route, Route::Cached);
    probe(&mut second).await?;
    responder.abort();
    Ok(())
}
