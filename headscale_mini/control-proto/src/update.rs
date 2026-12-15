//! Signed, bounded snapshots over the hub's WireGuard UDP socket. Each
//! control message has a distinct PRC1 purpose, disjoint from WireGuard.
use super::{Error, Key, Message};
use alloc::{vec, vec::Vec};
use core::net::SocketAddr;
use peer_wire::{Peer, MAX_DATAGRAM, MAX_PEERS};
use serde::{Deserialize, Serialize};

const PER_PAGE: usize = 15;
pub const TTL: u64 = 300;
/// Reserve this much of a grant's lifetime for differences between the
/// operator, guest and hub clocks. The receiver's hard limit stays unchanged.
pub const CLOCK_MARGIN: u64 = 15;
pub const HELLO: u8 = 4;
pub const UPDATE: u8 = 6;
pub const RENEW: u8 = 7;

/// A renewal grants no new peers. It extends the exact, already installed
/// snapshot on this boot. Loss of the broker can never extend a grant forever.
#[derive(Serialize, Deserialize)]
pub struct Renewal {
    pub hub: Key,
    pub boot: Key,
    pub seq: u64,
    pub table: Key,
    pub expires_unix: u64,
}
impl Message for Renewal {
    const PURPOSE: u8 = RENEW;
}

pub fn table_id(peers: &[Peer]) -> Key {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"private-reader/hub-peers/v1");
    for p in peers {
        hash.update(p.ip);
        hash.update(p.key);
    }
    hash.finalize().into()
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Hello {
    pub nonce: Key,
    pub hub: Key,
    pub expires_unix: u64,
}
#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct HubStatus {
    pub nonce: Key,
    pub boot: Key,
    pub hub: Key,
    pub seq: u64,
    pub expires_unix: u64,
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub peer: Peer,
    pub client_endpoint: Option<SocketAddr>,
}
/// Signatures are the final 64 bytes of the Message envelope. The sequence
/// denotes an entire snapshot, including any revocations and an empty table.
#[derive(Serialize, Deserialize)]
pub struct SignedPeerUpdate {
    pub seq: u64,
    pub expires_unix: u64,
    pub boot: Key,
    pub hub: Key,
    pub total: u16,
    pub page: u8,
    pub entries: heapless::Vec<Entry, PER_PAGE>,
}
impl Message for Hello {
    const PURPOSE: u8 = HELLO;
}
impl Message for HubStatus {
    const PURPOSE: u8 = 5;
}
impl Message for SignedPeerUpdate {
    const PURPOSE: u8 = UPDATE;
}

pub fn validate_pin(key: &Key) -> Result<(), Error> {
    let pk = ed25519_dalek::VerifyingKey::from_bytes(key).map_err(|_| Error::Identity)?;
    if pk.is_weak() || pk.to_bytes() != *key {
        return Err(Error::Identity);
    }
    Ok(())
}

pub fn fresh(expires: u64, now: u64) -> Result<(), Error> {
    if expires <= now || expires - now > TTL {
        return Err(Error::Expired);
    }
    Ok(())
}

pub fn pages(
    signer: &Key,
    hub: Key,
    boot: Key,
    seq: u64,
    expires_unix: u64,
    entries: &[Entry],
) -> Result<Vec<Vec<u8>>, Error> {
    if entries.len() > MAX_PEERS || seq == 0 || boot == [0; 32] {
        return Err(Error::Format);
    }
    (0..entries.len().div_ceil(PER_PAGE).max(1))
        .map(|i| {
            let chunk = &entries[i * PER_PAGE..entries.len().min((i + 1) * PER_PAGE)];
            let frame = SignedPeerUpdate {
                seq,
                expires_unix,
                boot,
                hub,
                total: entries.len() as u16,
                page: i as u8,
                entries: heapless::Vec::from_slice(chunk).map_err(|_| Error::Format)?,
            }
            .sign(signer)?;
            if frame.len() > MAX_DATAGRAM {
                return Err(Error::Format);
            }
            Ok(frame)
        })
        .collect()
}

fn page_layout(total: u16, page: u8, entries: usize) -> Result<(usize, usize, usize), Error> {
    let n = total as usize;
    let i = page as usize;
    let count = n.div_ceil(PER_PAGE).max(1);
    if n > MAX_PEERS || i >= count || entries != (n - i * PER_PAGE).min(PER_PAGE) {
        return Err(Error::Format);
    }
    Ok((n, i, count))
}

struct Pending {
    seq: u64,
    expires: u64,
    entries: Vec<Option<Entry>>,
    received: u32,
}
pub struct Receiver {
    broker: Key,
    hub: Key,
    boot: Key,
    seq: u64,
    valid_until: u64,
    pending: Option<Pending>,
}
impl Receiver {
    /// boot must be freshly randomly generated on each stateless hub start.
    pub fn new(broker: Key, hub: Key, boot: Key) -> Result<Self, Error> {
        validate_pin(&broker)?;
        if boot == [0; 32] || hub == [0; 32] {
            return Err(Error::Identity);
        }
        Ok(Self {
            broker,
            hub,
            boot,
            seq: 0,
            valid_until: 0,
            pending: None,
        })
    }
    pub fn sequence(&self) -> u64 {
        self.seq
    }
    pub fn valid_until(&self) -> u64 {
        self.valid_until
    }
    pub fn renew(&mut self, raw: &[u8], now: u64, installed: &[Peer]) -> Result<(), Error> {
        if raw.len() > MAX_DATAGRAM {
            return Err(Error::Format);
        }
        let lease = Renewal::verify(raw, &self.broker)?;
        self.renew_checked(lease, now, table_id(installed))
    }
    fn renew_checked(&mut self, lease: Renewal, now: u64, expected: Key) -> Result<(), Error> {
        fresh(lease.expires_unix, now)?;
        if self.seq == 0
            || lease.seq != self.seq
            || lease.hub != self.hub
            || lease.boot != self.boot
            || lease.table != expected
            || lease.expires_unix <= self.valid_until
            || self.pending.as_ref().is_some_and(|p| p.seq > self.seq)
        {
            return Err(Error::Identity);
        }
        self.valid_until = lease.expires_unix;
        Ok(())
    }
    /// A rendezvous request is valid only for an already installed generation.
    pub fn ticket(&self, raw: &[u8], now: u64) -> Result<crate::punch::Punch, Error> {
        use crate::punch::Punch;
        if raw.len() > MAX_DATAGRAM {
            return Err(Error::Format);
        }
        let p = Punch::verify(raw, &self.broker)?;
        if self.seq == 0
            || self.seq != p.seq
            || p.boot != self.boot
            || p.hub != self.hub
            || self.valid_until <= now
            || self.pending.is_some()
        {
            return Err(Error::Identity);
        }
        p.claim.valid_at(now)?;
        Ok(p)
    }
    pub fn status(&self, raw: &[u8], key: &Key, now: u64) -> Result<Vec<u8>, Error> {
        let hello = Hello::verify(raw, &self.broker)?;
        fresh(hello.expires_unix, now)?;
        if hello.hub != self.hub || hello.nonce == [0; 32] {
            return Err(Error::Identity);
        }
        HubStatus {
            nonce: hello.nonce,
            boot: self.boot,
            hub: self.hub,
            seq: self.seq,
            expires_unix: now.saturating_add(TTL),
        }
        .sign(key)
    }

    /// Only advance the watermark after the caller has installed a complete
    /// validated table. Neither an old update nor an old boot can reauthorize.
    pub fn accept(
        &mut self,
        raw: &[u8],
        now: u64,
        apply: impl FnOnce(&[Entry]) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        if raw.len() > MAX_DATAGRAM {
            return Err(Error::Format);
        }
        self.accept_checked(SignedPeerUpdate::verify(raw, &self.broker), now, apply)
    }

    fn accept_checked(
        &mut self,
        verified: Result<SignedPeerUpdate, Error>,
        now: u64,
        apply: impl FnOnce(&[Entry]) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let update = verified?;
        fresh(update.expires_unix, now)?;
        if update.boot != self.boot || update.hub != self.hub || update.seq <= self.seq {
            return Err(Error::Identity);
        }
        let (n, i, count) = page_layout(update.total, update.page, update.entries.len())?;
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.expires <= now || update.seq > p.seq)
        {
            self.pending = None;
        }
        // Most installations have one page. No staging allocation or partial
        // state for a complete snapshot, including a full revocation.
        if count == 1 && self.pending.is_none() {
            apply(&update.entries)?;
            self.seq = update.seq;
            self.valid_until = update.expires_unix;
            return Ok(true);
        }
        let p = self.pending.get_or_insert_with(|| Pending {
            seq: update.seq,
            expires: update.expires_unix,
            entries: vec![None; n],
            received: 0,
        });
        if p.seq != update.seq || p.entries.len() != n || p.received & (1 << i) != 0 {
            return Err(Error::Format);
        }
        p.expires = p.expires.min(update.expires_unix);
        for (j, entry) in update.entries.iter().enumerate() {
            p.entries[i * PER_PAGE + j] = Some(*entry)
        }
        p.received |= 1 << i;
        if p.received.count_ones() as usize != count {
            return Ok(false);
        }
        let deadline = p.expires;
        let entries = self
            .pending
            .take()
            .ok_or(Error::Format)?
            .entries
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::Format)?;
        apply(&entries)?;
        self.seq = update.seq;
        self.valid_until = deadline;
        Ok(true)
    }
}

#[cfg(kani)]
mod proofs;

pub fn valid_hint(addr: SocketAddr) -> bool {
    if addr.port() == 0 {
        return false;
    }
    match addr.ip() {
        core::net::IpAddr::V4(ip) => {
            !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_link_local()
                && !ip.is_private()
                && !ip.is_loopback()
                && ip.octets()[0] < 224
                && ip.octets()[0] != 0
        }
        core::net::IpAddr::V6(ip) => ip.segments()[0] & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::public;
    #[test]
    fn expired_wrong_signer_old_boot_and_replay_cannot_change_table() {
        let key = [4; 32];
        let hub = [2; 32];
        let boot = [5; 32];
        let mut rx = Receiver::new(public(&key), hub, boot).unwrap();
        let entries: Vec<_> = (1..=253)
            .map(|i| Entry {
                peer: Peer {
                    key: [i; 32],
                    ip: [100, 64, 0, i + 1],
                },
                client_endpoint: Some("[2001:db8::30]:65535".parse().unwrap()),
            })
            .collect();
        let mut frames = pages(&key, hub, boot, 8, 401, &entries).unwrap();
        for data in [
            pages(&[8; 32], hub, boot, 9, 401, &[]).unwrap(),
            pages(&key, hub, [1; 32], 9, 401, &[]).unwrap(),
            pages(&key, hub, boot, 9, 101, &[]).unwrap(),
            pages(&key, hub, boot, 9, 402, &[]).unwrap(),
        ] {
            assert!(rx.accept(&data[0], 101, |_| panic!()).is_err());
        }
        let first = frames.remove(0);
        for frame in frames.iter().rev() {
            assert!(!rx.accept(frame, 101, |_| panic!()).unwrap());
            assert!(rx.accept(frame, 101, |_| panic!()).is_err());
        }
        let mut bad = first.clone();
        bad[10] ^= 1;
        assert!(rx.accept(&bad, 101, |_| panic!()).is_err());
        assert_eq!(rx.sequence(), 0);
        assert!(rx
            .accept(&first, 101, |e| {
                assert!(e == entries);
                Ok(())
            })
            .unwrap());
        assert!(rx.accept(&first, 101, |_| panic!()).is_err());
        let clear = pages(&key, hub, boot, 9, 401, &[]).unwrap();
        assert!(rx.accept(&clear[0], 101, |_| Err(Error::Identity)).is_err());
        assert_eq!(rx.sequence(), 8);
        assert!(rx
            .accept(&clear[0], 101, |e| {
                assert!(e.is_empty());
                Ok(())
            })
            .unwrap());
        assert!(rx.accept(&first, 101, |_| panic!()).is_err());
    }
}
