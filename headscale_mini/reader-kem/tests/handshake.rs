//! End-to-end protocol binding checks with synthetic identities and no network.
#![forbid(unsafe_code)]
use control_proto::{EndpointLease, Key, MAX_FRAME, RegisterRequest, public};
use reader_kem::{Offer, Session, VerifiedOffer};

const SIGNER: Key = [1; 32];
const AUTHORITY: Key = [2; 32];
const ROOT: Key = [3; 32];
const DEVICE: Key = [4; 32];

fn request() -> RegisterRequest {
    RegisterRequest {
        machine: public(&SIGNER),
        node: [5; 32],
        hub: [6; 32],
        nonce: [0; 32],
        invite: Some([7; 32]),
    }
}

fn exchange() -> (Offer, Vec<u8>) {
    let (client, signed) = Offer::start(request(), &SIGNER).unwrap();
    assert!(signed.len() <= MAX_FRAME);
    let server = VerifiedOffer::parse(&signed).unwrap();
    let r = server.request();
    let lease = EndpointLease {
        machine: r.machine,
        node: r.node,
        hub: r.hub,
        nonce: r.nonce,
        assigned: [100, 64, 0, 2],
        endpoint: "192.0.2.5:51820".parse().unwrap(),
        issued: 100,
        expires: 400,
    };
    let reply = server.respond(lease, &AUTHORITY, &ROOT).unwrap();
    assert!(reply.len() <= MAX_FRAME);
    (client, reply)
}

#[test]
fn key_substitution_and_cross_session_replies_fail() {
    let (_, mut wire) = Offer::start(request(), &SIGNER).unwrap();
    *wire.last_mut().unwrap() ^= 1;
    assert!(VerifiedOffer::parse(&wire).is_err());
    let (first, _) = exchange();
    let (_, other_reply) = exchange();
    assert!(
        first
            .finish(&other_reply, &public(&AUTHORITY), request(), 110)
            .is_err()
    );
}

#[test]
fn authenticated_lease_ciphertext_nonce_and_tag_are_bound() {
    for offset in [0, 71, 72, 103, 1191] {
        let (client, mut reply) = exchange();
        let index = reply.len() - 1 - offset;
        reply[index] ^= 1;
        assert!(
            client
                .finish(&reply, &public(&AUTHORITY), request(), 110)
                .is_err()
        );
    }
    let (client, mut reply) = exchange();
    reply[0] ^= 1;
    assert!(
        client
            .finish(&reply, &public(&AUTHORITY), request(), 110)
            .is_err()
    );
}

#[test]
fn device_cache_rejects_stale_substituted_and_corrupt_data() {
    let pin = public(&AUTHORITY);
    let (client, reply) = exchange();
    let session = client.finish(&reply, &pin, request(), 110).unwrap();
    let wire = session.cache(&DEVICE).unwrap();
    let mut saved = request();
    saved.invite = None;
    let loaded = Session::restore(&wire, &pin, &DEVICE, saved, 399).unwrap();
    let expected = control_proto::peer_wire::device_psk(&ROOT, &saved.hub, &saved.node).unwrap();
    assert!(*loaded.psk == expected);
    assert!(Session::restore(&wire, &pin, &DEVICE, saved, 400).is_err());
    assert!(Session::restore(&wire, &pin, &[8; 32], saved, 120).is_err());
    assert!(Session::restore(&wire, &public(&SIGNER), &DEVICE, saved, 120).is_err());
    for index in [0, wire.len() - 72, wire.len() - 1] {
        let mut bad = wire.clone();
        bad[index] ^= 1;
        assert!(Session::restore(&bad, &pin, &DEVICE, saved, 120).is_err());
    }
}
