//! Hermit adapter for the same pinned-snapshot WireGuard service.
//!
//! A small supervisor owns the public UDP listeners and the private broker
//! socket. It sends bounded WGH1 frames over a private TAP; the remote tuple
//! in each frame is the real UDP source on ingress and destination on egress.
use crate::{catalog::Queries, web::Web};
use anyhow::{Context, Result, ensure};
use control_proto::{
    hub_frame::{self, BROKER, PUBLIC},
    punch::Paths,
    stun::{self, TransactionId},
};
use reader_snapshot::Snapshot;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV6, UdpSocket},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wg_link::{Datagram, WIREGUARD_PORT, hub::Hub, managed::ManagedHub};

type Key = [u8; 32];
const MAX_WIRE: usize = 1446;
const FRAME_BYTES: usize = hub_frame::MAX_FRAME;

fn valid_bind_ipv4(bind: Ipv4Addr) -> bool {
    !bind.is_multicast() && !bind.is_broadcast() && !bind.is_unspecified()
}

fn valid_adapter_peer(peer: SocketAddr) -> bool {
    peer.port() == WIREGUARD_PORT
        && matches!(peer.ip(), std::net::IpAddr::V4(ip) if ip.is_private() && !ip.is_loopback())
}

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
    adapter: &'a UdpSocket,
    adapter_peer: SocketAddr,
}

impl Ports<'_> {
    fn public_input(&self, peer: SocketAddr, bytes: &[u8]) -> bool {
        peer.ip() != self.broker.ip() && !bytes.starts_with(b"PRC1")
    }

    fn send(&self, packet: Datagram) {
        if packet.bytes.is_empty() || packet.bytes.len() > MAX_WIRE {
            return;
        }
        let channel = if packet.endpoint.ip() == self.broker.ip() {
            if !private_frame(self.broker, packet.endpoint, &packet.bytes) {
                return;
            }
            BROKER
        } else {
            if packet.bytes.starts_with(b"PRC1") {
                return;
            }
            PUBLIC
        };
        let mut frame = [0; FRAME_BYTES];
        if let Some(frame) = hub_frame::encode(channel, packet.endpoint, &packet.bytes, &mut frame)
        {
            // A lost datagram must not terminate unrelated sessions.
            let _ = self.adapter.send_to(frame, self.adapter_peer);
        }
    }

    fn receive<'a>(&self, frame: &'a [u8]) -> Option<(u8, SocketAddr, &'a [u8])> {
        if frame.len() > FRAME_BYTES {
            return None;
        }
        let (channel, remote, payload) = hub_frame::decode(frame)?;
        if payload.len() > MAX_WIRE {
            return None;
        }
        let accepted = match channel {
            PUBLIC => self.public_input(remote, payload),
            BROKER => private_frame(self.broker, remote, payload),
            _ => false,
        };
        accepted.then_some((channel, remote, payload))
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

fn receive_one(socket: &UdpSocket, buffer: &mut [u8]) -> io::Result<Option<(usize, SocketAddr)>> {
    match socket.recv_from(buffer) {
        Ok(received) => Ok(Some(received)),
        Err(error) if recoverable_udp_error(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

struct Endpoint {
    hub: ManagedHub,
    broker: SocketAddr,
}

fn read_key_file(dir: &Path, name: &str) -> Result<Vec<u8>> {
    let path = dir.join(name);
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.file_type().is_file() && (1..=64).contains(&meta.len()),
        "invalid {name} file"
    );
    let bytes = fs::read(path)?;
    ensure!(bytes.len() as u64 == meta.len(), "short {name} file");
    Ok(bytes)
}

fn secret(dir: &Path, name: &str) -> Result<Key> {
    let key: Key = read_key_file(dir, name)?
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
        ensure!(meta.file_type().is_dir(), "key directory required");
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
            std::str::from_utf8(&read_key_file(keys, "broker-addr")?)?.parse()?;
        ensure!(
            broker.port() == 9000
                && matches!(broker.ip(), std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_loopback()),
            "private broker control address on port 9000 required"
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
        Ok(Self { hub, broker })
    }

    fn accept(
        &mut self,
        src: SocketAddr,
        data: &[u8],
        now: u64,
        send: impl FnMut(Datagram),
    ) -> Option<Vec<u8>> {
        if data.is_empty()
            || data.len() > MAX_WIRE
            || (data.starts_with(b"PRC1") && src != self.broker)
        {
            return None;
        }
        self.hub.receive(src, data, now, send).ok().flatten()
    }
}

struct Binding {
    server: SocketAddr,
    outstanding: Option<(TransactionId, Instant)>,
    known: Option<(SocketAddr, Instant)>,
    next: Instant,
}

struct Reflection {
    v6_bound: Option<SocketAddrV6>,
    bindings: Vec<Binding>,
}

impl Reflection {
    fn new(config: Option<&str>, v6: Option<SocketAddrV6>) -> Result<Self> {
        let mut servers = Paths::default();
        if let Some(raw) = config {
            for value in raw.split(',') {
                let addr: SocketAddr = value.trim().parse()?;
                ensure!(
                    servers.add(addr).is_ok(),
                    "expected one public STUN address per family"
                );
            }
        }
        let v6_bound = v6.filter(|addr| control_proto::punch::permitted(SocketAddr::V6(*addr)));
        let bindings = servers
            .iter()
            .map(|server| Binding {
                server,
                known: None,
                outstanding: None,
                next: Instant::now(),
            })
            .collect();
        Ok(Self { v6_bound, bindings })
    }

    fn service(&mut self, now: Instant, ports: &Ports<'_>) -> Paths {
        let mut paths = Paths::default();
        for binding in &mut self.bindings {
            if let Some((addr, _)) = binding.known.filter(|(_, until)| now < *until) {
                let _ = paths.add(addr);
            }
            if now < binding.next {
                continue;
            }
            binding.next = now + Duration::from_secs(3);
            let mut id = [0; 12];
            if getrandom::fill(&mut id).is_ok() {
                let packet = stun::encode_binding_request(&id);
                let mut frame = [0; FRAME_BYTES];
                if hub_frame::encode(PUBLIC, binding.server, &packet, &mut frame).is_some() {
                    ports.send(Datagram {
                        endpoint: binding.server,
                        bytes: packet.to_vec(),
                    });
                    binding.outstanding = Some((id, now + Duration::from_secs(2)));
                }
            }
        }
        if let Some(addr) = self.v6_bound {
            let _ = paths.add(SocketAddr::V6(addr));
        }
        paths
    }

    fn consume(&mut self, from: SocketAddr, bytes: &[u8], now: Instant) -> bool {
        if !bytes.starts_with(&[1, 1]) || bytes.get(4..8) != Some(&[0x21, 0x12, 0xa4, 0x42]) {
            return false;
        }
        for binding in &mut self.bindings {
            if from == binding.server
                && let Some((id, until)) = binding.outstanding
                && now < until
                && let Ok(mapped) = stun::decode_binding_success(bytes, &id)
                && mapped.is_ipv4() == from.is_ipv4()
                && control_proto::punch::permitted(mapped)
            {
                binding.known = Some((mapped, now + Duration::from_secs(35)));
                binding.outstanding = None;
                binding.next = now + Duration::from_secs(15);
            }
        }
        true
    }
}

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

pub fn serve(
    keys: &Path,
    db: Snapshot,
    bind: Ipv4Addr,
    adapter_peer: SocketAddr,
    public_v6: Option<SocketAddrV6>,
    stun_config: Option<&str>,
) -> Result<()> {
    ensure!(
        valid_bind_ipv4(bind),
        "invalid Hermit adapter IPv4 bind address"
    );
    ensure!(
        valid_adapter_peer(adapter_peer),
        "invalid WGH1 adapter peer"
    );
    if let Some(public_v6) = public_v6 {
        ensure!(
            public_v6.port() == WIREGUARD_PORT
                && control_proto::punch::permitted(SocketAddr::V6(public_v6)),
            "invalid public IPv6 WireGuard endpoint"
        );
    }
    let mut endpoint = Endpoint::open(keys)?;
    let socket = UdpSocket::bind((bind, WIREGUARD_PORT)).context("bind Hermit WGH1 UDP adapter")?;
    socket
        .set_nonblocking(true)
        .context("set Hermit WGH1 UDP adapter nonblocking")?;
    let ports = Ports {
        broker: endpoint.broker,
        adapter: &socket,
        adapter_peer,
    };
    let mut reflection = Reflection::new(stun_config, public_v6)?;
    let start = Instant::now();
    let mut next_timer = start;
    let mut web = Web::new(random()?);
    let queries = Queries::start(db)?;
    let mut frame = [0; FRAME_BYTES + 1];
    let mut peers = Vec::<peer_wire::Peer>::new();
    let mut last_seen = BTreeMap::new();
    let mut generation = None;
    eprintln!("reader-hub: Hermit WGH1 adapter ready; awaiting signed peer table");

    loop {
        let prior_grant = endpoint.hub.authorized().then(|| endpoint.hub.sequence());
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let tick = Instant::now();
        if tick >= next_timer {
            endpoint.hub.set_observed(reflection.service(tick, &ports));
            endpoint.hub.service(now, |packet| ports.send(packet));
            next_timer = tick + Duration::from_millis(200);
        }

        let mut received_any = false;
        let mut inputs = Vec::with_capacity(1);
        if let Some((len, from_adapter)) = receive_one(&socket, &mut frame)? {
            received_any = true;
            if from_adapter == adapter_peer
                && let Some((channel, from, data)) = ports.receive(&frame[..len])
                && (channel != PUBLIC || !reflection.consume(from, data, tick))
                && let Some(ip) = endpoint.accept(from, data, now, |packet| ports.send(packet))
            {
                inputs.push(ip);
            }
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
        if !peers.is_empty() {
            let mut transmit = |packet: &[u8]| {
                if let Ok(datagram) = hub.send_ipv4(packet) {
                    ports.send(datagram);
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

        if !received_any {
            // Hermit's usleep busy-waits below 10 ms; this duration takes the
            // scheduler-blocking path while keeping idle control latency low.
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
