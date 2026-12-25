//! App-local encrypted IP packets. The OS never gets a VPN interface or a route.
use crate::diagnostics::{self, Counters};
use crate::onion::{self, PacketStream};
use crate::paths::Sockets;
use anyhow::{anyhow, ensure, Result};
use control_proto::{
    peer_wire::{Peer, HUB_IP},
    EndpointLease, Key,
};
use safelog::DisplayRedacted;
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::atomic::Ordering::Relaxed,
    time::{Duration, SystemTime},
};
use tokio::{
    net::UdpSocket,
    task::JoinSet,
    time::{self, Instant},
};
use tor_hscrypto::pk::HsId;
use wg_link::{Action, Client};

#[cfg(feature = "derp")]
use control_proto::{relay::valid_wireguard_datagram, routes::DerpRoute};
#[cfg(feature = "derp")]
use reader_derp::{
    node_key_pair_from_private_bytes, node_public_key_from_bytes, DerpTransport, NodePublicKey,
    PeerSet,
};

// The WireGuard initiator should rekey after 120 seconds of key age. Only
// check this at the start of a real request, never on an idle-reader timer.
const REKEY_AFTER: Duration = Duration::from_secs(120);
const HANDSHAKE_RETRY: Duration = Duration::from_secs(2);

enum PacketPath {
    Udp(UdpSocket),
    Onion(PacketStream),
    #[cfg(feature = "derp")]
    Derp(Box<DerpPath>),
}

#[cfg(feature = "derp")]
struct DerpPath {
    transport: DerpTransport,
    peer: NodePublicKey,
    membership: PeerSet,
}

#[cfg(feature = "derp")]
impl DerpPath {
    async fn send(&self, packet: &[u8]) -> Result<()> {
        ensure!(
            valid_wireguard_datagram(packet),
            "invalid DERP WireGuard datagram"
        );
        self.transport
            .send(self.peer, &self.membership, packet)
            .await?;
        Ok(())
    }

    async fn receive(&self) -> Result<Vec<u8>> {
        loop {
            match self.transport.recv_from(self.peer, &self.membership).await {
                Ok(packet) if valid_wireguard_datagram(&packet) => return Ok(packet),
                Ok(_)
                | Err(reader_derp::Error::WrongSource)
                | Err(reader_derp::Error::UnauthorizedSource)
                | Err(reader_derp::Error::InvalidPacketLength) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// A session owns one packet path and its WireGuard state.
pub struct DirectSession {
    path: PacketPath,
    counters: &'static Counters,
    link: Client,
    peer: [Peer; 1],
    buf: Vec<u8>,
    endpoint: SocketAddr,
    expires: u64,
    rekey_at: Instant,
    last_link_check: SystemTime,
    next_service: Instant,
}

impl DirectSession {
    pub(crate) async fn dial(session: reader_kem::Session, secret: Key) -> Result<Self> {
        let expires = session.valid_until();
        let lease = session.lease;
        let psk = *session.psk;
        drop(session);
        Self::dial_endpoint(None, lease.endpoint, secret, lease, psk, expires).await
    }

    pub(crate) async fn dial_candidates(
        session: &reader_kem::Session,
        secret: Key,
        candidates: Vec<SocketAddr>,
        mut sockets: Sockets,
    ) -> Result<Self> {
        let expires = session.valid_until();
        let lease = session.lease;
        let psk = *session.psk;
        ensure!(
            !candidates.is_empty(),
            "no authenticated WireGuard endpoints"
        );
        let mut pending: JoinSet<Result<Self>> = JoinSet::new();
        let mut failure = anyhow!("no authenticated WireGuard endpoint responded");
        for endpoint in candidates {
            if !pending.is_empty() {
                match time::timeout(Duration::from_millis(400), pending.join_next()).await {
                    Ok(Some(Ok(Ok(session)))) => return Ok(session),
                    Ok(Some(Ok(Err(error)))) => failure = error,
                    Ok(Some(Err(_))) => failure = anyhow!("WireGuard endpoint attempt failed"),
                    Ok(None) | Err(_) => {}
                }
            }
            let socket = sockets.take(endpoint);
            pending.spawn(Self::dial_endpoint(
                socket, endpoint, secret, lease, psk, expires,
            ));
        }
        while let Some(result) = pending.join_next().await {
            match result {
                Ok(Ok(session)) => return Ok(session),
                Ok(Err(error)) => failure = error,
                Err(_) => failure = anyhow!("WireGuard endpoint attempt failed"),
            }
        }
        Err(failure)
    }

    async fn dial_endpoint(
        socket: Option<UdpSocket>,
        endpoint: SocketAddr,
        secret: Key,
        lease: EndpointLease,
        psk: Key,
        expires: u64,
    ) -> Result<Self> {
        let mut session = Self::udp(socket, endpoint, secret, lease, psk, expires).await?;
        session.handshake(HANDSHAKE_RETRY).await?;
        Ok(session)
    }

    async fn udp(
        socket: Option<UdpSocket>,
        endpoint: SocketAddr,
        secret: Key,
        lease: EndpointLease,
        psk: Key,
        expires: u64,
    ) -> Result<Self> {
        let EndpointLease {
            node,
            hub,
            assigned,
            ..
        } = lease;
        let link = Client::from_signed_mapping(endpoint, secret, hub, assigned.into(), psk)?;
        ensure!(
            link.node_key() == &node,
            "lease does not belong to this device"
        );
        let counters = diagnostics::udp(endpoint);
        counters.candidates.fetch_add(1, Relaxed);
        let socket = match socket {
            Some(reserved) => {
                counters.reserved.fetch_add(1, Relaxed);
                reserved
            }
            None => crate::paths::bind_for_lease(endpoint, &lease.nonce)
                .await
                .inspect_err(|e| counters.io_error(e))?,
        };
        socket
            .connect(endpoint)
            .await
            .inspect_err(|e| counters.io_error(e))?;
        Ok(Self {
            path: PacketPath::Udp(socket),
            counters,
            link,
            peer: [Peer {
                key: node,
                ip: assigned,
            }],
            buf: vec![0; 65535],
            endpoint,
            expires,
            rekey_at: Instant::now(),
            last_link_check: SystemTime::now(),
            next_service: Instant::now(),
        })
    }

    pub(crate) async fn dial_onion(
        session: reader_kem::Session,
        secret: Key,
        dir: &std::path::Path,
        onion_id: Key,
        discovery: Key,
        sign: Key,
    ) -> Result<Self> {
        let expires = session.valid_until();
        let lease = session.lease;
        let psk = *session.psk;
        drop(session);
        let endpoint = lease.endpoint;
        let link =
            Client::from_signed_mapping(endpoint, secret, lease.hub, lease.assigned.into(), psk)?;
        ensure!(
            link.node_key() == &lease.node,
            "lease does not belong to this device"
        );
        let machine = lease.machine;
        let node = lease.node;
        let hub = lease.hub;
        let name = HsId::from(onion_id).display_unredacted().to_string();
        let path = onion::connect_relay(dir, &name, discovery, sign, machine, node, hub).await?;
        let mut session = Self {
            path: PacketPath::Onion(path),
            counters: diagnostics::relay(),
            link,
            peer: [Peer {
                key: node,
                ip: lease.assigned,
            }],
            buf: vec![0; 65535],
            endpoint,
            expires,
            rekey_at: Instant::now(),
            last_link_check: SystemTime::now(),
            next_service: Instant::now(),
        };
        session.handshake(HANDSHAKE_RETRY).await?;
        Ok(session)
    }

    #[cfg(feature = "derp")]
    pub(crate) async fn dial_derp(
        lease: &reader_kem::Session,
        secret: Key,
        route: &DerpRoute,
        budget: Duration,
    ) -> Result<Self> {
        let mapping = lease.lease;
        let link = Client::from_signed_mapping(
            mapping.endpoint,
            secret,
            mapping.hub,
            mapping.assigned.into(),
            *lease.psk,
        )?;
        ensure!(
            link.node_key() == &mapping.node,
            "lease does not belong to this device"
        );
        let identity = node_key_pair_from_private_bytes(secret);
        let peer = node_public_key_from_bytes(route.peer);
        let transport = DerpTransport::connect(identity, &route.url, budget).await?;
        let mut session = Self {
            path: PacketPath::Derp(Box::new(DerpPath {
                transport,
                peer,
                membership: PeerSet::single(peer),
            })),
            counters: diagnostics::derp(),
            link,
            peer: [Peer {
                key: mapping.node,
                ip: mapping.assigned,
            }],
            buf: vec![0; 65535],
            endpoint: mapping.endpoint,
            expires: lease.valid_until(),
            rekey_at: Instant::now(),
            last_link_check: SystemTime::now(),
            next_service: Instant::now(),
        };
        session.handshake(HANDSHAKE_RETRY).await?;
        Ok(session)
    }

    // Service BoringTun only when a request owns this socket. A separate
    // timer task would wake the phone when nobody is reading.
    async fn service(&mut self) -> Result<()> {
        let now = Instant::now();
        if now >= self.next_service {
            self.next_service = now + Duration::from_millis(250);
            if let Some(out) = self.link.service_timers()? {
                self.send_datagram(out.bytes).await?;
            }
        }
        Ok(())
    }

    // There is no in-flight TCP request here. An Android socket can contain
    // minutes of stale hub initiations from while the reader was asleep.
    // Limit work on untrusted input, and never do this during a transfer.
    async fn drain_before_rekey(&mut self) {
        if let PacketPath::Udp(sock) = &self.path {
            if !matches!(
                time::timeout(Duration::from_millis(2), sock.readable()).await,
                Ok(Ok(()))
            ) {
                return;
            }
            for _ in 0..64 {
                if sock.try_recv(&mut self.buf).is_err() {
                    break;
                }
                self.counters.stale.fetch_add(1, Relaxed);
            }
        }
    }

    // Hermit's existing experimental IP echo protocol. Bind the answer to
    // this transaction, including both inner addresses and the 96-bit nonce.
    async fn verify_link(&mut self) -> Result<()> {
        let mut packet = link_probe(self.assigned_ip(), super::random()?);
        let budget = if matches!(self.path, PacketPath::Udp(_)) {
            Duration::from_millis(650)
        } else {
            Duration::from_secs(8)
        };
        for _ in 0..2 {
            self.send_ipv4(&packet).await?;
            packet[12..20].rotate_left(4);
            let deadline = Instant::now() + budget;
            while Instant::now() < deadline {
                match time::timeout_at(deadline, self.process()).await {
                    Ok(Ok(Some(answer))) if answer == packet => {
                        self.counters.verified.fetch_add(1, Relaxed);
                        self.rekey_at = Instant::now() + REKEY_AFTER;
                        self.last_link_check = SystemTime::now();
                        return Ok(());
                    }
                    Ok(Err(e)) => return Err(e),
                    Err(_) => break,
                    _ => {}
                }
            }
            packet[12..20].rotate_left(4);
        }
        self.counters.unverified.fetch_add(1, Relaxed);
        Err(anyhow!("WireGuard link check timed out"))
    }

    // The first initiation can race the private peer-table update. Retry
    // packet loss within the caller's dial or request deadline.
    async fn handshake(&mut self, retry_after: Duration) -> Result<()> {
        loop {
            // Advance BoringTun's timers and cookie budget before an idle
            // rekey. The forced initiation supersedes any scheduled one.
            let _ = self.link.service_timers()?;
            self.next_service = Instant::now() + Duration::from_millis(250);
            let initial = self.link.begin_handshake()?.bytes;
            self.send_datagram(initial).await?;
            self.counters.initiations.fetch_add(1, Relaxed);
            let retry = Instant::now() + retry_after;
            while let Ok(next) = time::timeout_at(retry, self.process()).await {
                next?;
                if self.link.handshake_complete() {
                    self.counters.handshakes.fetch_add(1, Relaxed);
                    return self.verify_link().await;
                }
            }
            self.counters.windows.fetch_add(1, Relaxed);
        }
    }

    /// A speculative read can use UDP only when its keys will still be
    /// fresh at the end of its short deadline.
    pub fn warm_udp(&self) -> bool {
        let reserve = Duration::from_secs(3);
        matches!(self.path, PacketPath::Udp(_))
            && self.link.handshake_complete()
            && Instant::now() + reserve < self.rekey_at
            && self.last_link_check.elapsed().unwrap_or(REKEY_AFTER) < REKEY_AFTER - reserve
    }

    /// Between requests, refresh stale session keys on the same authenticated
    /// path and lease. No new socket, endpoint lookup or Tor enrollment.
    pub async fn rekey_if_due(&mut self, budget: Duration) -> Result<bool> {
        // Android can suspend its monotonic clock when the phone sleeps.
        // Wall time can make us refresh early. It never changes authorization.
        let recently_checked = self.last_link_check.elapsed().unwrap_or_default() < REKEY_AFTER;
        if recently_checked && Instant::now() < self.rekey_at && self.link.handshake_complete() {
            self.service().await?;
            if self.link.handshake_complete() {
                return Ok(false);
            }
        }
        self.recover_in_place(budget).await?;
        Ok(true)
    }

    /// Require a fresh handshake on the existing socket before another read.
    pub fn mark_stale(&mut self) {
        self.rekey_at = Instant::now();
    }

    /// Re-establish on the existing source port without contacting the broker.
    /// The caller serializes this with TCP operations, including print requests.
    pub async fn recover_in_place(&mut self, budget: Duration) -> Result<()> {
        self.rekey_at = Instant::now();
        // Leave room for a retry inside a short direct read deadline.
        let retry_after = if matches!(self.path, PacketPath::Udp(_)) {
            (budget / 2).clamp(Duration::from_millis(500), HANDSHAKE_RETRY)
        } else {
            HANDSHAKE_RETRY
        };
        time::timeout(budget, async {
            self.drain_before_rekey().await;
            self.handshake(retry_after).await
        })
        .await
        .map_err(|_| anyhow!("WireGuard key refresh timed out"))?
    }

    pub(crate) fn authenticated_endpoints(
        hints: &[SocketAddr],
        lease_endpoint: SocketAddr,
    ) -> Result<Vec<SocketAddr>> {
        ensure!(hints.len() <= 16, "too many signed endpoint hints");
        let mut endpoints = Vec::with_capacity(hints.len() + 1);
        for endpoint in hints.iter().copied().chain(std::iter::once(lease_endpoint)) {
            ensure!(endpoint.port() == 51820, "invalid hub endpoint port");
            match endpoint {
                SocketAddr::V4(address) => ensure!(
                    !address.ip().is_unspecified()
                        && !address.ip().is_multicast()
                        && !address.ip().is_broadcast(),
                    "invalid IPv4 hub endpoint"
                ),
                SocketAddr::V6(address) => ensure!(
                    !address.ip().is_unspecified()
                        && !address.ip().is_multicast()
                        && address.scope_id() == 0,
                    "invalid IPv6 hub endpoint"
                ),
            }
            if !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
        // Stable sort keeps signed-hint order within each address family.
        endpoints.sort_by_key(SocketAddr::is_ipv4);
        Ok(endpoints)
    }

    pub fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }

    pub fn expires(&self) -> u64 {
        self.expires
    }

    pub fn assigned_ip(&self) -> Ipv4Addr {
        self.link.assigned_ip()
    }

    pub async fn send_ipv4(&mut self, packet: &[u8]) -> Result<()> {
        ensure!(
            packet.len() <= 65507 - 32,
            "packet exceeds UDP datagram limit"
        );
        self.service().await?;
        let out = self.link.send_ipv4(packet, &self.peer)?;
        self.send_datagram(out.bytes).await?;
        Ok(())
    }

    async fn send_datagram(&mut self, packet: Vec<u8>) -> Result<()> {
        ensure!(packet.len() <= 65507, "packet exceeds UDP datagram limit");
        let length = packet.len();
        match &mut self.path {
            PacketPath::Udp(socket) => {
                socket
                    .send(&packet)
                    .await
                    .inspect_err(|e| self.counters.io_error(e))?;
            }
            PacketPath::Onion(stream) => stream.send(packet).await?,
            #[cfg(feature = "derp")]
            PacketPath::Derp(path) => path.send(&packet).await?,
        }
        self.counters.sent.fetch_add(1, Relaxed);
        self.counters.sent_bytes.fetch_add(length as u64, Relaxed);
        Ok(())
    }

    async fn process(&mut self) -> Result<Option<Vec<u8>>> {
        let packet = match &mut self.path {
            PacketPath::Udp(socket) => {
                let n = socket
                    .recv(&mut self.buf)
                    .await
                    .inspect_err(|e| self.counters.io_error(e))?;
                self.buf[..n].to_vec()
            }
            PacketPath::Onion(stream) => stream.receive().await?,
            #[cfg(feature = "derp")]
            PacketPath::Derp(path) => path.receive().await?,
        };
        self.counters.received.fetch_add(1, Relaxed);
        self.counters
            .received_bytes
            .fetch_add(packet.len() as u64, Relaxed);
        self.service().await?;
        let action = self
            .link
            .receive_datagram(self.link.endpoint(), &packet, &self.peer);
        match action {
            Ok(Action::DeliverIpv4(ip)) => return Ok(Some(ip)),
            Ok(Action::SendToNetwork(out)) => {
                if out.bytes.starts_with(&[3, 0, 0, 0]) {
                    self.counters.challenges.fetch_add(1, Relaxed);
                }
                self.send_datagram(out.bytes).await?;
            }
            Ok(Action::Done) => {}
            Err(_) => {
                // Invalid or misrouted packets never reach the virtual TCP stack.
                self.counters.dropped.fetch_add(1, Relaxed);
            }
        }
        Ok(None)
    }

    /// The caller owns its request deadline and reconnects if the peer goes away.
    pub async fn receive_ipv4(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(packet) = self.process().await? {
                return Ok(packet);
            }
        }
    }
}

fn link_probe(source: Ipv4Addr, nonce: Key) -> [u8; 32] {
    let mut packet = [0u8; 32];
    packet[0] = 0x45;
    packet[3] = 32;
    packet[8] = 64;
    packet[9] = 253;
    packet[12..16].copy_from_slice(&source.octets());
    packet[16..20].copy_from_slice(&HUB_IP);
    let sum: u32 = packet[..20]
        .chunks_exact(2)
        .map(|s| u32::from(u16::from_be_bytes([s[0], s[1]])))
        .sum();
    let folded = (sum & 0xffff) + (sum >> 16);
    let check = !((folded + (folded >> 16)) as u16);
    packet[10..12].copy_from_slice(&check.to_be_bytes());
    packet[20..].copy_from_slice(&nonce[..12]);
    packet
}

/// Hold the final confirmation until the relayed read has finished. Dropping
/// this value cancels the probe without migrating the hub's active endpoint.
pub struct PendingUdp(DirectSession, Vec<u8>);
impl PendingUdp {
    pub async fn activate(self) -> Result<DirectSession> {
        let Self(mut session, confirm) = self;
        session.send_datagram(confirm).await?;
        session.counters.handshakes.fetch_add(1, Relaxed);
        session.verify_link().await?;
        Ok(session)
    }

    async fn try_path(mut session: DirectSession) -> Result<Self> {
        let init = session.link.begin_handshake()?.bytes;
        session.send_datagram(init).await?;
        session.counters.initiations.fetch_add(1, Relaxed);
        let PacketPath::Udp(socket) = &session.path else {
            unreachable!()
        };
        loop {
            let n = socket.recv(&mut session.buf).await?;
            session.counters.received.fetch_add(1, Relaxed);
            session.counters.received_bytes.fetch_add(n as u64, Relaxed);
            // Answering a new hub initiation would move the hub to UDP
            // before the current request has finished on the relay.
            if session.buf[..n].starts_with(&[1, 0, 0, 0]) {
                continue;
            }
            let action =
                session
                    .link
                    .receive_datagram(session.endpoint, &session.buf[..n], &session.peer);
            if let Ok(Action::SendToNetwork(out)) = action {
                if session.link.handshake_complete() {
                    return Ok(Self(session, out.bytes));
                }
                // A reciprocal initiation or cookie is not a completed probe.
                socket.send(&out.bytes).await?;
                session.counters.sent.fetch_add(1, Relaxed);
                session
                    .counters
                    .sent_bytes
                    .fetch_add(out.bytes.len() as u64, Relaxed);
            }
        }
    }
}
impl super::Reader {
    /// One attempt on each signed address family, concurrent with a real
    /// relayed GET. No Tor setup, registration or persistent worker.
    pub async fn probe_udp(&self, hints: &[SocketAddr]) -> Result<PendingUdp> {
        let cfg = self.config.ok_or_else(|| anyhow!("no profile"))?;
        let cached = self.cached(cfg).ok_or_else(|| anyhow!("no signed lease"))?;
        let candidates = Self::candidates(hints, &cached)?;
        let mut pending = JoinSet::new();
        for v6 in [true, false] {
            let Some(endpoint) = candidates.iter().copied().find(|a| a.is_ipv6() == v6) else {
                continue;
            };
            let expires = cached.valid_until();
            let lease = cached.lease;
            let psk = *cached.psk;
            let secret = self.id.wireguard;
            pending.spawn(async move {
                let socket =
                    DirectSession::udp(None, endpoint, secret, lease, psk, expires).await?;
                PendingUdp::try_path(socket).await
            });
        }
        time::timeout(Duration::from_millis(1200), async {
            while let Some(r) = pending.join_next().await {
                if let Ok(Ok(session)) = r {
                    return Ok(session);
                }
            }
            Err(anyhow!("no reachable UDP path"))
        })
        .await?
    }
}
