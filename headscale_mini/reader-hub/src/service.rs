//! Dual-stack WireGuard with a private broker socket in production. The broker
//! uses one fixed source port for control and one ephemeral port per encrypted
//! onion transport. Both transports enter the same WireGuard peer table.
use crate::{catalog::Queries, web::Web};
use anyhow::{Context, Result, ensure};
use reader_snapshot::Snapshot;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::sockopt::{ipv6_v6only, set_ipv6_v6only},
    net::{AddressFamily, SocketFlags, SocketType, bind, ipproto, socket_with},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wg_link::{Datagram, WIREGUARD_PORT, hub::Hub, managed::ManagedHub};

type Key = [u8; 32];
// Cap the Internet packet before any signature checks or large allocation.
// The inner TCP interface emits at most 1200 bytes. A modestly larger peer
// packet fits too, without requiring huge per-packet buffers.
const MAX_OUTER: usize = 1500;

fn valid_bind_ipv4(bind: Ipv4Addr) -> bool {
    !bind.is_multicast() && !bind.is_broadcast()
}

fn valid_bind_ipv6(bind: Ipv6Addr) -> bool {
    bind.is_unspecified() || (!bind.is_multicast() && bind.to_ipv4_mapped().is_none())
}

fn ipv6_listener(address: Ipv6Addr, port: u16) -> Result<UdpSocket> {
    ensure!(valid_bind_ipv6(address), "invalid IPv6 UDP bind address");
    let fd = socket_with(
        AddressFamily::INET6,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        Some(ipproto::UDP),
    )?;
    set_ipv6_v6only(&fd, true)?;
    let addr = SocketAddr::V6(SocketAddrV6::new(address, port, 0, 0));
    bind(&fd, &addr)?;
    let socket = UdpSocket::from(fd);
    ensure!(ipv6_v6only(&socket)?, "IPv6 listener must be v6-only");
    socket.set_write_timeout(Some(Duration::from_millis(10)))?;
    Ok(socket)
}

fn socket_for<'a>(
    endpoint: SocketAddr,
    ipv4: &'a UdpSocket,
    ipv6: Option<&'a UdpSocket>,
) -> io::Result<&'a UdpSocket> {
    match endpoint {
        SocketAddr::V4(_) => Ok(ipv4),
        SocketAddr::V6(address) if address.ip().to_ipv4_mapped().is_none() => {
            ipv6.ok_or_else(|| {
                io::Error::new(io::ErrorKind::AddrNotAvailable, "IPv6 listener disabled")
            })
        }
        SocketAddr::V6(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPv4-mapped IPv6 endpoint rejected",
        )),
    }
}

// Matches Asterinas aster-bigtcp's UDP ephemeral range and the private
// namespace firewall. No control signature can be submitted via a relay.
fn private_frame(broker: SocketAddr, peer: SocketAddr, bytes: &[u8]) -> bool {
    if peer.ip() != broker.ip() {
        return false;
    }
    if peer == broker {
        return bytes.starts_with(b"PRC1");
    }
    (32768..=60999).contains(&peer.port()) && matches!(bytes.get(..4), Some([1..=4, 0, 0, 0]))
}

struct Ports<'a> {
    broker: SocketAddr,
    private: Option<&'a UdpSocket>,
    v4: &'a UdpSocket,
    v6: Option<&'a UdpSocket>,
}

impl Ports<'_> {
    fn public_input(&self, peer: SocketAddr, bytes: &[u8]) -> bool {
        if self.private.is_some() {
            // Public sockets cannot impersonate either internal port, even
            // if the host receives a spoofed packet on the physical LAN.
            peer.ip() != self.broker.ip() && !bytes.starts_with(b"PRC1")
        } else if peer.ip() == self.broker.ip() {
            private_frame(self.broker, peer, bytes)
        } else {
            !bytes.starts_with(b"PRC1")
        }
    }

    fn send(&self, packet: Datagram) {
        let to = packet.endpoint;
        let out = if to.ip() == self.broker.ip() {
            if !private_frame(self.broker, to, &packet.bytes) {
                return;
            }
            self.private.unwrap_or(self.v4)
        } else if !packet.bytes.starts_with(b"PRC1")
            && let Ok(socket) = socket_for(to, self.v4, self.v6)
        {
            socket
        } else {
            return;
        };
        // A lost datagram or unreachable peer must not end other sessions.
        let _ = out.send_to(&packet.bytes, to);
    }
}

fn recoverable_udp_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::AddrNotAvailable
    )
}

fn ready(flags: PollFlags) -> bool {
    flags.intersects(PollFlags::IN | PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL)
}

fn poll_timeout(wait: Duration) -> Timespec {
    Timespec {
        tv_sec: wait.as_secs().try_into().unwrap_or(i64::MAX),
        tv_nsec: wait.subsec_nanos().into(),
    }
}

fn poll_sockets(
    ipv4: &UdpSocket,
    ipv6: Option<&UdpSocket>,
    control: Option<&UdpSocket>,
    wait: Duration,
) -> Result<(bool, bool, bool)> {
    let mut fds = vec![PollFd::new(ipv4, PollFlags::IN)];
    if let Some(ipv6) = ipv6 {
        fds.push(PollFd::new(ipv6, PollFlags::IN));
    }
    if let Some(ctrl) = control {
        fds.push(PollFd::new(ctrl, PollFlags::IN));
    }
    let timeout = poll_timeout(wait);
    loop {
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) => break,
            Err(error) if error == rustix::io::Errno::INTR => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Ok((
        ready(fds[0].revents()),
        ipv6.is_some() && fds.get(1).is_some_and(|fd| ready(fd.revents())),
        control.is_some() && fds.last().is_some_and(|fd| ready(fd.revents())),
    ))
}

fn receive_one(
    socket: &UdpSocket,
    is_ready: bool,
    buffer: &mut [u8],
) -> io::Result<Option<(usize, SocketAddr)>> {
    if !is_ready {
        return Ok(None);
    }
    match socket.recv_from(buffer) {
        Ok(received) => Ok(Some(received)),
        Err(error) if recoverable_udp_error(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

struct Endpoint {
    hub: ManagedHub,
    broker: SocketAddr,
    _lock: fs::File,
}
fn read_private(dir: &Path, name: &str) -> Result<Vec<u8>> {
    let path = dir.join(name);
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.permissions().mode() & 0o077 == 0 && (1..=64).contains(&meta.len()),
        "invalid {name} or permissions"
    );
    Ok(fs::read(path)?)
}
fn secret(dir: &Path, name: &str) -> Result<Key> {
    let key: Key = read_private(dir, name)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid {name}"))?;
    ensure!(key != [0; 32], "empty {name}");
    Ok(key)
}
fn random() -> Result<u64> {
    getrandom::u64().map_err(|_| anyhow::anyhow!("entropy unavailable"))
}
impl Endpoint {
    fn open(keys: &Path) -> Result<Self> {
        let meta = keys.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
            "private keys directory required"
        );
        let lock = fs::File::open(keys)?;
        lock.try_lock().context("hub keys in use")?;
        let private = secret(keys, "wireguard.key")?;
        let signing = secret(keys, "hub-update.key")?;
        let psk_root = secret(keys, "psk-root.key")?;
        let pin = secret(keys, "broker-update.pub")?;
        ensure!(
            private != signing
                && signing != psk_root
                && control_proto::public(&signing) == secret(keys, "hub-update.pub")?,
            "invalid role keys"
        );
        let broker: SocketAddr =
            std::str::from_utf8(&read_private(keys, "broker-addr")?)?.parse()?;
        ensure!(
            broker.port() != 0
                && matches!(broker.ip(), std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_loopback()),
            "private broker address required"
        );
        let mut boot = [0; 32];
        getrandom::fill(&mut boot).map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
        let hub = ManagedHub::new(
            Hub::new(private, psk_root)?,
            broker.ip(),
            pin,
            signing,
            boot,
        )?;
        Ok(Self {
            hub,
            broker,
            _lock: lock,
        })
    }
    fn accept(
        &mut self,
        src: SocketAddr,
        data: &[u8],
        now: u64,
        send: impl FnMut(Datagram),
    ) -> Option<Vec<u8>> {
        if data.is_empty()
            || data.len() > MAX_OUTER
            || (data.starts_with(b"PRC1") && src != self.broker)
        {
            return None;
        }
        self.hub.receive(src, data, now, send).ok().flatten()
    }
}

// For the existing twelve-byte, protocol-253 link probe only. Swapping the
// addresses preserves the IPv4 checksum. No packet is ever forwarded.
fn link_check(ip: &mut [u8]) -> bool {
    if ip.len() != 32
        || ip[0] != 0x45
        || ip[9] != 253
        || ip[16..20] != peer_wire::HUB_IP
        || ip[2..4] != [0, 32]
        || ip[6] & 0xbf != 0
        || ip[7] != 0
    {
        return false;
    }
    let (head, body) = ip.split_at_mut(16);
    head[12..16].swap_with_slice(&mut body[..4]);
    true
}

// Only call this after WireGuard authentication, source-IP ownership checks
// and the generation check. Never log the remote socket, key, URL or text.
fn activity(
    times: &mut BTreeMap<Key, Instant>,
    peers: &[peer_wire::Peer],
    ip: &[u8],
    tick: Instant,
) -> Option<String> {
    let src = ip.get(12..16)?;
    let peer = peers.iter().find(|peer| src == peer.ip)?;
    if times
        .get(&peer.key)
        .is_some_and(|t| tick.saturating_duration_since(*t) < Duration::from_secs(60))
    {
        return None;
    }
    times.insert(peer.key, tick);
    Some(hex::encode_upper(&Sha256::digest(peer.key)[..12]))
}

pub fn serve(keys: &Path, db: Snapshot, bind: Ipv4Addr, bind_ipv6: Option<Ipv6Addr>) -> Result<()> {
    ensure!(valid_bind_ipv4(bind), "invalid IPv4 UDP bind address");
    if let Some(bind_ipv6) = bind_ipv6 {
        ensure!(valid_bind_ipv6(bind_ipv6), "invalid IPv6 UDP bind address");
    }
    let mut endpoint = Endpoint::open(keys)?;
    let socket4 = UdpSocket::bind((bind, WIREGUARD_PORT))?;
    socket4.set_nonblocking(true)?;
    socket4.set_write_timeout(Some(Duration::from_millis(10)))?;
    let socket6 = bind_ipv6
        .map(|address| ipv6_listener(address, WIREGUARD_PORT))
        .transpose()?;
    let (socket4, socket6, control) = if let Some(path) = std::env::var_os("READER_HUB_SOCKETS") {
        ensure!(
            bind.is_private() && socket6.is_none(),
            "control socket must be private IPv4"
        );
        let (ex4, ex6) = crate::listeners::from_host(Path::new(&path))?;
        eprintln!("reader-hub: private control and pre-bound IPv4 and IPv6 UDP listeners ready");
        (ex4, Some(ex6), Some(socket4))
    } else {
        (socket4, socket6, None)
    };
    let config = std::env::var("READER_STUN_SERVERS").ok();
    let ports = Ports {
        broker: endpoint.broker,
        private: control.as_ref(),
        v4: &socket4,
        v6: socket6.as_ref(),
    };
    let mut reflection = crate::reflection::Reflection::new(config.as_deref(), socket6.as_ref())?;
    let start = Instant::now();
    let mut next_timer = start;
    let mut web = Web::new(random()?);
    let queries = Queries::start(db)?;
    let mut frame = [0; MAX_OUTER + 1];
    let mut peers = Vec::<peer_wire::Peer>::new();
    let mut last_seen = BTreeMap::new();
    let mut generation = None;
    eprintln!(
        "reader-hub: IPv4 UDP listener ready{}; awaiting signed peer table",
        bind_ipv6.map_or(String::new(), |address| format!(
            "; IPv6 UDP listener on {address}"
        ))
    );
    loop {
        let interval = if peers.is_empty() {
            Duration::from_millis(200)
        } else {
            Duration::from_millis(8)
        };
        let until_timer = next_timer.saturating_duration_since(Instant::now());
        let wait = interval.min(until_timer);
        let (ipv4_ready, ipv6_ready, control_ready) =
            poll_sockets(&socket4, socket6.as_ref(), control.as_ref(), wait)?;
        let prior_grant = endpoint.hub.authorized().then(|| endpoint.hub.sequence());
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let tick = Instant::now();
        if tick >= next_timer {
            endpoint
                .hub
                .set_observed(reflection.service(tick, &socket4, socket6.as_ref()));
            endpoint.hub.service(now, |packet| ports.send(packet));
            next_timer = tick + Duration::from_millis(200);
        }
        let mut inputs = Vec::with_capacity(3);
        if let Some(control) = &control
            && let Some((len, from)) = receive_one(control, control_ready, &mut frame)?
            && private_frame(endpoint.broker, from, &frame[..len])
            && let Some(ip) = endpoint.accept(from, &frame[..len], now, |d| ports.send(d))
        {
            inputs.push(ip);
        }
        if let Some((len, from)) = receive_one(&socket4, ipv4_ready, &mut frame)?
            && !reflection.consume(from, &frame[..len], tick)
            && ports.public_input(from, &frame[..len])
            && let Some(ip) = endpoint.accept(from, &frame[..len], now, |d| ports.send(d))
        {
            inputs.push(ip);
        }
        if let Some(socket) = socket6.as_ref()
            && let Some((len, from)) = receive_one(socket, ipv6_ready, &mut frame)?
            && !reflection.consume(from, &frame[..len], tick)
            && ports.public_input(from, &frame[..len])
            && let Some(ip) = endpoint.accept(from, &frame[..len], now, |d| ports.send(d))
        {
            inputs.push(ip);
        }
        let hub = &mut endpoint.hub;
        let grant = hub.authorized().then(|| hub.sequence());
        if grant != generation {
            if !peers.is_empty() && hub.peers().is_empty() {
                web.clear(random()?);
            } else if peers.iter().any(|old| !hub.peers().contains(old)) {
                web.retain_authorized(&peers, hub.peers());
            }
            peers.clear();
            peers.extend_from_slice(hub.peers());
            last_seen.retain(|key, _| peers.iter().any(|peer| &peer.key == key));
            generation = grant;
            if let Some(seq) = grant {
                eprintln!(
                    "reader-hub: installed generation {seq}, peers={}",
                    peers.len()
                );
            } else {
                eprintln!("reader-hub: peer grants expired, reads disabled");
            }
        }
        queries.collect(|id, result| web.complete(id, result))?;
        if peers.is_empty() {
            continue;
        }
        let mut transmit = |packet: &[u8]| {
            if let Ok(d) = hub.send_ipv4(packet) {
                ports.send(d);
            }
        };
        let now_ms = tick.duration_since(start).as_millis().try_into()?;
        for mut ip in inputs {
            if prior_grant != grant {
                continue;
            }
            if let Some(id) = activity(&mut last_seen, &peers, &ip, tick) {
                eprintln!("reader-hub: activity at={now} device={id}");
            }
            if link_check(&mut ip) {
                transmit(&ip);
            } else {
                web.poll(
                    now_ms,
                    Some(&ip),
                    |id, path| queries.submit(id, path),
                    &mut transmit,
                );
            }
        }
        web.poll(now_ms, None, |id, path| queries.submit(id, path), transmit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_and_control_are_disjoint_and_private() {
        let broker: SocketAddr = "10.0.2.15:9000".parse().unwrap();
        let relay: SocketAddr = "10.0.2.15:44000".parse().unwrap();
        let other: SocketAddr = "192.0.2.42:44000".parse().unwrap();
        let control = b"PRC1";
        let wire = &[4, 0, 0, 0];
        assert!(private_frame(broker, broker, control));
        assert!(!private_frame(broker, broker, wire));
        assert!(!private_frame(broker, relay, control));
        assert!(!private_frame(broker, relay, &[5, 0, 0, 0]));
        assert!(!private_frame(broker, relay, &[4]));
        assert!(!private_frame(broker, other, wire));
        assert!(private_frame(broker, relay, wire));
        for port in [1, 32767, 32768, 60999, 61000] {
            let source = SocketAddr::new(broker.ip(), port);
            assert_eq!(
                private_frame(broker, source, wire),
                (32768..=60999).contains(&port)
            );
        }
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let ports = Ports {
            broker,
            private: Some(&socket),
            v4: &socket,
            v6: None,
        };
        assert!(!ports.public_input(broker, control));
        assert!(!ports.public_input(relay, wire));
        assert!(!ports.public_input(other, control));
        assert!(ports.public_input(other, wire));
        let shared = Ports {
            private: None,
            ..ports
        };
        assert!(shared.public_input(broker, control));
        assert!(shared.public_input(relay, wire));
        assert!(!shared.public_input(relay, control));
    }

    #[test]
    fn activity_requires_current_peer_and_coalesces() {
        let mut times = BTreeMap::new();
        let peers = [peer_wire::Peer {
            key: [1; 32],
            ip: [100, 64, 0, 2],
        }];
        let now = Instant::now();
        let mut frame = [0; 20];
        assert!(activity(&mut times, &peers, &[], now).is_none());
        assert!(activity(&mut times, &peers, &frame, now).is_none());
        frame[12..16].copy_from_slice(&peers[0].ip);
        let actual = activity(&mut times, &peers, &frame, now).unwrap();
        assert_eq!(actual, "72CD6E8422C407FB6D098690");
        assert!(activity(&mut times, &peers, &frame, now + Duration::from_secs(59)).is_none());
        assert!(activity(&mut times, &peers, &frame, now + Duration::from_secs(60)).is_some());
        assert!(activity(&mut times, &[], &frame, now + Duration::from_secs(120)).is_none());
    }

    #[test]
    fn only_link_probe_swaps_addresses() {
        let mut ip = [0; 32];
        ip[0] = 0x45;
        ip[3] = 32;
        ip[9] = 253;
        ip[12..16].copy_from_slice(&[100, 64, 0, 2]);
        ip[16..20].copy_from_slice(&peer_wire::HUB_IP);
        let mut bad = ip;
        bad[6] = 0x20;
        assert!(!link_check(&mut bad));
        assert!(!link_check(&mut ip[..31]));
        assert!(link_check(&mut ip));
        assert_eq!(&ip[12..16], peer_wire::HUB_IP);
        assert_eq!(&ip[16..20], [100, 64, 0, 2]);
        assert!(!link_check(&mut ip));
    }

    #[test]
    fn ipv6_bind_accepts_wildcard_and_unicast_but_rejects_mapped_or_multicast() {
        assert!(valid_bind_ipv6(Ipv6Addr::UNSPECIFIED));
        assert!(valid_bind_ipv6(Ipv6Addr::LOCALHOST));
        assert!(valid_bind_ipv6("2001:db8::1234".parse().unwrap()));
        assert!(!valid_bind_ipv6("ff02::1".parse().unwrap()));
        assert!(!valid_bind_ipv6("::ffff:192.0.2.1".parse().unwrap()));
        assert!(valid_bind_ipv4(Ipv4Addr::UNSPECIFIED));
        assert!(!valid_bind_ipv4(Ipv4Addr::BROADCAST));
        assert!(!valid_bind_ipv4("224.0.0.1".parse().unwrap()));
    }

    #[test]
    fn optional_ipv6_socket_is_v6only() {
        let socket = ipv6_listener(Ipv6Addr::UNSPECIFIED, 0).unwrap();
        assert!(ipv6_v6only(&socket).unwrap());
        assert_eq!(socket.local_addr().unwrap().ip(), Ipv6Addr::UNSPECIFIED);
    }

    #[test]
    fn datagram_replies_select_the_matching_family_and_reject_mapped_ipv6() {
        let ipv4 = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let ipv6 = ipv6_listener(Ipv6Addr::UNSPECIFIED, 0).unwrap();
        assert!(std::ptr::eq(
            socket_for("127.0.0.1:1234".parse().unwrap(), &ipv4, Some(&ipv6)).unwrap(),
            &ipv4
        ));
        assert!(std::ptr::eq(
            socket_for("[2001:db8::1]:1234".parse().unwrap(), &ipv4, Some(&ipv6)).unwrap(),
            &ipv6
        ));
        assert!(
            socket_for(
                "[::ffff:192.0.2.1]:1234".parse().unwrap(),
                &ipv4,
                Some(&ipv6)
            )
            .is_err()
        );
        assert!(socket_for("[2001:db8::1]:1234".parse().unwrap(), &ipv4, None).is_err());
    }

    #[test]
    fn udp_icmp_errors_are_recoverable() {
        assert!(recoverable_udp_error(&io::Error::from(
            io::ErrorKind::ConnectionRefused
        )));
        assert!(recoverable_udp_error(&io::Error::from(
            io::ErrorKind::NetworkUnreachable
        )));
        assert!(!recoverable_udp_error(&io::Error::from(
            io::ErrorKind::InvalidData
        )));
    }
}
