//! IPv4 WGH1 adapter for the same pinned-snapshot WireGuard service.
//!
//! A small supervisor owns the public UDP listeners and the private broker
//! socket. It sends bounded WGH1 frames over a private TAP; the remote tuple
//! in each frame is the real UDP source on ingress and destination on egress.
use crate::{catalog::Queries, web::Web};
use anyhow::{Context, Result, ensure};
use control_proto::{
    Bootstrap, DerpRoute, Message, RouteConfig,
    hub_frame::{self, BROKER, PUBLIC},
    punch::Paths,
    routes::RelayConfig,
    stun::{self, TransactionId},
};
use reader_derp::{
    DerpTransport, NodePublicKey, PeerSet, node_key_pair_from_private_bytes,
    node_public_key_from_bytes,
};
use reader_snapshot::Snapshot;
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::{
    collections::BTreeMap,
    fs, io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wg_link::{Datagram, WIREGUARD_PORT, hub::Hub, managed::ManagedHub};

type Key = [u8; 32];
const MAX_WIRE: usize = 1446;
const FRAME_BYTES: usize = hub_frame::MAX_FRAME;

enum DerpCommand {
    Send(SocketAddr, Vec<u8>),
    Membership(Vec<peer_wire::Peer>),
}

struct DerpBridge {
    commands: tokio::sync::mpsc::Sender<DerpCommand>,
    received: Receiver<(NodePublicKey, Vec<u8>)>,
}

/// Nostr identity and exact relay set reported by the active broker subscriber.
pub type NostrBinding = ([u8; 32], Vec<String>);

fn derp_membership(peers: &[peer_wire::Peer]) -> Result<PeerSet> {
    PeerSet::new(
        peers
            .iter()
            .map(|peer| node_public_key_from_bytes(peer.key)),
    )
    .map_err(|_| anyhow::anyhow!("invalid DERP peer membership"))
}

fn derp_endpoint_peer(endpoint: SocketAddr) -> Option<[u8; 4]> {
    let SocketAddr::V4(endpoint) = endpoint else {
        return None;
    };
    let ip = endpoint.ip().octets();
    (ip[..3] == [100, 64, 0] && (2..=254).contains(&ip[3]) && endpoint.port() == WIREGUARD_PORT)
        .then_some(ip)
}

fn read_optional_file(keys: &Path, name: &str, maximum: usize) -> Result<Option<Vec<u8>>> {
    let path = keys.join(name);
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.file_type().is_file() && metadata.len() > 0 && metadata.len() <= maximum as u64,
        "invalid {name} file"
    );
    let bytes = fs::read(path)?;
    ensure!(bytes.len() as u64 == metadata.len(), "short {name} file");
    Ok(Some(bytes))
}

fn read_public_pin(keys: &Path, name: &str) -> Result<Key> {
    let bytes = read_optional_file(keys, name, 32)?
        .with_context(|| format!("route profile has no trusted {name}"))?;
    let pin: Key = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid {name}: expected exactly 32 bytes"))?;
    ensure!(pin != [0; 32], "invalid {name}: empty public key");
    Ok(pin)
}

fn verify_route_config(
    profile: Option<&[u8]>,
    bootstrap_bytes: Option<&[u8]>,
    root: Option<&Key>,
    hub: NodePublicKey,
    now: u64,
) -> Result<Option<RelayConfig>> {
    let Some(profile) = profile else {
        return Ok(None);
    };
    let signer = root.context("route profile has no pinned bootstrap-root.pub")?;
    let bytes = bootstrap_bytes.context("route profile has no trusted bootstrap.bin")?;
    let bootstrap = Bootstrap::verify(bytes, signer)
        .map_err(|_| anyhow::anyhow!("bootstrap signature or format rejected"))?;
    ensure!(
        node_public_key_from_bytes(bootstrap.hub) == hub,
        "trusted bootstrap does not match the current WireGuard hub identity"
    );
    let config = RelayConfig::verify_for(profile, signer, &bootstrap, now).map_err(|_| {
        anyhow::anyhow!("route profile signature, bootstrap, expiry, or format rejected")
    })?;
    Ok(Some(config))
}

fn verify_route_profile(
    profile: Option<&[u8]>,
    bootstrap_bytes: Option<&[u8]>,
    root: Option<&Key>,
    hub: NodePublicKey,
    now: u64,
    nostr: Option<&NostrBinding>,
) -> Result<Option<RelayConfig>> {
    let Some(config) = verify_route_config(profile, bootstrap_bytes, root, hub, now)? else {
        return Ok(None);
    };
    let nostr_matches = match (config.nostr.as_ref(), nostr) {
        (Some(route), Some(active)) => route.peer == active.0 && route.relays == active.1,
        (None, None) => true,
        _ => false,
    };
    Ok(nostr_matches.then_some(config))
}

fn check_derp_profile(
    routes: &[DerpRoute],
    endpoint: Option<&str>,
    identity: Option<NodePublicKey>,
) -> Result<()> {
    match (endpoint, identity) {
        (None, None) => return Ok(()),
        (Some(endpoint), Some(identity)) => ensure!(
            routes.iter().any(|route| {
                route.url == endpoint && node_public_key_from_bytes(route.peer) == identity
            }),
            "configured DERP endpoint and derp.key identity are absent from the signed route profile"
        ),
        (Some(_), None) => anyhow::bail!("DERP endpoint has no private identity"),
        (None, Some(_)) => anyhow::bail!("DERP identity has no configured endpoint"),
    }
    Ok(())
}

fn parse_public_v6(bytes: Option<&[u8]>) -> Result<Option<SocketAddrV6>> {
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    ensure!(bytes.is_ascii(), "invalid public-v6.txt");
    let value = std::str::from_utf8(bytes)?.trim();
    ensure!(!value.is_empty(), "invalid public-v6.txt");
    let endpoint: SocketAddr = value.parse().context("invalid public IPv6 endpoint")?;
    let SocketAddr::V6(endpoint) = endpoint else {
        anyhow::bail!("public-v6.txt must contain an IPv6 socket address")
    };
    ensure!(
        endpoint.port() == WIREGUARD_PORT
            && control_proto::punch::permitted(SocketAddr::V6(endpoint)),
        "invalid public IPv6 WireGuard endpoint"
    );
    Ok(Some(endpoint))
}

/// Read the optional public IPv6 WireGuard endpoint from the hub key directory.
/// Absence preserves the existing IPv4-only configuration.
pub fn configured_public_v6(keys: &Path) -> Result<Option<SocketAddrV6>> {
    let bytes = read_optional_file(keys, "public-v6.txt", 128)?;
    parse_public_v6(bytes.as_deref())
}

fn ipv6_listener(port: u16) -> Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))
        .context("create public IPv6 UDP listener")?;
    socket
        .set_only_v6(true)
        .context("restrict public IPv6 UDP listener to IPv6")?;
    socket
        .set_nonblocking(true)
        .context("set public IPv6 UDP listener nonblocking")?;
    let address = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, port, 0, 0));
    socket
        .bind(&address.into())
        .context("bind public IPv6 UDP listener")?;
    let socket: UdpSocket = socket.into();
    ensure!(
        SockRef::from(&socket)
            .only_v6()
            .context("verify public IPv6 UDP listener family")?,
        "public IPv6 UDP listener accepted IPv4-mapped packets"
    );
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

fn derp_target(endpoint: SocketAddr, peers: &[peer_wire::Peer]) -> Option<NodePublicKey> {
    let ip = derp_endpoint_peer(endpoint)?;
    peers
        .iter()
        .find(|peer| peer.ip == ip)
        .map(|peer| node_public_key_from_bytes(peer.key))
}

fn derp_private_identity(
    private: Key,
    wireguard: Key,
    root: Key,
    signing: Key,
) -> Result<NodePublicKey> {
    ensure!(
        private != wireguard && private != root && private != signing,
        "DERP private key must be distinct from hub role keys"
    );
    let public = node_key_pair_from_private_bytes(private).public;
    let wireguard_public = node_key_pair_from_private_bytes(wireguard).public;
    ensure!(
        public != wireguard_public,
        "DERP NodePublic identity must be distinct from WireGuard hub identity"
    );
    Ok(public)
}

fn start_derp(keys: &Path, route_profile: Option<&RelayConfig>) -> Result<Option<DerpBridge>> {
    let routes = route_profile.map_or(&[][..], |profile| profile.derp.as_slice());
    let config = read_optional_file(keys, "derp.url", 512)?;
    let endpoint = config
        .as_deref()
        .map(|bytes| {
            ensure!(bytes.is_ascii(), "invalid DERP URL file");
            let endpoint = std::str::from_utf8(bytes)?.trim();
            ensure!(!endpoint.is_empty(), "invalid DERP URL file");
            Ok::<_, anyhow::Error>(endpoint.to_owned())
        })
        .transpose()?;
    let Some(endpoint) = endpoint else {
        check_derp_profile(routes, None, None)?;
        return Ok(None);
    };

    let private = secret(keys, "derp.key")?;
    let wireguard = secret(keys, "wireguard.key")?;
    let root = secret(keys, "psk-root.key")?;
    let signing = secret(keys, "hub-update.key")?;
    let public = derp_private_identity(private, wireguard, root, signing)?;
    check_derp_profile(routes, Some(&endpoint), Some(public))?;
    let (commands, mut command_rx) = tokio::sync::mpsc::channel::<DerpCommand>(64);
    let (received_tx, received) = mpsc::sync_channel::<(NodePublicKey, Vec<u8>)>(64);
    std::thread::Builder::new()
        .name("reader-derp".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("reader-hub: optional DERP runtime unavailable: {error}");
                    return;
                }
            };
            runtime.block_on(async move {
                let mut members = Vec::<peer_wire::Peer>::new();
                loop {
                    let transport = loop {
                        match DerpTransport::connect(
                            node_key_pair_from_private_bytes(private),
                            &endpoint,
                            Duration::from_secs(5),
                        )
                        .await
                        {
                            Ok(transport) if transport.identity() == public => break transport,
                            Ok(_) => {
                                eprintln!("reader-hub: DERP key identity mismatch");
                                return;
                            }
                            Err(_) => {
                                tokio::select! {
                                    command = command_rx.recv() => match command {
                                        Some(DerpCommand::Membership(next)) => members = next,
                                        Some(DerpCommand::Send(_, _)) => {},
                                        None => return,
                                    },
                                    _ = tokio::time::sleep(Duration::from_secs(5)) => {},
                                }
                            }
                        }
                    };
                    eprintln!("reader-hub: optional DERP adapter connected");
                    loop {
                        let membership = if members.is_empty() {
                            None
                        } else {
                            derp_membership(&members).ok()
                        };
                        tokio::select! {
                            command = command_rx.recv() => match command {
                                Some(DerpCommand::Membership(next)) => members = next,
                                Some(DerpCommand::Send(endpoint, bytes)) => {
                                    if let Some(peer) = derp_endpoint_peer(endpoint)
                                        .and_then(|ip| members.iter().find(|candidate| candidate.ip == ip))
                                    {
                                        if let Some(membership) = membership.as_ref() {
                                            let _ = transport.send(
                                                node_public_key_from_bytes(peer.key),
                                                membership,
                                                &bytes,
                                            ).await;
                                        }
                                    }
                                },
                                None => return,
                            },
                            packet = async {
                                match membership.as_ref() {
                                    Some(membership) => transport.recv_member(membership).await,
                                    None => std::future::pending().await,
                                }
                            } => match packet {
                                Ok(packet) => {
                                    if received_tx.try_send((packet.source, packet.encrypted_bytes)).is_err() {
                                        eprintln!("reader-hub: DERP receive queue full; packet dropped");
                                    }
                                }
                                Err(reader_derp::Error::UnauthorizedSource)
                                | Err(reader_derp::Error::InvalidPacketLength)
                                | Err(reader_derp::Error::Timeout) => {}
                                Err(_) => break,
                            }
                        }
                    }
                    eprintln!("reader-hub: DERP adapter disconnected; reconnecting");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            });
        })?;
    Ok(Some(DerpBridge { commands, received }))
}
#[cfg(not(target_os = "hermit"))]
const ASTERINAS_ADAPTER_PORT: u16 = 51821;
#[cfg(not(target_os = "hermit"))]
const ASTERINAS_BIND: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
#[cfg(not(target_os = "hermit"))]
const ASTERINAS_ADAPTER_PEER: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
    Ipv4Addr::new(10, 0, 2, 2),
    ASTERINAS_ADAPTER_PORT,
));

fn valid_bind_ipv4(bind: Ipv4Addr) -> bool {
    !bind.is_multicast() && !bind.is_broadcast() && !bind.is_unspecified()
}

fn valid_adapter_peer(peer: SocketAddr, expected_port: u16) -> bool {
    peer.port() == expected_port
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
    adapter_v6: Option<&'a UdpSocket>,
    adapter_peer: SocketAddr,
    direct: bool,
    derp: Option<&'a tokio::sync::mpsc::Sender<DerpCommand>>,
}

impl Ports<'_> {
    fn public_input(&self, peer: SocketAddr, bytes: &[u8]) -> bool {
        peer.ip() != self.broker.ip() && !bytes.starts_with(b"PRC1")
    }

    fn send(&self, packet: Datagram) {
        if packet.bytes.is_empty() || packet.bytes.len() > MAX_WIRE {
            return;
        }
        if derp_endpoint_peer(packet.endpoint).is_some()
            && let Some(derp) = self.derp
        {
            let _ = derp.try_send(DerpCommand::Send(packet.endpoint, packet.bytes));
            return;
        }
        if self.direct {
            if let Ok(socket) = socket_for(packet.endpoint, self.adapter, self.adapter_v6) {
                let _ = socket.send_to(&packet.bytes, packet.endpoint);
            }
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

    fn receive<'a>(
        &self,
        frame: &'a [u8],
        source: SocketAddr,
    ) -> Option<(u8, SocketAddr, &'a [u8])> {
        if frame.len() > FRAME_BYTES {
            return None;
        }
        if self.direct {
            if frame.len() > MAX_WIRE {
                return None;
            }
            let channel = if source.ip() == self.broker.ip() {
                BROKER
            } else {
                PUBLIC
            };
            return Some((channel, source, frame));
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
    fn open(keys: &Path, broker_override: Option<SocketAddr>) -> Result<Self> {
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
        let broker: SocketAddr = match broker_override {
            Some(address) => address,
            None => std::str::from_utf8(&read_key_file(keys, "broker-addr")?)?.parse()?,
        };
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

#[cfg(target_os = "hermit")]
pub fn serve(
    keys: &Path,
    db: Snapshot,
    bind: Ipv4Addr,
    adapter_peer: SocketAddr,
    public_v6: Option<SocketAddrV6>,
    stun_config: Option<&str>,
) -> Result<()> {
    serve_on_adapter(
        keys,
        Arc::new(db),
        bind,
        adapter_peer,
        public_v6,
        stun_config,
        WIREGUARD_PORT,
        false,
        None,
        None,
    )
}

/// Single-image mode: receive public WireGuard and private broker control
/// packets directly from the one guest network interface. No WGH1 host adapter
/// sits on the public path.
#[cfg(target_os = "hermit")]
pub fn serve_direct(
    keys: &Path,
    db: Snapshot,
    bind: Ipv4Addr,
    broker: SocketAddr,
    public_v6: Option<SocketAddrV6>,
    stun_config: Option<&str>,
    nostr_binding: tokio::sync::watch::Receiver<Option<NostrBinding>>,
    route_ready: tokio::sync::watch::Sender<bool>,
) -> Result<()> {
    serve_direct_shared(
        keys,
        Arc::new(db),
        bind,
        broker,
        public_v6,
        stun_config,
        nostr_binding,
        route_ready,
    )
}

/// Single-image mode with a shared immutable snapshot for the browser HTTPS
/// origin proxy and the existing WireGuard data path.
#[cfg(target_os = "hermit")]
pub fn serve_direct_shared(
    keys: &Path,
    db: Arc<Snapshot>,
    bind: Ipv4Addr,
    broker: SocketAddr,
    public_v6: Option<SocketAddrV6>,
    stun_config: Option<&str>,
    nostr_binding: tokio::sync::watch::Receiver<Option<NostrBinding>>,
    route_ready: tokio::sync::watch::Sender<bool>,
) -> Result<()> {
    ensure!(
        broker.ip() == std::net::IpAddr::V4(bind) && broker.port() == 9000,
        "direct Hermit broker endpoint must be the local guest IPv4 on port 9000"
    );
    serve_on_adapter(
        keys,
        db,
        bind,
        broker,
        public_v6,
        stun_config,
        WIREGUARD_PORT,
        true,
        Some(nostr_binding),
        Some(route_ready),
    )
}

#[cfg(not(target_os = "hermit"))]
pub fn serve_adapter(
    keys: &Path,
    db: Snapshot,
    bind: Ipv4Addr,
    adapter_peer: SocketAddr,
    public_v6: Option<SocketAddrV6>,
    stun_config: Option<&str>,
) -> Result<()> {
    ensure!(
        bind == ASTERINAS_BIND,
        "Asterinas WGH1 bind must be 10.0.2.15"
    );
    ensure!(
        adapter_peer == ASTERINAS_ADAPTER_PEER,
        "Asterinas WGH1 peer must be 10.0.2.2:51821"
    );
    serve_on_adapter(
        keys,
        Arc::new(db),
        bind,
        adapter_peer,
        public_v6,
        stun_config,
        ASTERINAS_ADAPTER_PORT,
        false,
        None,
        None,
    )
}

fn serve_on_adapter(
    keys: &Path,
    db: Arc<Snapshot>,
    bind: Ipv4Addr,
    adapter_peer: SocketAddr,
    public_v6: Option<SocketAddrV6>,
    stun_config: Option<&str>,
    adapter_port: u16,
    direct: bool,
    nostr_binding: Option<tokio::sync::watch::Receiver<Option<NostrBinding>>>,
    route_ready: Option<tokio::sync::watch::Sender<bool>>,
) -> Result<()> {
    #[cfg(target_os = "hermit")]
    ensure!(
        valid_bind_ipv4(bind),
        "invalid Hermit adapter IPv4 bind address"
    );
    #[cfg(not(target_os = "hermit"))]
    ensure!(
        valid_bind_ipv4(bind),
        "invalid WGH1 adapter IPv4 bind address"
    );
    if !direct {
        ensure!(
            valid_adapter_peer(adapter_peer, adapter_port),
            "invalid WGH1 adapter peer"
        );
    }
    if let Some(public_v6) = public_v6 {
        ensure!(
            public_v6.port() == WIREGUARD_PORT
                && control_proto::punch::permitted(SocketAddr::V6(public_v6)),
            "invalid public IPv6 WireGuard endpoint"
        );
    }
    let mut endpoint = Endpoint::open(keys, direct.then_some(adapter_peer))?;
    let route_profile = read_optional_file(keys, "routes.bin", 64 * 1024)?;
    let bootstrap = if route_profile.is_some() {
        read_optional_file(keys, "bootstrap.bin", 64 * 1024)?
    } else {
        None
    };
    let route_root = if route_profile.is_some() {
        Some(read_public_pin(keys, "bootstrap-root.pub")?)
    } else {
        None
    };
    let hub_identity = node_key_pair_from_private_bytes(secret(keys, "wireguard.key")?).public;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let signed_routes = verify_route_config(
        route_profile.as_deref(),
        bootstrap.as_deref(),
        route_root.as_ref(),
        hub_identity,
        now,
    )?;
    let derp = start_derp(keys, signed_routes.as_ref())?;
    #[cfg(target_os = "hermit")]
    let socket = UdpSocket::bind((bind, WIREGUARD_PORT)).context("bind Hermit WGH1 UDP adapter")?;
    #[cfg(not(target_os = "hermit"))]
    let socket = UdpSocket::bind((bind, WIREGUARD_PORT)).context("bind WGH1 UDP adapter")?;
    socket
        .set_nonblocking(true)
        .context("set Hermit WGH1 UDP adapter nonblocking")?;
    #[cfg(target_os = "hermit")]
    let socket_v6 = if public_v6.is_some() {
        Some(ipv6_listener(WIREGUARD_PORT)?)
    } else {
        None
    };
    #[cfg(not(target_os = "hermit"))]
    let socket_v6: Option<UdpSocket> = None;
    let mut ports = Ports {
        broker: endpoint.broker,
        adapter: &socket,
        adapter_v6: socket_v6.as_ref(),
        adapter_peer,
        direct,
        derp: derp.as_ref().map(|bridge| &bridge.commands),
    };
    let mut reflection = Reflection::new(stun_config, public_v6)?;
    let start = Instant::now();
    let mut next_timer = start;
    let mut web = Web::new(random()?);
    let active_nostr = nostr_binding
        .as_ref()
        .map(|binding| binding.borrow().clone())
        .flatten();
    let verified_profile = verify_route_profile(
        route_profile.as_deref(),
        bootstrap.as_deref(),
        route_root.as_ref(),
        hub_identity,
        now,
        active_nostr.as_ref(),
    )?;
    let route_visible = verified_profile.is_some();
    if let Some(ready) = &route_ready {
        ready.send_replace(
            verified_profile
                .as_ref()
                .is_some_and(|profile| profile.nostr.is_some()),
        );
    }
    web.set_route_profile(route_visible.then(|| route_profile.clone()).flatten())?;
    let mut route_profile_served = route_visible;
    #[cfg(target_os = "hermit")]
    let queries = Queries::start_shared(db)?;
    #[cfg(not(target_os = "hermit"))]
    let queries = Queries::start_tcp_shared(
        db,
        "10.0.2.2:51821"
            .parse()
            .expect("fixed private Asterinas print endpoint"),
    )?;
    let mut frame = [0; FRAME_BYTES + 1];
    let mut peers = Vec::<peer_wire::Peer>::new();
    let mut last_seen = BTreeMap::new();
    let mut generation = None;
    #[cfg(target_os = "hermit")]
    eprintln!("reader-hub: Hermit WGH1 adapter ready; awaiting signed peer table");
    #[cfg(not(target_os = "hermit"))]
    eprintln!("reader-hub: Asterinas WGH1 adapter ready; awaiting signed peer table");

    loop {
        let prior_grant = endpoint.hub.authorized().then(|| endpoint.hub.sequence());
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let tick = Instant::now();
        let active_nostr = nostr_binding
            .as_ref()
            .map(|binding| binding.borrow().clone())
            .flatten();
        let verified_profile = verify_route_profile(
            route_profile.as_deref(),
            bootstrap.as_deref(),
            route_root.as_ref(),
            hub_identity,
            now,
            active_nostr.as_ref(),
        )
        .ok()
        .flatten();
        let route_visible = verified_profile.is_some();
        if let Some(ready) = &route_ready {
            ready.send_replace(
                verified_profile
                    .as_ref()
                    .is_some_and(|profile| profile.nostr.is_some()),
            );
        }
        if route_visible != route_profile_served {
            web.set_route_profile(if route_visible {
                route_profile.clone()
            } else {
                None
            })?;
            route_profile_served = route_visible;
        }
        ports.derp = if route_visible {
            derp.as_ref().map(|bridge| &bridge.commands)
        } else {
            None
        };
        if tick >= next_timer {
            endpoint.hub.set_observed(reflection.service(tick, &ports));
            endpoint.hub.service(now, |packet| ports.send(packet));
            next_timer = tick + Duration::from_millis(200);
        }

        let mut received_any = false;
        let mut inputs = Vec::with_capacity(2);
        for listener in std::iter::once(&socket).chain(socket_v6.iter()) {
            if let Some((len, from_adapter)) = receive_one(listener, &mut frame)? {
                received_any = true;
                if (direct || from_adapter == adapter_peer)
                    && let Some((channel, from, data)) = ports.receive(&frame[..len], from_adapter)
                    && (channel != PUBLIC || !reflection.consume(from, data, tick))
                    && let Some(ip) = endpoint.accept(from, data, now, |packet| ports.send(packet))
                {
                    inputs.push(ip);
                }
            }
        }

        if route_visible && let Some(bridge) = &derp {
            while let Ok((source, packet)) = bridge.received.try_recv() {
                received_any = true;
                if let Some(peer) = peers
                    .iter()
                    .find(|peer| node_public_key_from_bytes(peer.key) == source)
                {
                    let from = SocketAddr::V4(std::net::SocketAddrV4::new(
                        Ipv4Addr::from(peer.ip),
                        WIREGUARD_PORT,
                    ));
                    if let Some(ip) = endpoint.accept(from, &packet, now, |reply| ports.send(reply))
                    {
                        inputs.push(ip);
                    }
                }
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
            if let Some(bridge) = &derp {
                let _ = bridge
                    .commands
                    .try_send(DerpCommand::Membership(peers.clone()));
            }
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

#[cfg(test)]
mod route_profile_tests {
    use super::*;
    use control_proto::{NostrRoute, Site};

    fn fixture() -> (Key, Key, Vec<u8>, NodePublicKey) {
        let root_seed = [0x31; 32];
        let root_pin = control_proto::public(&root_seed);
        let hub = [0x32; 32];
        let hub_identity = node_public_key_from_bytes(hub);
        let bootstrap = Bootstrap {
            epoch: 7,
            expires: 10_000,
            hub,
            primary: Site {
                onion_id: [0x33; 32],
                lease_key: [0x34; 32],
            },
            standby: None,
        }
        .sign(&root_seed)
        .unwrap();
        (root_seed, root_pin, bootstrap, hub_identity)
    }

    #[test]
    fn purpose_39_requires_exact_live_nostr_binding_and_derp_identity() {
        let (root_seed, root_pin, bootstrap, hub) = fixture();
        let derp = DerpRoute {
            url: "https://derp.example/derp".to_owned(),
            peer: [0x35; 32],
        };
        let profile = RelayConfig {
            hub: [0x32; 32],
            bootstrap_epoch: 7,
            expires: 9_000,
            nostr: Some(NostrRoute {
                peer: [0x36; 32],
                relays: vec!["wss://relay.example".to_owned()],
            }),
            derp: vec![derp.clone()],
        }
        .sign(&root_seed)
        .unwrap();

        assert!(
            verify_route_profile(
                Some(&profile),
                Some(&bootstrap),
                Some(&root_pin),
                hub,
                100,
                None
            )
            .unwrap()
            .is_none()
        );
        let active = ([0x36; 32], vec!["wss://relay.example".to_owned()]);
        let verified = verify_route_profile(
            Some(&profile),
            Some(&bootstrap),
            Some(&root_pin),
            hub,
            100,
            Some(&active),
        )
        .unwrap()
        .unwrap();
        check_derp_profile(
            &verified.derp,
            Some(&derp.url),
            Some(node_public_key_from_bytes(derp.peer)),
        )
        .unwrap();
        assert!(
            check_derp_profile(
                &verified.derp,
                Some("https://other.example/derp"),
                Some(node_public_key_from_bytes(derp.peer)),
            )
            .is_err()
        );
        assert!(
            check_derp_profile(
                &verified.derp,
                Some(&derp.url),
                Some(node_public_key_from_bytes([0x37; 32])),
            )
            .is_err()
        );

        let wrong_peer = ([0x38; 32], vec!["wss://relay.example".to_owned()]);
        assert!(
            verify_route_profile(
                Some(&profile),
                Some(&bootstrap),
                Some(&root_pin),
                hub,
                100,
                Some(&wrong_peer),
            )
            .unwrap()
            .is_none()
        );
        let wrong_relays = ([0x36; 32], vec!["wss://other.example".to_owned()]);
        assert!(
            verify_route_profile(
                Some(&profile),
                Some(&bootstrap),
                Some(&root_pin),
                hub,
                100,
                Some(&wrong_relays),
            )
            .unwrap()
            .is_none()
        );
        assert!(
            verify_route_config(
                Some(&profile),
                Some(&bootstrap),
                Some(&[0x39; 32]),
                hub,
                100,
            )
            .is_err()
        );
        assert!(verify_route_config(Some(&profile), None, Some(&root_pin), hub, 100).is_err());
        assert!(verify_route_config(Some(&profile), Some(&bootstrap), None, hub, 100).is_err());

        let other_bootstrap = Bootstrap {
            epoch: 7,
            expires: 10_000,
            hub: [0x3a; 32],
            primary: Site {
                onion_id: [0x33; 32],
                lease_key: [0x34; 32],
            },
            standby: None,
        }
        .sign(&root_seed)
        .unwrap();
        assert!(
            verify_route_config(
                Some(&profile),
                Some(&other_bootstrap),
                Some(&root_pin),
                hub,
                100,
            )
            .is_err()
        );
    }

    #[test]
    fn legacy_purpose_38_route_profile_remains_verifiable() {
        let (root_seed, root_pin, bootstrap, hub) = fixture();
        let legacy = RouteConfig {
            hub: [0x32; 32],
            bootstrap_epoch: 7,
            expires: 9_000,
            nostr: None,
            derp: Some(DerpRoute {
                url: "https://derp.example/derp".to_owned(),
                peer: [0x35; 32],
            }),
        }
        .sign(&root_seed)
        .unwrap();
        assert!(
            verify_route_profile(
                Some(&legacy),
                Some(&bootstrap),
                Some(&root_pin),
                hub,
                100,
                None,
            )
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn public_v6_endpoint_requires_global_ipv6_and_wireguard_port() {
        let endpoint = parse_public_v6(Some(b"[2606:4700:4700::1111]:51820\n"))
            .unwrap()
            .unwrap();
        assert_eq!(endpoint.port(), WIREGUARD_PORT);
        assert!(parse_public_v6(None).unwrap().is_none());
        assert!(parse_public_v6(Some(b"203.0.113.7:51820")).is_err());
        assert!(parse_public_v6(Some(b"[2606:4700:4700::1111]:51821")).is_err());
    }
}
