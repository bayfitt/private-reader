//! Replay a signed lease across separate Reader client processes.
//! Run on isolated loopback, or in reader-isp's disposable server namespace.
//! This is test code. It neither needs nor accepts real site credentials.
#![forbid(unsafe_code)]
use anyhow::{bail, ensure, Result};
use control_proto::{
    peer_wire::Peer, public, punch::Paths, Bootstrap, EndpointLease, Key, Message, RegisterRequest,
    Site,
};
use reader_client::{Reader, Route, Stage};
use reader_kem::{Offer, VerifiedOffer};
use std::{
    cell::Cell,
    env, fs,
    net::SocketAddr,
    os::unix::fs::DirBuilderExt,
    path::Path,
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{net::UdpSocket, time::timeout};
use wg_link::{hub::Hub, Action};

const REFRESH: i32 = 4;
const LAB_HUB: &str = "198.51.100.1:51820";
fn fresh() -> Key {
    let mut buf = [0; 32];
    getrandom::fill(&mut buf).unwrap();
    buf
}

async fn link_echo(conn: &mut reader_client::DirectSession) -> Result<()> {
    // Experimental IP protocol 253, valid checksum, unique four-byte payload.
    let mut packet = [
        0x45, 0, 0, 24, 0, 0, 0, 0, 64, 253, 0xb1, 0x66, 100, 64, 0, 2, 100, 64, 0, 1, 0, 0, 0, 0,
    ];
    packet[20..].copy_from_slice(&fresh()[..4]);
    conn.send_ipv4(&packet).await?;
    packet[12..20].rotate_left(4);
    ensure!(conn.receive_ipv4().await? == packet);
    Ok(())
}

async fn client(held: u16) -> Result<()> {
    let (root, hub, endpoint): (Key, Key, SocketAddr) =
        postcard::from_bytes(&fs::read("pins.bin")?)?;
    let local = if endpoint.ip().is_loopback() {
        endpoint.ip()
    } else {
        ensure!(endpoint == LAB_HUB.parse::<SocketAddr>()?);
        "10.77.0.2".parse()?
    };
    let _busy = if held == 0 {
        None
    } else {
        Some(UdpSocket::bind((local, held)).await?)
    };
    let mut reader = Reader::open(Path::new("test"), root, hub)?;
    let (route, mut conn) = reader
        .dial_rendezvous(None, [8; 32], &[], Some(Paths::default()), |s| {
            match s {
                Stage::Handshaking(Route::Cached) | Stage::Connected(Route::Cached) => (),
                // Stop before contacting Arti. Distinguish a requested refresh
                // from both an authenticated echo and a failed test harness.
                Stage::Refreshing | Stage::Recovering(_) => std::process::exit(REFRESH),
                _ => panic!("unexpected setup stage"),
            }
        })
        .await?;
    ensure!(route == Route::Cached && conn.endpoint() == endpoint);
    link_echo(&mut conn).await
}

struct Fixture<'a> {
    dir: &'a Path,
    socket: UdpSocket,
    hub: Hub,
    peers: [Peer; 1],
}

impl<'a> Fixture<'a> {
    async fn new(dir: &'a Path, endpoint: SocketAddr) -> Result<Self> {
        let socket = if endpoint.ip().is_loopback() {
            UdpSocket::bind(endpoint).await?
        } else {
            ensure!(endpoint == LAB_HUB.parse::<SocketAddr>()?);
            UdpSocket::bind("10.76.0.2:51820").await?
        };
        let (root, site, psk) = (fresh(), fresh(), fresh());
        let hub = Hub::new(fresh(), psk)?;
        let h = hub.public_key();
        let at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let expires = at + 3600;
        let profile = Bootstrap {
            hub: h,
            epoch: 1,
            expires,
            primary: Site {
                onion_id: public(&fresh()),
                lease_key: public(&site),
            },
            standby: None,
        };
        let test = dir.join("test");
        let mut reader = Reader::open(&test, public(&root), h)?;
        reader.rotate(&profile.sign(&root).unwrap())?;
        // Only decode the synthetic identity generated above. This fixture
        // uses an in-process issuer to start at the saved-lease boundary.
        let (sign, wg, _): (Key, Key, Key) =
            postcard::from_bytes(&fs::read(test.join("device.bin"))?)?;
        let node = reader.node_public();
        let machine = public(&sign);
        let request = RegisterRequest {
            machine,
            node,
            hub: h,
            nonce: [0; 32],
            invite: None,
        };
        let (offer, bytes) = Offer::start(request, &sign).unwrap();
        let verified = VerifiedOffer::parse(&bytes).unwrap();
        let assigned = [100, 64, 0, 2];
        let lease = EndpointLease {
            machine,
            node,
            hub: h,
            nonce: verified.request().nonce,
            assigned,
            endpoint,
            issued: at,
            expires,
        };
        let reply = verified.respond(lease, &site, &psk).unwrap();
        let session = offer.finish(&reply, &public(&site), request, at).unwrap();
        fs::write(test.join("lease.bin"), session.cache(&wg).unwrap())?;
        fs::write(
            dir.join("pins.bin"),
            postcard::to_allocvec(&(public(&root), h, endpoint))?,
        )?;
        Ok(Self {
            dir,
            socket,
            hub,
            peers: [Peer {
                key: node,
                ip: assigned,
            }],
        })
    }

    async fn probe(&mut self, wifi: Option<u32>, held: u16) -> Result<Option<u16>> {
        let mut cmd = if let Some(pid) = wifi {
            let mut cmd = Command::new("/usr/bin/nsenter");
            cmd.arg(format!("--net=/proc/{pid}/ns/net"))
                .arg("--")
                .arg(env::current_exe()?);
            cmd
        } else {
            Command::new(env::current_exe()?)
        };
        let mut child = cmd
            .arg("child")
            .arg(held.to_string())
            .current_dir(self.dir)
            .spawn()?;
        let result = timeout(Duration::from_secs(6), async {
            let mut port = None;
            let mut buf = [0; 1500];
            loop {
                if let Some(exit) = child.try_wait()? {
                    return match (exit.code(), port) {
                        (Some(0), Some(p)) => Ok(Some(p)),
                        (Some(REFRESH), None) => Ok(None),
                        _ => bail!("client exited without completing its check: {exit}"),
                    };
                }
                let Ok(data) =
                    timeout(Duration::from_millis(12), self.socket.recv_from(&mut buf)).await
                else {
                    continue;
                };
                let (n, source) = data?;
                ensure!(if wifi.is_some() {
                    source.ip().to_string() == "203.0.113.2"
                } else {
                    source.ip().is_loopback()
                });
                let packet = match self.hub.receive_datagram(source, &buf[..n], &self.peers)? {
                    Action::SendToNetwork(out) => out,
                    Action::DeliverIpv4(mut ip) => {
                        ip[12..20].rotate_left(4);
                        port = Some(source.port());
                        self.hub.send_ipv4(&ip, &self.peers)?
                    }
                    Action::Done => continue,
                };
                ensure!(packet.endpoint == source);
                self.socket.send_to(&packet.bytes, source).await?;
            }
        })
        .await;
        if !matches!(result, Ok(Ok(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        result?
    }

    async fn loopback(&mut self) -> Result<()> {
        let port = self
            .probe(None, 0)
            .await?
            .ok_or_else(|| anyhow::anyhow!("unexpected refresh"))?;
        ensure!(
            self.probe(None, 0).await? == Some(port),
            "cached port changed"
        );
        let fallback = self.probe(None, port).await?;
        ensure!(
            fallback.is_some() && fallback != Some(port),
            "port collision not handled"
        );
        ensure!(
            self.probe(None, 0).await? == Some(port),
            "released port was not recovered"
        );
        let family = if self.socket.local_addr()?.is_ipv4() {
            4
        } else {
            6
        };
        println!("IPv{family} 4 fresh processes, encrypted echo OK, cached port reused, busy fallback and recovery OK, no Tor");
        Ok(())
    }

    // A new 'set' allocates a fresh conntrack zone even for unchanged modes.
    // A punch uses the port learned in the port-preserving positive control.
    async fn two_isps(&mut self, wifi: u32) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let ctl = format!("/proc/{wifi}");
        ensure!(
            wifi > 1
                && fs::metadata(format!("{ctl}/ns/user"))?.ino()
                    == fs::metadata("/proc/self/ns/user")?.ino()
        );
        ensure!(
            fs::metadata(format!("{ctl}/ns/net"))?.ino()
                != fs::metadata("/proc/self/ns/net")?.ino()
        );
        let cmdline = fs::read(format!("{ctl}/cmdline"))?;
        let mut args = cmdline.split(|b| *b == 0);
        ensure!(
            args.next().is_some_and(|s| s.ends_with(b"/reader-lab"))
                && args.next() == Some(&b"__serve"[..])
                && args.next() == Some(&b"wifi"[..])
                && args.next() == Some(&b"--network-only"[..])
        );
        let map = fs::read_to_string("/proc/self/uid_map")?;
        let ids = map.split_whitespace().collect::<Vec<_>>();
        ensure!(
            matches!(ids.as_slice(), ["0", outer, "1"] if *outer != "0"),
            "use a disposable user namespace"
        );
        let set = |phone, server| -> Result<()> {
            let output = Command::new("reader-isp")
                .args(["set", phone, server])
                .output()?;
            ensure!(output.status.success(), "failed to set ISP profile");
            Ok(())
        };
        set("direct_eim", "public_hub")?;
        let port = self
            .probe(Some(wifi), 0)
            .await?
            .ok_or_else(|| anyhow::anyhow!("control failed"))?;
        println!("learn encrypted echo");
        enum Step {
            Reopen,
            Punch,
            Occupy,
        }
        enum Expect {
            Stable,
            Translated,
            Refresh,
        }
        use Expect::*;
        use Step::*;
        let both = Some(("direct_eim", "direct_eim"));
        let strict = Some(("strict_sym", "strict_sym"));
        let restricted = Some(("strict_sym", "direct_eim"));
        let reachable = Some(("strict_sym", "public_hub"));
        let blocked = Some(("udp_block", "public_hub"));
        let initial = Some(("direct_eim", "public_hub"));
        for (case, modes, step, expected) in [
            ("pair", both, Punch, Stable),
            ("cached", None, Reopen, Stable),
            ("busy", None, Occupy, Refresh),
            ("free", None, Reopen, Stable),
            ("expired", both, Reopen, Refresh),
            ("repunch", None, Punch, Stable),
            ("sym-both", strict, Punch, Refresh),
            ("sym-client", restricted, Punch, Refresh),
            ("sym-public", reachable, Reopen, Translated),
            ("blackhole", blocked, Reopen, Refresh),
            ("recovered", initial, Reopen, Stable),
        ] {
            if let Some((phone, server)) = modes {
                set(phone, server)?;
            }
            let held = match step {
                Reopen => 0,
                Occupy => port,
                Punch => {
                    self.socket.send_to(&[0; 32], ("203.0.113.2", port)).await?;
                    0
                }
            };
            let start = Instant::now();
            let result = self.probe(Some(wifi), held).await?;
            println!(
                "{case} {} {} ms",
                if result.is_some() {
                    "encrypted echo"
                } else {
                    "refresh requested"
                },
                start.elapsed().as_millis()
            );
            match (expected, result) {
                (Stable, Some(p)) => ensure!(p == port, "port changed"),
                (Translated, Some(p)) => {
                    ensure!((42000..43000).contains(&p), "missing symmetric translation")
                }
                (Refresh, None) => {
                    ensure!(start.elapsed() >= Duration::from_secs(3), "early failure")
                }
                _ => bail!("unexpected result for {case}"),
            }
        }
        Ok(())
    }
}

async fn trial(ep: &str, wifi: Option<u32>) -> Result<()> {
    let dir = env::temp_dir().join(format!("reader-check-{}", hex::encode(fresh())));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let result = async {
        let mut f = Fixture::new(&dir, ep.parse()?).await?;
        match wifi {
            Some(pid) => f.two_isps(pid).await,
            None => f.loopback().await,
        }
    }
    .await;
    fs::remove_dir_all(&dir)?;
    result
}

// Exercise the same open socket across a real idle interval. Neither the
// client nor the loopback fixture requires a production account or Tor.
async fn idle(socket_family: &str, delay: Duration) -> Result<()> {
    let endpoint = match socket_family {
        "v4" => "127.0.0.1:51820",
        "v6" => "[::1]:51820",
        _ => bail!("idle check expects v4 or v6"),
    };
    ensure!(
        delay >= Duration::from_secs(1) && delay <= Duration::from_secs(1800),
        "idle check expects 1 through 1800 seconds"
    );
    let dir = env::temp_dir().join(format!("reader-idle-{}", hex::encode(fresh())));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let result = async {
        let mut fixture = Fixture::new(&dir, endpoint.parse()?).await?;
        let (root, hub, endpoint): (Key, Key, SocketAddr) =
            postcard::from_bytes(&fs::read(dir.join("pins.bin"))?)?;
        let mut reader = Reader::open(&dir.join("test"), root, hub)?;
        let idle = Cell::new(false);
        let port = Cell::new(None);
        let mut buf = [0; 1500];
        let serve = async {
            loop {
                let (n, source) = fixture.socket.recv_from(&mut buf).await?;
                ensure!(source.ip().is_loopback(), "non-test source");
                ensure!(!idle.get(), "client sent a packet while idle");
                ensure!(source.port() == port.get().unwrap_or(source.port()), "source port changed");
                port.set(Some(source.port()));
                let response = match fixture.hub.receive_datagram(source, &buf[..n], &fixture.peers)? {
                    Action::SendToNetwork(response) => response,
                    Action::DeliverIpv4(mut ip) => {
                        ip[12..20].rotate_left(4);
                        fixture.hub.send_ipv4(&ip, &fixture.peers)?
                    }
                    Action::Done => continue,
                };
                fixture.socket.send_to(&response.bytes, response.endpoint).await?;
            }
        };
        let read = async {
            let (route, mut conn) = reader.dial_with_status(None, |stage| {
                assert!(matches!(
                    stage,
                    Stage::Handshaking(Route::Cached) | Stage::Connected(Route::Cached)
                ));
            }).await?;
            ensure!(route == Route::Cached && conn.endpoint() == endpoint);
            timeout(Duration::from_secs(3), link_echo(&mut conn)).await??;
            println!("{socket_family} initial encrypted echo; idling {} s", delay.as_secs());
            idle.set(true);
            tokio::time::sleep(delay).await;
            idle.set(false);
            let start = Instant::now();
            let rekeyed = conn.rekey_if_due(Duration::from_secs(3)).await?;
            timeout(Duration::from_secs(3), link_echo(&mut conn)).await??;
            if delay >= Duration::from_secs(120) {
                ensure!(rekeyed, "old session keys were not refreshed");
            }
            println!(
                "{socket_family} encrypted echo after {} s idle in {} ms; rekeyed={rekeyed}; same port; no Tor",
                delay.as_secs(), start.elapsed().as_millis()
            );
            Ok(())
        };
        tokio::select! {
            result = read => result,
            result = serve => result,
        }
    }.await;
    fs::remove_dir_all(&dir)?;
    result
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => {
            trial("127.0.0.1:51820", None).await?;
            trial("[::1]:51820", None).await
        }
        [cmd, pid] if cmd == "--two-isp" => trial(LAB_HUB, Some(pid.parse()?)).await,
        [cmd, family, seconds] if cmd == "--idle" => {
            idle(family, Duration::from_secs(seconds.parse()?)).await
        }
        [cmd, port] if cmd == "child" => {
            timeout(Duration::from_secs(5), client(port.parse()?)).await?
        }
        _ => bail!("usage: cached_reopen [--two-isp WIFI_LAB_PID | --idle v4|v6 SECONDS]"),
    }
}
