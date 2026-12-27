//! Bounded, short-lived work queue independent of the durable peer generation.
//! A dropped receipt retries the same signed ticket, never adds another peer.
use crate::sync::Keys;
use control_proto::{
    Key, Message,
    punch::{Claim, Paths, Punch, RECEIPT, Receipt},
};
use peer_wire::Peer;
use std::time::Duration;
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot},
    time::Instant,
};

pub struct Job {
    pub node: Key,
    pub claim: Claim,
    pub reply: oneshot::Sender<Paths>,
}
struct Pending {
    job: Job,
    next: Instant,
    sent: Option<(Key, u64)>,
    attempts: u8,
}
#[derive(Default)]
pub struct Queue(Vec<Pending>);
pub fn channel() -> (mpsc::Sender<Job>, mpsc::Receiver<Job>) {
    mpsc::channel(32)
}

impl Queue {
    pub fn push(&mut self, job: Job) {
        if self.0.len() < 32
            && !self
                .0
                .iter()
                .any(|j| j.job.node == job.node && j.job.claim.nonce == job.claim.nonce)
        {
            self.0.push(Pending {
                job,
                next: Instant::now(),
                sent: None,
                attempts: 0,
            });
        }
    }
    pub fn deadline(&self) -> Instant {
        self.0
            .iter()
            .map(|p| p.next)
            .min()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(3600))
    }
    pub async fn flush(
        &mut self,
        sock: &UdpSocket,
        keys: &Keys,
        boot: Option<Key>,
        table: &(u64, Vec<Peer>),
        now: u64,
    ) {
        let tick = Instant::now();
        self.0
            .retain(|j| !j.job.reply.is_closed() && j.job.claim.expires > now && j.attempts < 4);
        for pending in self.0.iter_mut().filter(|j| j.next <= tick) {
            pending.next = tick + Duration::from_millis(260);
            let Some(boot) = boot else { continue };
            let job = &pending.job;
            if !table.1.iter().any(|p| p.key == job.node) {
                continue;
            }
            let punch = Punch {
                hub: keys.hub,
                boot,
                seq: table.0,
                node: job.node,
                claim: job.claim,
            };
            pending.attempts += 1;
            if let Ok(raw) = punch.sign(&keys.signer) {
                if sock.send(&raw).await.is_ok() {
                    pending.sent = Some((boot, table.0));
                }
            }
        }
    }
    pub fn receive(&mut self, raw: &[u8], keys: &Keys) -> bool {
        if !raw.starts_with(b"PRC1") || raw.get(4) != Some(&RECEIPT) {
            return false;
        }
        if self.0.is_empty() {
            return true;
        }
        let Ok(ack) = Receipt::verify(raw, &keys.hub_pin) else {
            return true;
        };
        if ack.hub != keys.hub || !ack.paths.valid() {
            return true;
        }
        if let Some(i) = self.0.iter().position(|p| {
            p.job.node == ack.node
                && p.job.claim.nonce == ack.nonce
                && p.sent == Some((ack.boot, ack.seq))
        }) {
            let _ = self.0.swap_remove(i).job.reply.send(ack.paths);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use control_proto::public;

    fn keys() -> Keys {
        Keys {
            #[cfg(not(feature = "ts2021"))]
            psk_root: [1; 32],
            signer: [2; 32],
            hub_pin: public(&[3; 32]),
            hub: [4; 32],
            hints: Default::default(),
        }
    }
    fn add(queue: &mut Queue, nonce: u8) -> oneshot::Receiver<Paths> {
        let (reply, rx) = oneshot::channel();
        queue.push(Job {
            node: [5; 32],
            claim: Claim {
                nonce: [nonce; 32],
                expires: 120,
                paths: Paths::default(),
            },
            reply,
        });
        rx
    }

    #[test]
    fn receipt_requires_sent_ticket_and_exact_private_hop_binding() {
        let keys = keys();
        let mut queue = Queue::default();
        let mut rx = add(&mut queue, 8);
        let mut paths = Paths::default();
        paths.add("192.0.2.8:51820".parse().unwrap()).unwrap();
        let receipt = Receipt {
            hub: keys.hub,
            boot: [6; 32],
            seq: 7,
            node: [5; 32],
            nonce: [8; 32],
            paths,
        };
        let signed = receipt.sign(&[3; 32]).unwrap();
        assert!(!queue.receive(b"unrelated", &keys));
        assert!(queue.receive(&signed, &keys));
        assert_eq!(queue.0.len(), 1);
        queue.0[0].sent = Some((receipt.boot, receipt.seq));
        for invalid in [
            Receipt {
                hub: [0; 32],
                ..receipt
            },
            Receipt {
                boot: [0; 32],
                ..receipt
            },
            Receipt { seq: 8, ..receipt },
            Receipt {
                node: [0; 32],
                ..receipt
            },
            Receipt {
                nonce: [0; 32],
                ..receipt
            },
            Receipt {
                paths: Paths {
                    v4: Some("10.0.0.1:51820".parse().unwrap()),
                    v6: None,
                },
                ..receipt
            },
        ] {
            assert!(queue.receive(&invalid.sign(&[3; 32]).unwrap(), &keys));
        }
        assert!(queue.receive(&receipt.sign(&[2; 32]).unwrap(), &keys));
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(queue.receive(&signed, &keys));
        assert_eq!(rx.try_recv().unwrap(), paths);
        assert!(queue.0.is_empty());
        assert!(queue.receive(&signed, &keys));
        assert!(queue.0.is_empty());
    }

    #[tokio::test]
    async fn bounded_queue_drops_duplicates_cancelled_and_expired_jobs() {
        let mut queue = Queue::default();
        let mut open: Vec<_> = (1..=32).map(|i| add(&mut queue, i)).collect();
        for i in [1, 33] {
            assert!(matches!(
                add(&mut queue, i).try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            ));
        }
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        open.pop();
        queue.flush(&socket, &keys(), None, &(0, vec![]), 119).await;
        assert_eq!(queue.0.len(), 31);
        assert!(matches!(
            add(&mut queue, 1).try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        queue.flush(&socket, &keys(), None, &(0, vec![]), 120).await;
        assert!(queue.0.is_empty());
        assert!(
            open.iter_mut()
                .all(|r| r.try_recv() == Err(oneshot::error::TryRecvError::Closed))
        );
    }
}
