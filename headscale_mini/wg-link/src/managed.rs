//! One socket for signed control packets and WireGuard. A management packet
//! must come from the configured private bridge address and carry a valid pin.
use crate::{Action, Datagram, Error, hub::Hub};
use control_proto::{
    Key, Message,
    punch::{PUNCH, Paths, Receipt},
    update::{HELLO, RENEW, Receiver, UPDATE},
};
use peer_wire::{MAX_DATAGRAM, Peer};
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

pub struct ManagedHub {
    hub: Hub,
    broker_ip: IpAddr,
    signing_seed: Key,
    receiver: Receiver,
    peers: Vec<Peer>,
    deadline: Option<Instant>,
    observed: Paths,
    // Keep a bounded replay window. Duplicates get a private ACK only.
    punches: Vec<(Key, Key, u64, Instant)>,
}
impl ManagedHub {
    pub fn new(
        hub: Hub,
        broker_ip: IpAddr,
        broker_pin: Key,
        signing_seed: Key,
        boot: Key,
    ) -> Result<Self, Error> {
        if !matches!(broker_ip, IpAddr::V4(ip) if ip.is_private() || ip.is_loopback())
            || signing_seed == [0; 32]
            || control_proto::public(&signing_seed) == broker_pin
        {
            return Err(Error::InvalidEndpoint);
        }
        let receiver = Receiver::new(broker_pin, hub.public_key(), boot)
            .map_err(|_| Error::InvalidPeerTable)?;
        Ok(Self {
            hub,
            broker_ip,
            signing_seed,
            receiver,
            peers: vec![],
            deadline: None,
            observed: Paths::default(),
            punches: Vec::new(),
        })
    }
    pub fn set_observed(&mut self, paths: Paths) {
        if paths.valid() {
            self.observed = paths;
        }
    }
    pub fn sequence(&self) -> u64 {
        self.receiver.sequence()
    }
    pub fn peers(&self) -> &[Peer] {
        if self.authorized() { &self.peers } else { &[] }
    }
    pub fn authorized(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() < d)
    }
    fn arm(&mut self, now: u64) {
        let seconds = self.receiver.valid_until().saturating_sub(now);
        self.deadline = Instant::now().checked_add(Duration::from_secs(seconds));
    }
    fn expire(&mut self, now: u64) {
        if self.deadline.is_some() && (!self.authorized() || now >= self.receiver.valid_until()) {
            self.hub.clear();
            self.deadline = None;
        }
    }
    pub fn service(&mut self, now: u64, send: impl FnMut(Datagram)) {
        self.expire(now);
        if self.authorized() {
            self.hub.service(send);
        }
    }
    pub fn send_ipv4(&mut self, packet: &[u8]) -> Result<Datagram, Error> {
        if !self.authorized() {
            return Err(Error::PeerNotActive);
        }
        self.hub.send_installed(packet, &self.peers)
    }
    pub fn receive(
        &mut self,
        from: SocketAddr,
        frame: &[u8],
        now: u64,
        mut send: impl FnMut(Datagram),
    ) -> Result<Option<Vec<u8>>, Error> {
        self.expire(now);
        if !frame.starts_with(b"PRC1") {
            if !self.authorized() || self.peers.is_empty() {
                return Err(Error::PeerNotActive);
            }
            match self.hub.receive_installed(from, frame, &self.peers)? {
                Action::SendToNetwork(d) => send(d),
                Action::DeliverIpv4(ip) => return Ok(Some(ip)),
                Action::Done => {}
            }
            return Ok(None);
        }
        if from.ip() != self.broker_ip || frame.len() > MAX_DATAGRAM {
            return Err(Error::WrongEndpoint);
        }
        match frame.get(4).copied() {
            Some(HELLO) => {
                let bytes = self
                    .receiver
                    .status(frame, &self.signing_seed, now)
                    .map_err(|_| Error::InvalidPeerTable)?;
                send(Datagram {
                    endpoint: from,
                    bytes,
                });
            }
            Some(PUNCH) if self.authorized() => {
                let p = self
                    .receiver
                    .ticket(frame, now)
                    .map_err(|_| Error::InvalidPeerTable)?;
                if !self.peers.iter().any(|peer| peer.key == p.node) {
                    return Err(Error::PeerNotActive);
                }
                self.punches.retain(|(_, _, expires, _)| *expires > now);
                if !self
                    .punches
                    .iter()
                    .any(|(node, nonce, _, _)| *node == p.node && *nonce == p.claim.nonce)
                {
                    // At most two 148-byte initiations per ticket, one ticket
                    // per device every two seconds, no user-supplied payload.
                    if self.punches.len() >= 1024
                        || self.punches.iter().any(|(node, _, _, t)| {
                            *node == p.node && t.elapsed() < Duration::from_secs(2)
                        })
                    {
                        return Err(Error::InvalidPeerTable);
                    }
                    self.hub
                        .punch(p.node, &self.peers, p.claim.paths, &mut send)?;
                    self.punches
                        .push((p.node, p.claim.nonce, p.claim.expires, Instant::now()));
                }
                let ack = Receipt {
                    hub: p.hub,
                    boot: p.boot,
                    seq: p.seq,
                    node: p.node,
                    nonce: p.claim.nonce,
                    paths: self.observed,
                };
                let bytes = ack
                    .sign(&self.signing_seed)
                    .map_err(|_| Error::InvalidPeerTable)?;
                send(Datagram {
                    endpoint: from,
                    bytes,
                });
            }
            Some(RENEW) => {
                self.receiver
                    .renew(frame, now, &self.peers)
                    .map_err(|_| Error::InvalidPeerTable)?;
                self.arm(now);
            }
            Some(UPDATE) => {
                let installed = self
                    .receiver
                    .accept(frame, now, |entries| {
                        let next: Vec<_> = entries.iter().map(|e| e.peer).collect();
                        let probes = self
                            .hub
                            .install(&next, entries)
                            .map_err(|_| control_proto::Error::Identity)?;
                        self.peers = next;
                        for packet in probes {
                            send(packet);
                        }
                        Ok(())
                    })
                    .map_err(|_| Error::InvalidPeerTable)?;
                if installed {
                    self.arm(now);
                }
            }
            _ => return Err(Error::InvalidPeerTable),
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use control_proto::{
        Message, public,
        punch::{Claim, Punch, RECEIPT, Receipt},
        update::{Entry, Hello, HubStatus, pages},
    };

    fn punch_setup(boot: Key) -> (ManagedHub, SocketAddr, Key, Key, Key, Peer) {
        let broker = [6; 32];
        let signer = [11; 32];
        let hub = Hub::new([2; 32], [9; 32]).unwrap();
        let hub_key = hub.public_key();
        let broker_addr: SocketAddr = "10.30.0.1:9001".parse().unwrap();
        let managed =
            ManagedHub::new(hub, broker_addr.ip(), public(&broker), signer, boot).unwrap();
        let peer = Peer {
            key: Hub::new([7; 32], [9; 32]).unwrap().public_key(),
            ip: [100, 64, 0, 2],
        };
        (managed, broker_addr, broker, signer, hub_key, peer)
    }

    // Keep each signed field visible where individual values are tampered with.
    #[allow(clippy::too_many_arguments)]
    fn ticket(
        broker: &Key,
        hub: Key,
        boot: Key,
        seq: u64,
        node: Key,
        nonce: Key,
        expires: u64,
        paths: Paths,
    ) -> Vec<u8> {
        Punch {
            hub,
            boot,
            seq,
            node,
            claim: Claim {
                nonce,
                expires,
                paths,
            },
        }
        .sign(broker)
        .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn install(
        managed: &mut ManagedHub,
        broker: &Key,
        hub: Key,
        boot: Key,
        seq: u64,
        expires: u64,
        entries: &[Entry],
        broker_addr: SocketAddr,
        now: u64,
    ) {
        for frame in pages(broker, hub, boot, seq, expires, entries).unwrap() {
            managed
                .receive(broker_addr, &frame, now, |_| {
                    panic!("unexpected endpoint probe")
                })
                .unwrap();
        }
    }

    fn ipv4(source: [u8; 4], destination: [u8; 4]) -> Vec<u8> {
        let mut packet = vec![0u8; 20];
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&20u16.to_be_bytes());
        packet[8] = 64;
        packet[9] = 17;
        packet[12..16].copy_from_slice(&source);
        packet[16..20].copy_from_slice(&destination);
        packet
    }
    #[test]
    fn pinned_origin_probe_revoke_and_restart() {
        let broker = [6; 32];
        let boot = [9; 32];
        let signer = [11; 32];
        let addr: SocketAddr = "10.30.0.1:9001".parse().unwrap();
        let hub = Hub::new([2; 32], [9; 32]).unwrap().public_key();
        let create = |boot| {
            ManagedHub::new(
                Hub::new([2; 32], [9; 32]).unwrap(),
                addr.ip(),
                public(&broker),
                signer,
                boot,
            )
            .unwrap()
        };
        let mut m = create(boot);
        let hello = Hello {
            hub,
            nonce: [8; 32],
            expires_unix: 400,
        }
        .sign(&broker)
        .unwrap();
        m.receive(addr, &hello, 100, |d| {
            assert!(HubStatus::verify(&d.bytes, &public(&broker)).is_err());
            let reply = HubStatus::verify(&d.bytes, &public(&signer)).unwrap();
            assert!(reply.boot == boot && reply.nonce == [8; 32] && reply.seq == 0);
        })
        .unwrap();
        let ep: SocketAddr = "198.51.100.2:50001".parse().unwrap();
        let e = Entry {
            peer: Peer {
                ip: [100, 64, 0, 2],
                key: Hub::new([7; 32], [9; 32]).unwrap().public_key(),
            },
            client_endpoint: Some(ep),
        };
        let update = pages(&broker, hub, boot, 3, 400, &[e]).unwrap().remove(0);
        assert!(m.receive(ep, &update, 101, |_| panic!()).is_err());
        let mut packets = vec![];
        m.receive(addr, &update, 101, |d| packets.push(d)).unwrap();
        assert_eq!(packets.len(), 1);
        assert!(packets[0].endpoint == ep && packets[0].bytes.len() == 148);
        assert_eq!(m.hub.active_peer_count(), 1);
        assert!(m.receive(addr, &update, 101, |_| panic!()).is_err());
        use control_proto::update::{Renewal, table_id};
        let lease = Renewal {
            hub,
            boot,
            seq: 3,
            table: table_id(&[e.peer]),
            expires_unix: 550,
        };
        let signed = lease.sign(&broker).unwrap();
        m.receive(addr, &signed, 250, |_| panic!()).unwrap();
        assert!(m.receive(addr, &signed, 252, |_| panic!()).is_err());
        m.service(401, |_| panic!());
        assert_eq!(m.peers().len(), 1);
        let wrong = Renewal {
            table: table_id(&[]),
            expires_unix: 600,
            ..lease
        };
        assert!(
            m.receive(addr, &wrong.sign(&broker).unwrap(), 410, |_| panic!())
                .is_err()
        );
        m.service(550, |_| panic!());
        assert!(!m.authorized() && m.peers().is_empty() && m.hub.active_peer_count() == 0);
        assert!(m.send_ipv4(&[0; 32]).is_err());
        assert!(m.receive(addr, &signed, 551, |_| panic!()).is_err());
        let reauth = Renewal {
            table: table_id(&[e.peer]),
            expires_unix: 751,
            ..wrong
        };
        let reauth = reauth.sign(&broker).unwrap();
        m.receive(addr, &reauth, 552, |_| panic!()).unwrap();
        assert!(m.authorized() && m.peers().len() == 1 && m.hub.active_peer_count() == 0);
        let clear = pages(&broker, hub, boot, 4, 800, &[]).unwrap();
        m.receive(addr, &clear[0], 555, |_| panic!()).unwrap();
        assert!(m.receive(addr, &reauth, 556, |_| panic!()).is_err());
        assert!(m.peers().is_empty() && m.hub.active_peer_count() == 0);
        assert!(
            create([4; 32])
                .receive(addr, &update, 101, |_| panic!())
                .is_err()
        );
    }

    #[test]
    fn signed_punch_is_pinned_dual_stack_replay_safe_and_rate_limited() {
        let boot = [9; 32];
        let (mut managed, broker_addr, broker, signer, hub_key, peer) = punch_setup(boot);
        let mut paths = Paths::default();
        paths.add("[2001:db8::7]:45321".parse().unwrap()).unwrap();
        paths.add("198.51.100.42:45234".parse().unwrap()).unwrap();
        let mut observed = Paths::default();
        observed.add("192.0.2.44:34678".parse().unwrap()).unwrap();
        managed.set_observed(observed);
        let entry = Entry {
            peer,
            client_endpoint: None,
        };
        let valid = ticket(&broker, hub_key, boot, 1, peer.key, [31; 32], 120, paths);

        // A correctly signed punch has no authority until its peer generation
        // has been installed and armed on this boot.
        let mut sent = Vec::new();
        assert_eq!(
            managed.receive(broker_addr, &valid, 101, |d| sent.push(d)),
            Err(Error::InvalidPeerTable)
        );
        assert!(sent.is_empty());
        assert_eq!(managed.sequence(), 0);
        install(
            &mut managed,
            &broker,
            hub_key,
            boot,
            1,
            400,
            &[entry],
            broker_addr,
            101,
        );
        assert!(managed.authorized());
        assert!(managed.peers() == [peer]);

        // The configured private bridge address and broker signing pin are
        // both enforced before any initiation or receipt is emitted.
        let wrong_origin: SocketAddr = "10.30.0.2:9001".parse().unwrap();
        assert_eq!(
            managed.receive(wrong_origin, &valid, 102, |d| sent.push(d)),
            Err(Error::WrongEndpoint)
        );
        let other_broker = [44; 32];
        let wrong_pin = ticket(
            &other_broker,
            hub_key,
            boot,
            1,
            peer.key,
            [32; 32],
            120,
            paths,
        );
        assert_eq!(
            managed.receive(broker_addr, &wrong_pin, 102, |d| sent.push(d)),
            Err(Error::InvalidPeerTable)
        );
        let wrong_boot = ticket(
            &broker, hub_key, [10; 32], 1, peer.key, [33; 32], 120, paths,
        );
        assert_eq!(
            managed.receive(broker_addr, &wrong_boot, 102, |d| sent.push(d)),
            Err(Error::InvalidPeerTable)
        );
        let expired_claim = ticket(&broker, hub_key, boot, 1, peer.key, [34; 32], 102, paths);
        assert_eq!(
            managed.receive(broker_addr, &expired_claim, 102, |d| sent.push(d)),
            Err(Error::InvalidPeerTable)
        );
        assert!(sent.is_empty());

        managed
            .receive(broker_addr, &valid, 103, |d| sent.push(d))
            .unwrap();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].endpoint, SocketAddr::V6(paths.v6.unwrap()));
        assert_eq!(sent[1].endpoint, SocketAddr::V4(paths.v4.unwrap()));
        assert_eq!(sent[0].bytes.len(), 148);
        assert_eq!(sent[1].bytes.len(), 148);
        assert_eq!(sent[0].bytes, sent[1].bytes);
        let receipt_datagram = &sent[2];
        assert_eq!(receipt_datagram.endpoint, broker_addr);
        assert_eq!(receipt_datagram.bytes.get(4), Some(&RECEIPT));
        assert!(Receipt::verify(&receipt_datagram.bytes, &public(&broker)).is_err());
        let receipt = Receipt::verify(&receipt_datagram.bytes, &public(&signer)).unwrap();
        assert_eq!(receipt.hub, hub_key);
        assert_eq!(receipt.boot, boot);
        assert_eq!(receipt.seq, 1);
        assert_eq!(receipt.node, peer.key);
        assert_eq!(receipt.nonce, [31; 32]);
        assert_eq!(receipt.paths, observed);

        // Sending a punch only transmits initiation packets. It does not set
        // a WireGuard endpoint; a forged datagram from a candidate path also
        // cannot hijack the endpoint before an authenticated handshake.
        let hub_to_peer = ipv4([100, 64, 0, 1], peer.ip);
        assert_eq!(managed.send_ipv4(&hub_to_peer), Err(Error::NoEndpoint));
        let candidate = SocketAddr::V4(paths.v4.unwrap());
        assert!(
            managed
                .receive(candidate, &[0; 148], 103, |_| panic!("invalid packet sent"))
                .is_err()
        );
        assert_eq!(managed.send_ipv4(&hub_to_peer), Err(Error::NoEndpoint));

        // Replaying the same ticket is idempotent: it returns a fresh receipt
        // but never emits more endpoint initiations.
        for _ in 0..3 {
            let before = sent.len();
            managed
                .receive(broker_addr, &valid, 104, |d| sent.push(d))
                .unwrap();
            assert_eq!(sent.len(), before + 1);
            assert_eq!(sent.last().unwrap().endpoint, broker_addr);
            let replay_receipt =
                Receipt::verify(&sent.last().unwrap().bytes, &public(&signer)).unwrap();
            assert_eq!(replay_receipt.nonce, [31; 32]);
        }
        assert_eq!(sent.iter().filter(|d| d.bytes.len() == 148).count(), 2);

        // A new nonce cannot force another initiation immediately. Once the
        // two-second per-device cooldown elapses, that new ticket still emits
        // at most one initiation per advertised address family.
        let next_ticket = ticket(&broker, hub_key, boot, 1, peer.key, [35; 32], 125, paths);
        let before_reinit = sent.len();
        assert_eq!(
            managed.receive(broker_addr, &next_ticket, 105, |d| sent.push(d)),
            Err(Error::InvalidPeerTable)
        );
        assert_eq!(sent.len(), before_reinit);
        managed.punches[0].3 = Instant::now().checked_sub(Duration::from_secs(3)).unwrap();
        managed
            .receive(broker_addr, &next_ticket, 105, |d| sent.push(d))
            .unwrap();
        assert_eq!(sent.len(), before_reinit + 3);
        assert_eq!(
            sent[before_reinit].endpoint,
            SocketAddr::V6(paths.v6.unwrap())
        );
        assert_eq!(
            sent[before_reinit + 1].endpoint,
            SocketAddr::V4(paths.v4.unwrap())
        );
        assert_eq!(sent[before_reinit].bytes.len(), 148);
        assert_eq!(sent[before_reinit + 1].bytes.len(), 148);
        let before_duplicate = sent.len();
        managed
            .receive(broker_addr, &next_ticket, 106, |d| sent.push(d))
            .unwrap();
        assert_eq!(sent.len(), before_duplicate + 1);
        assert_eq!(sent.last().unwrap().endpoint, broker_addr);
    }

    #[test]
    fn current_generation_excludes_removed_nodes_and_expiry_clears_peers() {
        let boot = [9; 32];
        let (mut managed, broker_addr, broker, _signer, hub_key, removed_peer) = punch_setup(boot);
        install(
            &mut managed,
            &broker,
            hub_key,
            boot,
            1,
            400,
            &[Entry {
                peer: removed_peer,
                client_endpoint: None,
            }],
            broker_addr,
            100,
        );
        let mut paths = Paths::default();
        paths.add("198.51.100.88:53123".parse().unwrap()).unwrap();
        let expired = ticket(
            &broker,
            hub_key,
            boot,
            1,
            removed_peer.key,
            [41; 32],
            110,
            paths,
        );
        assert_eq!(
            managed.receive(broker_addr, &expired, 110, |_| panic!(
                "expired ticket sent"
            )),
            Err(Error::InvalidPeerTable)
        );

        let current_peer = Peer {
            key: Hub::new([8; 32], [9; 32]).unwrap().public_key(),
            ip: [100, 64, 0, 3],
        };
        install(
            &mut managed,
            &broker,
            hub_key,
            boot,
            2,
            400,
            &[Entry {
                peer: current_peer,
                client_endpoint: None,
            }],
            broker_addr,
            111,
        );
        assert!(managed.peers() == [current_peer]);
        assert_eq!(managed.hub.active_peer_count(), 1);

        // Even a broker-signed ticket for the current generation cannot name
        // a node that was removed from the installed peer table.
        let removed = ticket(
            &broker,
            hub_key,
            boot,
            2,
            removed_peer.key,
            [42; 32],
            130,
            paths,
        );
        assert_eq!(
            managed.receive(broker_addr, &removed, 112, |_| panic!("removed node sent")),
            Err(Error::PeerNotActive)
        );
        assert!(managed.peers() == [current_peer]);

        let current = ticket(
            &broker,
            hub_key,
            boot,
            2,
            current_peer.key,
            [43; 32],
            130,
            paths,
        );
        assert_eq!(
            managed.receive(broker_addr, &current, 400, |_| panic!("expired lease sent")),
            Err(Error::InvalidPeerTable)
        );
        assert!(!managed.authorized());
        assert!(managed.peers().is_empty());
        assert_eq!(managed.hub.active_peer_count(), 0);
    }
}
