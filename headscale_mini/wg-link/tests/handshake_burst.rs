//! Exercise the real BoringTun handshake budget with no network or site keys.
#![forbid(unsafe_code)]

use std::net::{Ipv4Addr, SocketAddr};

use boringtun::{
    noise::{Packet, Tunn},
    x25519::{PublicKey, StaticSecret},
};
use peer_wire::Peer;
use wg_link::{Action, Client, hub::Hub};

#[test]
#[ignore = "run on an idle host so all 11 requests fit in one real rate window"]
fn eleven_readers_share_one_handshake_budget() {
    let endpoint = SocketAddr::from(([192, 0, 2, 1], 51820));
    let root = [9; 32];
    let secret = [109; 32];
    let public = PublicKey::from(&StaticSecret::from(secret)).to_bytes();
    let mut peers = Vec::new();
    let mut ready = Vec::new();
    for n in 2..=12 {
        let mut device = [31; 32];
        device[7] = n;
        let key = PublicKey::from(&StaticSecret::from(device)).to_bytes();
        let ip = Ipv4Addr::new(100, 64, 0, n);
        let psk = peer_wire::device_psk(&root, &public, &key).unwrap();
        let mut client = Client::new(endpoint, device, public, ip, psk).unwrap();
        let init = client.begin_handshake().unwrap();
        let from = SocketAddr::from(([198, 51, 100, n], 49100));
        peers.push(Peer {
            key,
            ip: ip.octets(),
        });
        ready.push((client, init, from));
    }

    // Start the limiter after generating the keys and all initial packets.
    let mut hub = Hub::new(secret, root).unwrap();
    for (i, (mut client, init, from)) in ready.into_iter().enumerate() {
        let Action::SendToNetwork(mut reply) =
            hub.receive_datagram(from, &init.bytes, &peers).unwrap()
        else {
            panic!("missing reply to reader {}", i + 1);
        };
        assert_eq!(reply.endpoint, from);
        if i == 10 {
            assert_eq!(hub.active_peer_count(), 10);
            assert!(matches!(
                Tunn::parse_incoming_packet(&reply.bytes),
                Ok(Packet::PacketCookieReply(_))
            ));
            assert_eq!(
                client.receive_datagram(endpoint, &reply.bytes, &peers),
                Ok(Action::Done)
            );
            assert!(!client.handshake_complete());
            let retry = client.begin_handshake().unwrap();
            let Action::SendToNetwork(response) =
                hub.receive_datagram(from, &retry.bytes, &peers).unwrap()
            else {
                panic!("missing reply to cookie retry");
            };
            reply = response;
        }
        assert_eq!(reply.endpoint, from);
        assert!(
            matches!(
                Tunn::parse_incoming_packet(&reply.bytes),
                Ok(Packet::HandshakeResponse(_))
            ),
            "unexpected challenge for reader {}",
            i + 1
        );
        let Action::SendToNetwork(confirm) = client
            .receive_datagram(endpoint, &reply.bytes, &peers)
            .unwrap()
        else {
            panic!("missing key confirmation");
        };
        assert!(client.handshake_complete());
        assert_eq!(
            hub.receive_datagram(from, &confirm.bytes, &peers),
            Ok(Action::Done)
        );
    }
    assert_eq!(hub.active_peer_count(), 11);
}
