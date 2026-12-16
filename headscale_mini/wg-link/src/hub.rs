use std::sync::Arc;
use std::{collections::HashMap, net::SocketAddr};

use boringtun::{
    noise::{Packet, Tunn, TunnResult, handshake::parse_handshake_anon, rate_limiter::RateLimiter},
    x25519::{PublicKey, StaticSecret},
};
use peer_wire::{HUB_IP, MAX_PEERS, Peer, allows_hub_traffic};

use crate::{Action, Datagram, Error, ipv4_addresses, is_client_ip, next_index};

const MAX_IPV4_PACKET: usize = 65_535;
const MAX_WIREGUARD_OVERHEAD: usize = 32;
const MIN_WIREGUARD_BUFFER: usize = 148;
const HANDSHAKE_RATE_LIMIT: u64 = 10;
// Match the receiver-index slot ring in the pinned BoringTun 0.7.1.
const SESSION_SLOTS: usize = 8;

struct PeerState {
    tunnel: Tunn,
    endpoint: Option<SocketAddr>,
    index: u32,
    assigned_ip: [u8; 4],
    receivers: [Receiver; SESSION_SLOTS],
    newest_epoch: u64,
    route_epoch: u64,
}

#[derive(Clone, Copy, Default)]
struct Receiver {
    index: u32,
    epoch: u64,
}

impl PeerState {
    fn record_receiver(&mut self, index: u32) {
        self.newest_epoch = self.newest_epoch.saturating_add(1);
        self.receivers[index as usize % SESSION_SLOTS] = Receiver {
            index,
            epoch: self.newest_epoch,
        };
    }

    fn receiver_epoch(&self, index: u32) -> Option<u64> {
        let receiver = self.receivers[index as usize % SESSION_SLOTS];
        (receiver.epoch != 0 && receiver.index == index).then_some(receiver.epoch)
    }

    fn confirm_endpoint(&mut self, index: u32, from: SocketAddr) {
        if let Some(epoch) = self.receiver_epoch(index)
            && epoch >= self.route_epoch
        {
            self.endpoint = Some(from);
            self.route_epoch = epoch;
        }
    }
}

/// Userspace WireGuard responder for the single 100.64.0.1 hub.
/// It owns no socket and returns datagrams for the caller to send.
pub struct Hub {
    psk_root: [u8; 32],
    secret: [u8; 32],
    public: PublicKey,
    // The shared ingress limit is enforced before peer lookup or allocation.
    rate_limiter: RateLimiter,
    tunnel_verifier: Arc<RateLimiter>,
    peers: HashMap<[u8; 32], PeerState>,
    by_index: HashMap<u32, [u8; 32]>,
}

impl Hub {
    pub fn new(secret: [u8; 32], psk_root: [u8; 32]) -> Result<Self, Error> {
        if psk_root == [0; 32] || secret == [0; 32] || psk_root == secret {
            return Err(Error::InvalidPeerTable);
        }
        let private = StaticSecret::from(secret);
        let public = PublicKey::from(&private);
        Ok(Self {
            psk_root,
            secret,
            public,
            rate_limiter: RateLimiter::new(&public, HANDSHAKE_RATE_LIMIT),
            // BoringTun 0.7.1 keeps handle_verified_packet private. Its public
            // decapsulate rechecks the MAC. Sharing the ingress counter there
            // would charge valid handshakes twice. Only ingress issues cookies,
            // so a retry never has to satisfy two different cookie secrets.
            tunnel_verifier: Arc::new(RateLimiter::new(&public, u64::MAX)),
            peers: HashMap::new(),
            by_index: HashMap::new(),
        })
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.public.to_bytes()
    }

    pub fn active_peer_count(&self) -> usize {
        self.peers.len()
    }

    /// Authenticate, process, and filter one client datagram using the current
    /// peer table. A peer's endpoint is learned or roamed only after BoringTun
    /// authenticates its handshake or data packet.
    pub fn receive_datagram(
        &mut self,
        from: SocketAddr,
        datagram: &[u8],
        peers: &[Peer],
    ) -> Result<Action, Error> {
        validate_peer_table(peers)?;
        self.retain_active(peers);
        self.receive_installed(from, datagram, peers)
    }

    // ManagedHub owns the approved table and validates it atomically on
    // installation. Avoid a quadratic table scan for each Internet packet.
    pub(crate) fn receive_installed(
        &mut self,
        from: SocketAddr,
        datagram: &[u8],
        peers: &[Peer],
    ) -> Result<Action, Error> {
        if datagram.len() > MAX_IPV4_PACKET {
            return Err(Error::WireGuard);
        }

        self.rate_limiter.reset_count();
        let mut rate_buffer = [0u8; MIN_WIREGUARD_BUFFER];
        let parsed =
            match self
                .rate_limiter
                .verify_packet(Some(from.ip()), datagram, &mut rate_buffer)
            {
                Ok(packet) => packet,
                Err(TunnResult::WriteToNetwork(cookie)) => {
                    return Ok(Action::SendToNetwork(Datagram {
                        endpoint: from,
                        bytes: cookie.to_vec(),
                    }));
                }
                Err(TunnResult::Err(_)) => return Err(Error::WireGuard),
                Err(_) => return Err(Error::WireGuard),
            };
        let (data_receiver, response_receiver) = match &parsed {
            Packet::PacketData(packet) => (Some(packet.receiver_idx), None),
            Packet::HandshakeResponse(packet) => (None, Some(packet.receiver_idx)),
            _ => (None, None),
        };
        let (node_key, is_init, created) = match parsed {
            Packet::HandshakeInit(init) => {
                let private = StaticSecret::from(self.secret);
                let half = parse_handshake_anon(&private, &self.public, &init)
                    .map_err(|_| Error::WireGuard)?;
                let key = half.peer_static_public;
                if !peers.iter().any(|peer| peer.key == key) {
                    return Err(Error::PeerNotActive);
                }
                let created = !self.peers.contains_key(&key);
                self.ensure_peer(key, peers)?;
                (key, true, created)
            }
            Packet::HandshakeResponse(packet) => (
                self.peer_for_index(packet.receiver_idx >> 8, peers)?,
                false,
                false,
            ),
            Packet::PacketCookieReply(packet) => (
                self.peer_for_index(packet.receiver_idx >> 8, peers)?,
                false,
                false,
            ),
            Packet::PacketData(packet) => (
                self.peer_for_index(packet.receiver_idx >> 8, peers)?,
                false,
                false,
            ),
        };

        let peer = self.peers.get_mut(&node_key).ok_or(Error::PeerNotActive)?;
        // The old Tor socket may deliver queued ACKs after UDP is confirmed.
        // Discard packets claiming an older receiver index on a different
        // path before they can affect the tunnel's current session.
        if peer.endpoint != Some(from)
            && data_receiver
                .and_then(|index| peer.receiver_epoch(index))
                .is_some_and(|epoch| epoch < peer.route_epoch)
        {
            return Ok(Action::Done);
        }

        let mut output = vec![0u8; datagram.len().max(MIN_WIREGUARD_BUFFER)];
        let result = peer
            .tunnel
            .decapsulate(Some(from.ip()), datagram, &mut output);
        match result {
            TunnResult::WriteToNetwork(packet) => {
                match Tunn::parse_incoming_packet(packet) {
                    Ok(Packet::HandshakeResponse(_)) => {
                        // The response's sender index identifies our new receive key.
                        let index = u32::from_le_bytes(
                            packet[4..8].try_into().map_err(|_| Error::WireGuard)?,
                        );
                        peer.record_receiver(index);
                        // A UDP candidate replaces an existing route after
                        // it sends authenticated data confirming this key.
                        if peer.endpoint.is_none() {
                            peer.endpoint = Some(from);
                        }
                    }
                    Ok(Packet::PacketData(_)) => {
                        if let Some(index) = response_receiver {
                            // The hub initiated this exchange and verified the reply.
                            peer.record_receiver(index);
                            peer.confirm_endpoint(index, from);
                        }
                    }
                    _ if created => self.remove_peer(node_key),
                    _ => {}
                }
                Ok(Action::SendToNetwork(Datagram {
                    endpoint: from,
                    bytes: packet.to_vec(),
                }))
            }
            TunnResult::WriteToTunnelV4(packet, source) => {
                let (actual_source, destination) = ipv4_addresses(packet)?;
                if actual_source != source.octets()
                    || actual_source != peer.assigned_ip
                    || destination != HUB_IP
                    || !allows_hub_traffic(peers, &node_key, actual_source, destination)
                {
                    return Err(Error::PeerNotActive);
                }
                if let Some(index) = data_receiver {
                    peer.confirm_endpoint(index, from);
                }
                Ok(Action::DeliverIpv4(packet.to_vec()))
            }
            TunnResult::WriteToTunnelV6(_, _) => Err(Error::Ipv6Unsupported),
            TunnResult::Done => {
                if is_init && created {
                    self.remove_peer(node_key);
                    return Err(Error::WireGuard);
                }
                if let Some(index) = data_receiver {
                    peer.confirm_endpoint(index, from);
                }
                Ok(Action::Done)
            }
            TunnResult::Err(_) => {
                if is_init && created {
                    self.remove_peer(node_key);
                }
                Err(Error::WireGuard)
            }
        }
    }

    /// Encapsulate a hub IPv4 packet for its one currently registered peer.
    /// Only 100.64.0.1/32 → active device /32 is allowed.
    pub fn send_ipv4(&mut self, packet: &[u8], peers: &[Peer]) -> Result<Datagram, Error> {
        validate_peer_table(peers)?;
        self.retain_active(peers);
        self.send_installed(packet, peers)
    }

    pub(crate) fn send_installed(
        &mut self,
        packet: &[u8],
        peers: &[Peer],
    ) -> Result<Datagram, Error> {
        let (source, destination) = ipv4_addresses(packet)?;
        if source != HUB_IP {
            return Err(Error::PeerNotActive);
        }
        let peer = peers
            .iter()
            .find(|peer| peer.ip == destination)
            .ok_or(Error::PeerNotActive)?;
        if !allows_hub_traffic(peers, &peer.key, source, destination) {
            return Err(Error::PeerNotActive);
        }
        let state = self.peers.get_mut(&peer.key).ok_or(Error::NoEndpoint)?;
        let endpoint = state.endpoint.ok_or(Error::NoEndpoint)?;
        let mut output =
            vec![0u8; (packet.len() + MAX_WIREGUARD_OVERHEAD).max(MIN_WIREGUARD_BUFFER)];
        match state.tunnel.encapsulate(packet, &mut output) {
            TunnResult::WriteToNetwork(datagram) => Ok(Datagram {
                endpoint,
                bytes: datagram.to_vec(),
            }),
            TunnResult::Err(_) => Err(Error::WireGuard),
            _ => Err(Error::OutputBuffer),
        }
    }

    pub(crate) fn install(
        &mut self,
        peers: &[Peer],
        entries: &[control_proto::update::Entry],
    ) -> Result<Vec<Datagram>, Error> {
        validate_peer_table(peers)?;
        for entry in entries {
            let key = entry.peer.key;
            if key == self.public.to_bytes()
                || key[31] & 128 != 0
                || !StaticSecret::from(self.secret)
                    .diffie_hellman(&PublicKey::from(key))
                    .was_contributory()
                || entry
                    .client_endpoint
                    .is_some_and(|a| !control_proto::update::valid_hint(a))
            {
                return Err(Error::InvalidPeerTable);
            }
        }
        self.retain_active(peers);
        let mut probes = Vec::new();
        for entry in entries {
            let node = entry.peer.key;
            let added = !self.peers.contains_key(&node);
            self.ensure_peer(node, peers)?;
            let state = self.peers.get_mut(&node).ok_or(Error::PeerNotActive)?;
            // A signed hint permits one initiation. Only a cryptographically
            // authenticated reply is allowed to establish a roaming endpoint.
            if let Some(target) = entry.client_endpoint
                && (added || state.endpoint != Some(target))
            {
                let mut buf = [0u8; 148];
                if let TunnResult::WriteToNetwork(bytes) =
                    state.tunnel.format_handshake_initiation(&mut buf, false)
                {
                    probes.push(Datagram {
                        endpoint: target,
                        bytes: bytes.to_vec(),
                    });
                }
            }
        }
        Ok(probes)
    }

    /// This only opens transient outbound UDP state. The proposed source
    /// never replaces a peer's endpoint until WireGuard authenticates it.
    pub(crate) fn punch(
        &mut self,
        node: [u8; 32],
        peers: &[Peer],
        paths: control_proto::punch::Paths,
        mut send: impl FnMut(Datagram),
    ) -> Result<(), Error> {
        if !paths.valid() || !peers.iter().any(|p| p.key == node) {
            return Err(Error::PeerNotActive);
        }
        if paths.empty() {
            return Ok(());
        }
        self.ensure_peer(node, peers)?;
        let state = self.peers.get_mut(&node).ok_or(Error::PeerNotActive)?;
        let mut buf = [0u8; 148];
        let TunnResult::WriteToNetwork(bytes) =
            state.tunnel.format_handshake_initiation(&mut buf, true)
        else {
            return Err(Error::WireGuard);
        };
        for endpoint in paths.iter() {
            send(Datagram {
                endpoint,
                bytes: bytes.to_vec(),
            });
        }
        Ok(())
    }

    pub(crate) fn clear(&mut self) {
        self.peers.clear();
        self.by_index.clear();
    }

    // BoringTun requires periodic service for session expiry, keepalives,
    // and rekey. Drain only the bounded internal queue of authenticated peers.
    pub(crate) fn service(&mut self, mut send: impl FnMut(Datagram)) {
        let mut buf = [0u8; MAX_IPV4_PACKET + MAX_WIREGUARD_OVERHEAD];
        for state in self.peers.values_mut() {
            let Some(endpoint) = state.endpoint else {
                continue;
            };
            if let TunnResult::WriteToNetwork(packet) = state.tunnel.update_timers(&mut buf) {
                send(Datagram {
                    endpoint,
                    bytes: packet.to_vec(),
                });
            }
            for _ in 0..16 {
                let TunnResult::WriteToNetwork(packet) =
                    state.tunnel.decapsulate(None, &[], &mut buf)
                else {
                    break;
                };
                send(Datagram {
                    endpoint,
                    bytes: packet.to_vec(),
                });
            }
        }
    }

    fn retain_active(&mut self, peers: &[Peer]) {
        self.peers.retain(|key, state| {
            peers
                .iter()
                .any(|peer| peer.key == *key && peer.ip == state.assigned_ip)
        });
        let active = &self.peers;
        self.by_index.retain(|_, key| active.contains_key(key));
    }

    fn ensure_peer(&mut self, node_key: [u8; 32], peers: &[Peer]) -> Result<(), Error> {
        if self.peers.contains_key(&node_key) {
            return Ok(());
        }
        let peer = peers
            .iter()
            .find(|peer| peer.key == node_key)
            .ok_or(Error::PeerNotActive)?;
        let index = next_index();
        let tunnel = Tunn::new(
            StaticSecret::from(self.secret),
            PublicKey::from(node_key),
            Some(
                peer_wire::device_psk(&self.psk_root, &self.public_key(), &node_key)
                    .map_err(|_| Error::InvalidPeerTable)?,
            ),
            None,
            index,
            Some(self.tunnel_verifier.clone()),
        );
        self.by_index.insert(index, node_key);
        self.peers.insert(
            node_key,
            PeerState {
                tunnel,
                endpoint: None,
                index,
                assigned_ip: peer.ip,
                receivers: [Receiver::default(); SESSION_SLOTS],
                newest_epoch: 0,
                route_epoch: 0,
            },
        );
        Ok(())
    }

    fn remove_peer(&mut self, node_key: [u8; 32]) {
        if let Some(state) = self.peers.remove(&node_key) {
            self.by_index.remove(&state.index);
        }
    }

    fn peer_for_index(&self, index: u32, peers: &[Peer]) -> Result<[u8; 32], Error> {
        let key = self
            .by_index
            .get(&index)
            .copied()
            .ok_or(Error::PeerNotActive)?;
        if peers.iter().any(|peer| peer.key == key) {
            Ok(key)
        } else {
            Err(Error::PeerNotActive)
        }
    }
}

fn validate_peer_table(peers: &[Peer]) -> Result<(), Error> {
    if peers.len() > MAX_PEERS {
        return Err(Error::InvalidPeerTable);
    }
    for (index, peer) in peers.iter().enumerate() {
        if !is_client_ip(peer.ip) {
            return Err(Error::InvalidPeerTable);
        }
        for other in &peers[index + 1..] {
            if peer.key == other.key || peer.ip == other.ip {
                return Err(Error::InvalidPeerTable);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Client;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    fn ipv4(source: [u8; 4], destination: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = 20 + payload.len();
        let mut packet = vec![0u8; total];
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(total as u16).to_be_bytes());
        packet[8] = 64;
        packet[9] = 17;
        packet[12..16].copy_from_slice(&source);
        packet[16..20].copy_from_slice(&destination);
        packet[20..].copy_from_slice(payload);
        packet
    }

    fn setup_at(hub_endpoint: SocketAddr) -> (Client, Hub, Vec<Peer>) {
        let client_secret = [0x34; 32];
        let hub_secret = [0x76; 32];
        let hub = Hub::new(hub_secret, [9; 32]).unwrap();
        let client = Client::new(
            hub_endpoint,
            client_secret,
            hub.public_key(),
            Ipv4Addr::new(100, 64, 0, 2),
            peer_wire::device_psk(
                &[9; 32],
                &hub.public_key(),
                &PublicKey::from(&StaticSecret::from(client_secret)).to_bytes(),
            )
            .unwrap(),
        )
        .unwrap();
        let peers = vec![Peer {
            key: *client.node_key(),
            ip: client.assigned_ip().octets(),
        }];
        (client, hub, peers)
    }

    fn setup() -> (Client, Hub, Vec<Peer>, SocketAddr) {
        let endpoint = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), crate::WIREGUARD_PORT);
        let (client, hub, peers) = setup_at(endpoint);
        (client, hub, peers, endpoint)
    }

    fn complete_handshake(
        client: &mut Client,
        hub: &mut Hub,
        peers: &[Peer],
        endpoint: SocketAddr,
    ) {
        let init = client.begin_handshake().unwrap();
        let response = match hub.receive_datagram(endpoint, &init.bytes, peers).unwrap() {
            Action::SendToNetwork(packet) => packet,
            _ => panic!("hub did not send handshake response"),
        };
        let keepalive = match client
            .receive_datagram(endpoint, &response.bytes, peers)
            .unwrap()
        {
            Action::SendToNetwork(packet) => packet,
            _ => panic!("client did not finish handshake"),
        };
        assert!(client.handshake_complete());
        assert_eq!(
            hub.receive_datagram(endpoint, &keepalive.bytes, peers),
            Ok(Action::Done)
        );
    }

    fn complete_handshake_from(
        client: &mut Client,
        hub: &mut Hub,
        peers: &[Peer],
        hub_endpoint: SocketAddr,
        peer_endpoint: SocketAddr,
    ) {
        let init = client.begin_handshake().unwrap();
        assert_eq!(init.endpoint, hub_endpoint);
        let response = match hub
            .receive_datagram(peer_endpoint, &init.bytes, peers)
            .unwrap()
        {
            Action::SendToNetwork(packet) => packet,
            _ => panic!("hub did not send handshake response"),
        };
        assert_eq!(response.endpoint, peer_endpoint);
        let keepalive = match client
            .receive_datagram(hub_endpoint, &response.bytes, peers)
            .unwrap()
        {
            Action::SendToNetwork(packet) => packet,
            _ => panic!("client did not finish handshake"),
        };
        assert!(client.handshake_complete());
        assert_eq!(keepalive.endpoint, hub_endpoint);
        assert_eq!(
            hub.receive_datagram(peer_endpoint, &keepalive.bytes, peers),
            Ok(Action::Done)
        );
    }

    #[test]
    fn a_cancelled_udp_probe_does_not_redirect_a_live_tunnel() {
        let (mut relay_client, mut hub, peers, remote) = setup();
        let (mut udp_client, _, _) = setup_at(remote);
        let relay = SocketAddr::from(([192, 0, 2, 1], 49199));
        let probe = SocketAddr::from(([198, 51, 100, 1], 52222));
        complete_handshake_from(&mut relay_client, &mut hub, &peers, remote, relay);

        let next = udp_client.begin_handshake().unwrap();
        let Action::SendToNetwork(reply) =
            hub.receive_datagram(probe, &next.bytes, &peers).unwrap()
        else {
            panic!("no response to probe")
        };
        assert_eq!(reply.endpoint, probe);

        // The UDP initiator has not sent its confirmation. An existing relay
        // reply must still go to the relay peer using its established keys.
        let passage = ipv4(HUB_IP, peers[0].ip, b"chapter over relay");
        let relayed = hub.send_ipv4(&passage, &peers).unwrap();
        assert_eq!(relayed.endpoint, relay);
        assert_eq!(
            relay_client.receive_datagram(remote, &relayed.bytes, &peers),
            Ok(Action::DeliverIpv4(passage.clone()))
        );

        let Action::SendToNetwork(confirmation) = udp_client
            .receive_datagram(remote, &reply.bytes, &peers)
            .unwrap()
        else {
            panic!("no confirmation")
        };
        assert!(matches!(
            hub.receive_datagram(probe, &confirmation.bytes, &peers),
            Ok(Action::Done)
        ));
        let direct = hub.send_ipv4(&passage, &peers).unwrap();
        assert_eq!(direct.endpoint, probe);
        assert_eq!(
            udp_client.receive_datagram(remote, &direct.bytes, &peers),
            Ok(Action::DeliverIpv4(passage))
        );
    }

    #[test]
    fn delayed_relay_data_cannot_reclaim_a_confirmed_direct_route() {
        let (mut relay_client, mut hub, peers, remote) = setup();
        let (mut udp_client, _, _) = setup_at(remote);
        let relay = SocketAddr::from(([192, 0, 2, 1], 49199));
        let direct = SocketAddr::new("2001:db8::10".parse().unwrap(), 41000);
        complete_handshake_from(&mut relay_client, &mut hub, &peers, remote, relay);
        let request = ipv4(peers[0].ip, HUB_IP, b"buffered on the relay");
        let delayed_packet = relay_client.send_ipv4(&request, &peers).unwrap();
        let mut buffer = [0; MIN_WIREGUARD_BUFFER];
        let TunnResult::WriteToNetwork(delayed_keepalive) =
            relay_client.tunnel.encapsulate(&[], &mut buffer)
        else {
            panic!("missing keepalive");
        };

        complete_handshake_from(&mut udp_client, &mut hub, &peers, remote, direct);
        hub.receive_datagram(relay, &delayed_packet.bytes, &peers)
            .unwrap();
        hub.receive_datagram(relay, delayed_keepalive, &peers)
            .unwrap();

        let passage = ipv4(HUB_IP, peers[0].ip, b"chapter after the route switch");
        let reply = hub.send_ipv4(&passage, &peers).unwrap();
        assert_eq!(reply.endpoint, direct);
        assert_eq!(
            udp_client.receive_datagram(remote, &reply.bytes, &peers),
            Ok(Action::DeliverIpv4(passage.clone()))
        );

        // A fresh authenticated relay handshake can still take over when UDP fails.
        complete_handshake_from(&mut relay_client, &mut hub, &peers, remote, relay);
        let reply = hub.send_ipv4(&passage, &peers).unwrap();
        assert_eq!(reply.endpoint, relay);
        assert_eq!(
            relay_client.receive_datagram(remote, &reply.bytes, &peers),
            Ok(Action::DeliverIpv4(passage))
        );
    }

    #[test]
    fn one_handshake_uses_one_slot_and_overflow_still_requires_a_cookie() {
        let (mut client, mut hub, peers, endpoint) = setup();
        // A one-slot budget exposes double charging on the very first packet.
        hub.rate_limiter = RateLimiter::new(&hub.public, 1);
        let init = client.begin_handshake().unwrap();
        let mut bad_mac = init.bytes.clone();
        let mac1 = bad_mac.len() - 32;
        bad_mac[mac1] ^= 1;
        assert_eq!(
            hub.receive_datagram(endpoint, &bad_mac, &peers),
            Err(Error::WireGuard)
        );
        assert_eq!(hub.active_peer_count(), 0);

        let Action::SendToNetwork(first) =
            hub.receive_datagram(endpoint, &init.bytes, &peers).unwrap()
        else {
            panic!("missing first reply");
        };
        assert!(
            matches!(
                Tunn::parse_incoming_packet(&first.bytes),
                Ok(Packet::HandshakeResponse(_))
            ),
            "the first valid initiation must fit in a one-slot budget"
        );

        let other = SocketAddr::new(endpoint.ip(), endpoint.port() + 1);
        let next = client.begin_handshake().unwrap();
        let Action::SendToNetwork(cookie) =
            hub.receive_datagram(other, &next.bytes, &peers).unwrap()
        else {
            panic!("missing cookie reply");
        };
        assert!(matches!(
            Tunn::parse_incoming_packet(&cookie.bytes),
            Ok(Packet::PacketCookieReply(_))
        ));
        assert_eq!(hub.peers[client.node_key()].endpoint, Some(endpoint));
        assert_eq!(
            client.receive_datagram(endpoint, &cookie.bytes, &peers),
            Ok(Action::Done)
        );
        assert!(!client.handshake_complete());
        complete_handshake_from(&mut client, &mut hub, &peers, endpoint, other);
        assert_eq!(hub.peers[client.node_key()].endpoint, Some(other));
    }

    #[test]
    fn authenticated_handshake_packet_round_trip_roams_and_revokes() {
        let (mut client, mut hub, peers, endpoint) = setup();
        complete_handshake(&mut client, &mut hub, &peers, endpoint);
        assert_eq!(hub.active_peer_count(), 1);

        let request = ipv4([100, 64, 0, 2], HUB_IP, b"from-client");
        let outbound = client.send_ipv4(&request, &peers).unwrap();
        assert_eq!(
            hub.receive_datagram(endpoint, &outbound.bytes, &peers),
            Ok(Action::DeliverIpv4(request))
        );

        let reply = ipv4(HUB_IP, [100, 64, 0, 2], b"from-hub");
        let downlink = hub.send_ipv4(&reply, &peers).unwrap();
        assert_eq!(downlink.endpoint, endpoint);
        assert_eq!(
            client
                .receive_datagram(endpoint, &downlink.bytes, &peers)
                .unwrap(),
            Action::DeliverIpv4(reply.clone())
        );

        let roaming = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 51821);
        let second = ipv4([100, 64, 0, 2], HUB_IP, b"roamed");
        let outbound = client.send_ipv4(&second, &peers).unwrap();
        assert_eq!(
            hub.receive_datagram(roaming, &outbound.bytes, &peers),
            Ok(Action::DeliverIpv4(second))
        );
        assert_eq!(hub.send_ipv4(&reply, &peers).unwrap().endpoint, roaming);

        assert_eq!(hub.send_ipv4(&reply, &[]), Err(Error::PeerNotActive));
        assert_eq!(hub.active_peer_count(), 0);
        assert_eq!(
            hub.receive_datagram(endpoint, &outbound.bytes, &[]),
            Err(Error::PeerNotActive)
        );
    }

    #[test]
    fn rejects_unauthorized_handshake_and_client_to_client_packet() {
        let (mut client, mut hub, peers, endpoint) = setup();
        let init = client.begin_handshake().unwrap();
        assert_eq!(
            hub.receive_datagram(endpoint, &init.bytes, &[]),
            Err(Error::PeerNotActive)
        );
        complete_handshake(&mut client, &mut hub, &peers, endpoint);

        let lateral = ipv4([100, 64, 0, 2], [100, 64, 0, 3], b"client-to-client");
        let mut encrypted = vec![0u8; lateral.len() + MAX_WIREGUARD_OVERHEAD];
        let packet = match client.tunnel.encapsulate(&lateral, &mut encrypted) {
            TunnResult::WriteToNetwork(packet) => packet.to_vec(),
            _ => panic!("client did not encrypt test packet"),
        };
        assert_eq!(
            hub.receive_datagram(endpoint, &packet, &peers),
            Err(Error::PeerNotActive)
        );

        let lateral = ipv4([100, 64, 0, 2], [100, 64, 0, 3], b"blocked client route");
        let mut encrypted_lateral = vec![0u8; lateral.len() + MAX_WIREGUARD_OVERHEAD];
        let packet = match client.tunnel.encapsulate(&lateral, &mut encrypted_lateral) {
            TunnResult::WriteToNetwork(packet) => packet.to_vec(),
            _ => panic!("client did not encrypt lateral test packet"),
        };
        assert_eq!(
            hub.receive_datagram(endpoint, &packet, &peers),
            Err(Error::PeerNotActive)
        );

        let hub_to_other = ipv4(HUB_IP, [100, 64, 0, 3], b"client-to-client");
        assert_eq!(
            hub.send_ipv4(&hub_to_other, &peers),
            Err(Error::PeerNotActive)
        );
    }

    #[test]
    fn ipv6_handshake_and_bidirectional_ipv4_ipv6_outer_roaming() {
        let hub_endpoint = SocketAddr::new(
            IpAddr::V6("2001:db8::20".parse::<Ipv6Addr>().unwrap()),
            crate::WIREGUARD_PORT,
        );
        let peer_v6 = SocketAddr::new("2001:db8::10".parse().unwrap(), 41000);
        let peer_v4 = SocketAddr::new("198.51.100.10".parse().unwrap(), 42000);
        let (mut client, mut hub, peers) = setup_at(hub_endpoint);
        complete_handshake_from(&mut client, &mut hub, &peers, hub_endpoint, peer_v6);

        let reply = ipv4(HUB_IP, [100, 64, 0, 2], b"downlink after v6 handshake");
        let request_v6 = ipv4([100, 64, 0, 2], HUB_IP, b"uplink from v6");
        let packet = client.send_ipv4(&request_v6, &peers).unwrap();
        assert_eq!(
            hub.receive_datagram(peer_v6, &packet.bytes, &peers),
            Ok(Action::DeliverIpv4(request_v6))
        );
        let downlink = hub.send_ipv4(&reply, &peers).unwrap();
        assert_eq!(downlink.endpoint, peer_v6);
        assert_eq!(
            client
                .receive_datagram(hub_endpoint, &downlink.bytes, &peers)
                .unwrap(),
            Action::DeliverIpv4(reply.clone())
        );

        let request_v4 = ipv4([100, 64, 0, 2], HUB_IP, b"roamed to v4");
        let packet = client.send_ipv4(&request_v4, &peers).unwrap();
        assert_eq!(
            hub.receive_datagram(peer_v4, &packet.bytes, &peers),
            Ok(Action::DeliverIpv4(request_v4))
        );
        let downlink = hub.send_ipv4(&reply, &peers).unwrap();
        assert_eq!(downlink.endpoint, peer_v4);
        assert_eq!(
            client
                .receive_datagram(hub_endpoint, &downlink.bytes, &peers)
                .unwrap(),
            Action::DeliverIpv4(reply.clone())
        );

        let request_v6_again = ipv4([100, 64, 0, 2], HUB_IP, b"roamed back to v6");
        let packet = client.send_ipv4(&request_v6_again, &peers).unwrap();
        assert_eq!(
            hub.receive_datagram(peer_v6, &packet.bytes, &peers),
            Ok(Action::DeliverIpv4(request_v6_again))
        );
        assert_eq!(hub.send_ipv4(&reply, &peers).unwrap().endpoint, peer_v6);
    }

    #[test]
    fn spoofed_and_replayed_datagrams_cannot_redirect_authenticated_replies() {
        let hub_endpoint = SocketAddr::new(
            IpAddr::V6("2001:db8::20".parse::<Ipv6Addr>().unwrap()),
            crate::WIREGUARD_PORT,
        );
        let peer_v6 = SocketAddr::new("2001:db8::10".parse().unwrap(), 41000);
        let spoofed_v4 = SocketAddr::new("198.51.100.99".parse().unwrap(), 50000);
        let (mut client, mut hub, peers) = setup_at(hub_endpoint);
        complete_handshake_from(&mut client, &mut hub, &peers, hub_endpoint, peer_v6);

        let reply = ipv4(
            HUB_IP,
            [100, 64, 0, 2],
            b"reply target remains authenticated",
        );
        let request = ipv4([100, 64, 0, 2], HUB_IP, b"one authenticated counter");
        let packet = client.send_ipv4(&request, &peers).unwrap();
        assert_eq!(
            hub.receive_datagram(peer_v6, &packet.bytes, &peers),
            Ok(Action::DeliverIpv4(request))
        );

        let mut forged = packet.bytes.clone();
        let last = forged.len() - 1;
        forged[last] ^= 1;
        assert!(hub.receive_datagram(spoofed_v4, &forged, &peers).is_err());
        assert!(
            hub.receive_datagram(spoofed_v4, &packet.bytes, &peers)
                .is_err()
        );

        let downlink = hub.send_ipv4(&reply, &peers).unwrap();
        assert_eq!(downlink.endpoint, peer_v6);
        assert_eq!(
            client
                .receive_datagram(hub_endpoint, &downlink.bytes, &peers)
                .unwrap(),
            Action::DeliverIpv4(reply)
        );
    }

    #[test]
    fn rejects_unregistered_ipv6_peer_and_wrong_inner_destination() {
        let hub_endpoint = SocketAddr::new(
            IpAddr::V6("2001:db8::20".parse::<Ipv6Addr>().unwrap()),
            crate::WIREGUARD_PORT,
        );
        let peer_v6 = SocketAddr::new("2001:db8::10".parse().unwrap(), 41000);
        let (mut client, mut hub, peers) = setup_at(hub_endpoint);

        let outsider_secret = [0x65; 32];
        let outsider_public = PublicKey::from(&StaticSecret::from(outsider_secret)).to_bytes();
        let mut outsider = Client::new(
            hub_endpoint,
            outsider_secret,
            hub.public_key(),
            Ipv4Addr::new(100, 64, 0, 3),
            peer_wire::device_psk(&[9; 32], &hub.public_key(), &outsider_public).unwrap(),
        )
        .unwrap();
        let init = outsider.begin_handshake().unwrap();
        assert_eq!(
            hub.receive_datagram(peer_v6, &init.bytes, &peers),
            Err(Error::PeerNotActive)
        );
        assert_eq!(hub.active_peer_count(), 0);

        complete_handshake_from(&mut client, &mut hub, &peers, hub_endpoint, peer_v6);
        let wrong_destination = ipv4([100, 64, 0, 2], [100, 64, 0, 3], b"not the hub");
        let mut encrypted = vec![0; wrong_destination.len() + MAX_WIREGUARD_OVERHEAD];
        let packet = match client
            .tunnel
            .encapsulate(&wrong_destination, &mut encrypted)
        {
            TunnResult::WriteToNetwork(packet) => packet.to_vec(),
            _ => panic!("client did not encrypt test packet"),
        };
        assert_eq!(
            hub.receive_datagram(peer_v6, &packet, &peers),
            Err(Error::PeerNotActive)
        );
    }
}
