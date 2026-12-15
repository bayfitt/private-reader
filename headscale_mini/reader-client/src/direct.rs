//! App-local encrypted IP packets. The OS never gets a VPN interface or a route.
use crate::diagnostics::{self, Counters};
use crate::onion::{self, PacketStream};
use crate::paths::Sockets;
use anyhow::{Result, anyhow, ensure};
use control_proto::{EndpointLease, Key, peer_wire::Peer};
use safelog::DisplayRedacted;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::atomic::Ordering::Relaxed,
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    task::JoinSet,
    time::{self, Instant},
};
use tor_hscrypto::pk::HsId;
use wg_link::{Action, Client};

// The WireGuard initiator should rekey after 120 seconds of key age. Only
// check this at the start of a real request, never on an idle-reader timer.
const REKEY_AFTER: Duration = Duration::from_secs(120);

enum PacketPath {
    Udp(UdpSocket),
    Onion(PacketStream),
}

/// A session owns just one connected UDP socket. Dropping it ends all traffic.
pub struct DirectSession {
    path: PacketPath,
    counters: &'static Counters,
    link: Client,
    peer: [Peer; 1],
    buf: Vec<u8>,
    endpoint: SocketAddr,
    expires: u64,
    rekey_at: Instant,
}

impl DirectSession {
    pub(crate) async fn dial(session: reader_kem::Session, secret: Key) -> Result<Self> {
        let lease = session.lease;
        let psk = *session.psk;
        drop(session);
        Self::dial_endpoint(None, lease.endpoint, secret, lease, psk).await
    }

    pub(crate) async fn dial_candidates(
        session: &reader_kem::Session,
        secret: Key,
        candidates: Vec<SocketAddr>,
        mut sockets: Sockets,
    ) -> Result<Self> {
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
            pending.spawn(Self::dial_endpoint(socket, endpoint, secret, lease, psk));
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
    ) -> Result<Self> {
        let EndpointLease {
            node,
            hub,
            assigned,
            expires,
            ..
        } = lease;
        let link = Client::from_signed_mapping(endpoint, secret, hub, assigned.into(), psk)?;
        ensure!(
            link.node_key() == &node,
            "lease does not belong to this device"
        );
        let local = match endpoint.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        };
        let counters = diagnostics::udp(endpoint);
        counters.candidates.fetch_add(1, Relaxed);
        let socket = match socket {
            Some(reserved) => {
                counters.reserved.fetch_add(1, Relaxed);
                reserved
            }
            None => UdpSocket::bind((local, 0))
                .await
                .inspect_err(|e| counters.io_error(e))?,
        };
        socket
            .connect(endpoint)
            .await
            .inspect_err(|e| counters.io_error(e))?;
        let mut session = Self {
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
        };
        session.handshake().await?;
        Ok(session)
    }

    pub(crate) async fn dial_onion(
        session: reader_kem::Session,
        secret: Key,
        dir: &std::path::Path,
        onion_id: Key,
        discovery: Key,
        sign: Key,
    ) -> Result<Self> {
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
            expires: lease.expires,
            rekey_at: Instant::now(),
        };
        session.handshake().await?;
        Ok(session)
    }

    // The first initiation can race the private peer-table update. Retry
    // packet loss within the caller's dial or request deadline.
    async fn handshake(&mut self) -> Result<()> {
        loop {
            let initial = self.link.begin_handshake()?.bytes;
            self.send_datagram(initial).await?;
            self.counters.initiations.fetch_add(1, Relaxed);
            let retry = Instant::now() + Duration::from_secs(2);
            while let Ok(next) = time::timeout_at(retry, self.process()).await {
                next?;
                if self.link.handshake_complete() {
                    self.counters.handshakes.fetch_add(1, Relaxed);
                    self.rekey_at = Instant::now() + REKEY_AFTER;
                    return Ok(());
                }
            }
            self.counters.windows.fetch_add(1, Relaxed);
        }
    }

    /// Between requests, refresh stale session keys on the same authenticated
    /// path and lease. No new socket, endpoint lookup or Tor enrollment.
    pub async fn rekey_if_due(&mut self, budget: Duration) -> Result<bool> {
        if Instant::now() < self.rekey_at {
            return Ok(false);
        }
        time::timeout(budget, self.handshake())
            .await
            .map_err(|_| anyhow!("WireGuard key refresh timed out"))??;
        Ok(true)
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
        };
        self.counters.received.fetch_add(1, Relaxed);
        self.counters
            .received_bytes
            .fetch_add(packet.len() as u64, Relaxed);
        let action = self
            .link
            .receive_datagram(self.link.endpoint(), &packet, &self.peer);
        match action {
            Ok(Action::DeliverIpv4(ip)) => return Ok(Some(ip)),
            Ok(Action::SendToNetwork(out)) => {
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
