use std::{
    fmt,
    net::{Ipv4Addr, SocketAddr},
    sync::atomic::{AtomicU32, Ordering},
};

use boringtun::{
    noise::{Packet, Tunn, TunnResult},
    x25519::{PublicKey, StaticSecret},
};
use peer_wire::{HUB_IP, Peer, allows_hub_traffic};

pub mod hub;
pub mod managed;

pub const WIREGUARD_PORT: u16 = 51820;
const MAX_IPV4_PACKET: usize = 65_535;
const MAX_WIREGUARD_OVERHEAD: usize = 32;
const MIN_WIREGUARD_BUFFER: usize = 148;

static NEXT_INDEX: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidEndpoint,
    InvalidAssignedIp,
    InvalidPeerTable,
    InvalidIpv4,
    WrongEndpoint,
    PeerNotActive,
    NoEndpoint,
    HandshakeNotComplete,
    Ipv6Unsupported,
    WireGuard,
    OutputBuffer,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::InvalidEndpoint => "invalid WireGuard endpoint",
            Error::InvalidAssignedIp => "assigned address must be 100.64.0.2 through 100.64.0.254",
            Error::InvalidPeerTable => "active peer table is invalid",
            Error::InvalidIpv4 => "invalid IPv4 packet",
            Error::WrongEndpoint => "datagram did not come from the configured hub endpoint",
            Error::PeerNotActive => "peer key and assigned address are not in the active table",
            Error::NoEndpoint => "active peer has no authenticated UDP endpoint",
            Error::HandshakeNotComplete => "WireGuard handshake has not completed",
            Error::Ipv6Unsupported => "this link accepts IPv4 packets only",
            Error::WireGuard => "WireGuard packet was rejected",
            Error::OutputBuffer => "WireGuard returned an unexpected output action",
        })
    }
}

impl std::error::Error for Error {}

/// One datagram for the caller to send to the configured hub endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Datagram {
    pub endpoint: SocketAddr,
    pub bytes: Vec<u8>,
}

/// The next action for the caller after receiving a WireGuard datagram.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    SendToNetwork(Datagram),
    DeliverIpv4(Vec<u8>),
    Done,
}

/// Userspace WireGuard client for one device and one fixed hub endpoint.
/// This crate does not open sockets, create TUN devices, or change routes.
pub struct Client {
    endpoint: SocketAddr,
    node_key: [u8; 32],
    assigned_ip: Ipv4Addr,
    tunnel: Tunn,
    handshake_complete: bool,
}

impl Client {
    /// Create one client tunnel. The advertised NodeKey is derived from
    /// `wg_secret`, so it always matches the WireGuard static public key.
    pub fn new(
        endpoint: SocketAddr,
        wg_secret: [u8; 32],
        hub_wg_public: [u8; 32],
        assigned_ip: Ipv4Addr,
        psk: [u8; 32],
    ) -> Result<Self, Error> {
        if endpoint.port() != WIREGUARD_PORT {
            return Err(Error::InvalidEndpoint);
        }
        Self::from_signed_mapping(endpoint, wg_secret, hub_wg_public, assigned_ip, psk)
    }

    /// X-Wing lease issuer may attest a translated public port. Static
    /// bootstrap addresses still require the fixed WireGuard listening port.
    pub fn from_signed_mapping(
        endpoint: SocketAddr,
        wg_secret: [u8; 32],
        hub_wg_public: [u8; 32],
        assigned_ip: Ipv4Addr,
        psk: [u8; 32],
    ) -> Result<Self, Error> {
        if (endpoint.port() != WIREGUARD_PORT && !control_proto::punch::permitted(endpoint))
            || psk == [0; 32]
        {
            return Err(Error::InvalidEndpoint);
        }
        if !is_client_ip(assigned_ip.octets()) {
            return Err(Error::InvalidAssignedIp);
        }

        let secret = StaticSecret::from(wg_secret);
        let node_key = PublicKey::from(&secret).to_bytes();
        let tunnel = Tunn::new(
            secret,
            PublicKey::from(hub_wg_public),
            Some(psk),
            None,
            next_index(),
            None,
        );

        Ok(Self {
            endpoint,
            node_key,
            assigned_ip,
            tunnel,
            handshake_complete: false,
        })
    }

    pub fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }

    pub fn node_key(&self) -> &[u8; 32] {
        &self.node_key
    }

    pub fn assigned_ip(&self) -> Ipv4Addr {
        self.assigned_ip
    }

    pub fn handshake_complete(&self) -> bool {
        self.handshake_complete
    }

    /// Run only while the application is doing work. This advances the
    /// key lifetime and the rate limiter even after a long idle interval.
    pub fn service_timers(&mut self) -> Result<Option<Datagram>, Error> {
        let mut output = [0u8; MIN_WIREGUARD_BUFFER];
        match self.tunnel.update_timers(&mut output) {
            TunnResult::Done => Ok(None),
            TunnResult::WriteToNetwork(bytes) => Ok(Some(Datagram {
                endpoint: self.endpoint,
                bytes: bytes.to_vec(),
            })),
            TunnResult::Err(boringtun::noise::errors::WireGuardError::ConnectionExpired) => {
                self.handshake_complete = false;
                Ok(None)
            }
            _ => Err(Error::WireGuard),
        }
    }

    /// Start an authenticated WireGuard handshake. The returned bytes are
    /// for the caller's UDP socket; this method performs no network I/O.
    pub fn begin_handshake(&mut self) -> Result<Datagram, Error> {
        let mut output = vec![0u8; MIN_WIREGUARD_BUFFER];
        match self.tunnel.format_handshake_initiation(&mut output, true) {
            TunnResult::WriteToNetwork(packet) => {
                // This can also be a rekey on an established socket. Only an
                // authenticated response to this initiation may finish it.
                self.handshake_complete = false;
                Ok(Datagram {
                    endpoint: self.endpoint,
                    bytes: packet.to_vec(),
                })
            }
            TunnResult::Err(_) => Err(Error::WireGuard),
            _ => Err(Error::OutputBuffer),
        }
    }

    /// Encapsulate a client IPv4 packet after checking it is from this
    /// assigned address and is destined only for the hub's 100.64.0.1/32.
    pub fn send_ipv4(&mut self, packet: &[u8], peers: &[Peer]) -> Result<Datagram, Error> {
        if !self.handshake_complete {
            return Err(Error::HandshakeNotComplete);
        }
        let (source, destination) = ipv4_addresses(packet)?;
        if source != self.assigned_ip.octets()
            || !allows_hub_traffic(peers, &self.node_key, source, destination)
        {
            return Err(Error::PeerNotActive);
        }

        let mut output =
            vec![0u8; (packet.len() + MAX_WIREGUARD_OVERHEAD).max(MIN_WIREGUARD_BUFFER)];
        match self.tunnel.encapsulate(packet, &mut output) {
            TunnResult::WriteToNetwork(datagram) => Ok(Datagram {
                endpoint: self.endpoint,
                bytes: datagram.to_vec(),
            }),
            TunnResult::Err(_) => Err(Error::WireGuard),
            _ => Err(Error::OutputBuffer),
        }
    }

    /// Authenticate and process a datagram received from the configured
    /// endpoint. Plaintext is returned only when the active peer table permits
    /// this device-to-hub flow.
    pub fn receive_datagram(
        &mut self,
        from: SocketAddr,
        datagram: &[u8],
        peers: &[Peer],
    ) -> Result<Action, Error> {
        if from != self.endpoint {
            return Err(Error::WrongEndpoint);
        }
        if datagram.len() > MAX_IPV4_PACKET {
            return Err(Error::WireGuard);
        }

        let is_handshake_response = matches!(
            Tunn::parse_incoming_packet(datagram),
            Ok(Packet::HandshakeResponse(_))
        );
        let mut output = vec![0u8; MAX_IPV4_PACKET];
        match self
            .tunnel
            .decapsulate(Some(from.ip()), datagram, &mut output)
        {
            TunnResult::WriteToNetwork(packet) => {
                // Under load BoringTun may answer even a response with a
                // cookie challenge. Only a verified Noise response yields
                // an encrypted confirmation (transport data, type 4).
                if is_handshake_response
                    && matches!(
                        Tunn::parse_incoming_packet(packet),
                        Ok(Packet::PacketData(_))
                    )
                {
                    self.handshake_complete = true;
                }
                Ok(Action::SendToNetwork(Datagram {
                    endpoint: self.endpoint,
                    bytes: packet.to_vec(),
                }))
            }
            TunnResult::WriteToTunnelV4(packet, source) => {
                let (actual_source, destination) = ipv4_addresses(packet)?;
                if actual_source != source.octets()
                    || destination != self.assigned_ip.octets()
                    || !allows_hub_traffic(peers, &self.node_key, actual_source, destination)
                {
                    return Err(Error::PeerNotActive);
                }
                Ok(Action::DeliverIpv4(packet.to_vec()))
            }
            TunnResult::WriteToTunnelV6(_, _) => Err(Error::Ipv6Unsupported),
            TunnResult::Done => Ok(Action::Done),
            TunnResult::Err(_) => Err(Error::WireGuard),
        }
    }
}

fn next_index() -> u32 {
    let index = NEXT_INDEX.fetch_add(1, Ordering::Relaxed) & 0x00ff_ffff;
    if index == 0 { 1 } else { index }
}

fn is_client_ip(ip: [u8; 4]) -> bool {
    ip[0] == HUB_IP[0] && ip[1] == HUB_IP[1] && ip[2] == HUB_IP[2] && (2..=254).contains(&ip[3])
}

fn ipv4_addresses(packet: &[u8]) -> Result<([u8; 4], [u8; 4]), Error> {
    if packet.len() < 20 || packet[0] >> 4 != 4 {
        return Err(Error::InvalidIpv4);
    }
    let header_len = usize::from(packet[0] & 0x0f) * 4;
    let total_len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    if header_len < 20 || header_len > packet.len() || total_len != packet.len() {
        return Err(Error::InvalidIpv4);
    }
    let source = packet[12..16].try_into().map_err(|_| Error::InvalidIpv4)?;
    let destination = packet[16..20].try_into().map_err(|_| Error::InvalidIpv4)?;
    Ok((source, destination))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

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

    fn client_and_hub() -> (Client, Tunn, Vec<Peer>) {
        let client_secret = [0x31; 32];
        let hub_secret = [0x72; 32];
        let hub_static = StaticSecret::from(hub_secret);
        let hub_public = PublicKey::from(&hub_static).to_bytes();
        let endpoint = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), WIREGUARD_PORT);
        let client = Client::new(
            endpoint,
            client_secret,
            hub_public,
            Ipv4Addr::new(100, 64, 0, 2),
            [8; 32],
        )
        .unwrap();
        let client_static = StaticSecret::from(client_secret);
        let hub = Tunn::new(
            hub_static,
            PublicKey::from(&client_static),
            Some([8; 32]),
            None,
            37,
            None,
        );
        let peers = vec![Peer {
            key: *client.node_key(),
            ip: client.assigned_ip().octets(),
        }];
        (client, hub, peers)
    }

    #[test]
    fn wireguard_handshake_and_hub_only_ipv4_round_trip() {
        let (mut client, mut hub, peers) = client_and_hub();
        let endpoint = client.endpoint();
        let client_ip = endpoint.ip();

        let init = client.begin_handshake().unwrap();
        assert_eq!(init.endpoint, endpoint);
        assert_eq!(init.bytes.len(), 148);
        let mut hub_buffer = vec![0u8; MAX_IPV4_PACKET + MAX_WIREGUARD_OVERHEAD];
        let response = match hub.decapsulate(Some(client_ip), &init.bytes, &mut hub_buffer) {
            TunnResult::WriteToNetwork(packet) => packet.to_vec(),
            _ => panic!("hub did not answer WireGuard handshake"),
        };
        let keepalive = match client
            .receive_datagram(endpoint, &response, &peers)
            .unwrap()
        {
            Action::SendToNetwork(datagram) => datagram,
            _ => panic!("client did not complete handshake"),
        };
        assert!(client.handshake_complete());
        assert!(matches!(
            hub.decapsulate(Some(client_ip), &keepalive.bytes, &mut hub_buffer),
            TunnResult::Done
        ));

        let request = ipv4([100, 64, 0, 2], HUB_IP, b"request");
        let outbound = client.send_ipv4(&request, &peers).unwrap();
        match hub.decapsulate(Some(client_ip), &outbound.bytes, &mut hub_buffer) {
            TunnResult::WriteToTunnelV4(packet, source) => {
                assert_eq!(source, Ipv4Addr::new(100, 64, 0, 2));
                assert_eq!(packet, request);
            }
            _ => panic!("hub did not receive client IPv4 packet"),
        }

        let reply = ipv4(HUB_IP, [100, 64, 0, 2], b"reply");
        let mut hub_packet = vec![0u8; reply.len() + MAX_WIREGUARD_OVERHEAD];
        let encrypted_reply = match hub.encapsulate(&reply, &mut hub_packet) {
            TunnResult::WriteToNetwork(packet) => packet.to_vec(),
            _ => panic!("hub did not encapsulate response"),
        };
        assert_eq!(
            client
                .receive_datagram(endpoint, &encrypted_reply, &peers)
                .unwrap(),
            Action::DeliverIpv4(reply)
        );
    }

    #[test]
    fn rekey_requires_a_fresh_authenticated_response() {
        let (mut client, mut hub, peers) = client_and_hub();
        let endpoint = client.endpoint();
        let mut buf = vec![0u8; MAX_IPV4_PACKET + MAX_WIREGUARD_OVERHEAD];
        let mut previous: Option<Vec<u8>> = None;
        for _ in 0..2 {
            let init = client.begin_handshake().unwrap();
            assert!(!client.handshake_complete());
            assert_eq!(endpoint, init.endpoint);
            if let Some(ref replay) = previous {
                assert!(client.receive_datagram(endpoint, replay, &peers).is_err());
                assert!(!client.handshake_complete());
            }
            let response = match hub.decapsulate(Some(endpoint.ip()), &init.bytes, &mut buf) {
                TunnResult::WriteToNetwork(bytes) => bytes.to_vec(),
                _ => panic!("hub did not answer the initiation"),
            };
            let confirmation = match client
                .receive_datagram(endpoint, &response, &peers)
                .unwrap()
            {
                Action::SendToNetwork(d) => d,
                _ => panic!("missing key confirmation"),
            };
            assert!(client.handshake_complete());
            assert!(matches!(
                hub.decapsulate(Some(endpoint.ip()), &confirmation.bytes, &mut buf),
                TunnResult::Done
            ));
            previous = Some(response);
        }
    }

    #[test]
    fn backlog_cookie_does_not_complete_a_refresh() {
        let (mut client, mut hub, peers) = client_and_hub();
        let endpoint = client.endpoint();
        let mut buf = [0; 2048];
        let init = client.begin_handshake().unwrap();
        let TunnResult::WriteToNetwork(resp) =
            hub.decapsulate(Some(endpoint.ip()), &init.bytes, &mut buf)
        else {
            panic!()
        };
        let Action::SendToNetwork(confirm) =
            client.receive_datagram(endpoint, resp, &peers).unwrap()
        else {
            panic!()
        };
        let _ = hub.decapsulate(Some(endpoint.ip()), &confirm.bytes, &mut buf);
        assert!(client.handshake_complete());

        // While Android was idle, the hub started several handshakes.
        // Deliver them only after the client initiates its own refresh.
        let mut queued = Vec::new();
        for _ in 0..12 {
            let TunnResult::WriteToNetwork(p) = hub.format_handshake_initiation(&mut buf, true)
            else {
                panic!()
            };
            queued.push(p.to_vec());
        }
        let init = client.begin_handshake().unwrap();
        let TunnResult::WriteToNetwork(resp) =
            hub.decapsulate(Some(endpoint.ip()), &init.bytes, &mut buf)
        else {
            panic!()
        };
        for pending in queued {
            let _ = client.receive_datagram(endpoint, &pending, &peers);
        }
        let Action::SendToNetwork(out) = client.receive_datagram(endpoint, resp, &peers).unwrap()
        else {
            panic!()
        };
        assert!(matches!(
            Tunn::parse_incoming_packet(&out.bytes),
            Ok(Packet::PacketCookieReply(_))
        ));
        assert!(!client.handshake_complete());
        assert_eq!(
            client.send_ipv4(&ipv4(peers[0].ip, HUB_IP, b"probe"), &peers),
            Err(Error::HandshakeNotComplete)
        );
    }

    #[test]
    fn rejects_unregistered_and_client_to_client_flows() {
        let (mut client, mut hub, peers) = client_and_hub();
        let endpoint = client.endpoint();
        let init = client.begin_handshake().unwrap();
        let mut buf = vec![0u8; MAX_IPV4_PACKET + MAX_WIREGUARD_OVERHEAD];
        let response = match hub.decapsulate(Some(endpoint.ip()), &init.bytes, &mut buf) {
            TunnResult::WriteToNetwork(packet) => packet.to_vec(),
            _ => panic!("no WireGuard response"),
        };
        let keepalive = match client
            .receive_datagram(endpoint, &response, &peers)
            .unwrap()
        {
            Action::SendToNetwork(datagram) => datagram,
            _ => panic!("no handshake keepalive"),
        };
        let _ = hub.decapsulate(Some(endpoint.ip()), &keepalive.bytes, &mut buf);

        let client_to_client = ipv4([100, 64, 0, 2], [100, 64, 0, 3], b"blocked");
        assert_eq!(
            client.send_ipv4(&client_to_client, &peers),
            Err(Error::PeerNotActive)
        );
        let to_hub = ipv4([100, 64, 0, 2], HUB_IP, b"blocked");
        assert_eq!(client.send_ipv4(&to_hub, &[]), Err(Error::PeerNotActive));
        assert_eq!(
            client.receive_datagram(
                SocketAddr::new(endpoint.ip(), WIREGUARD_PORT + 1),
                &[],
                &peers,
            ),
            Err(Error::WrongEndpoint)
        );
    }
}
