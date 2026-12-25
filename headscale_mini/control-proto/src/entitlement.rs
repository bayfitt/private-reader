//! Signed, device-bound lifetime and path recovery control messages.
//! A durable entitlement never replaces the hub's short-lived peer grants:
//! the hub still removes a revoked device when its next signed table arrives.
use super::{Error, Key, Message};
use crate::punch::Paths;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PATH_LIFETIME: u64 = 20;
const CLOCK_SKEW: u64 = 60;

pub fn lease_hash(signed_lease: &[u8]) -> Key {
    Sha256::digest(signed_lease).into()
}

/// A broker-signed, non-expiring entitlement tied to one exact signed lease.
/// It is authorization metadata only; current hub membership remains governed
/// by the separately signed, short-lived peer table.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct DurableLease {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub lease_hash: Key,
    pub nonce: Key,
    pub issued: u64,
}
impl Message for DurableLease {
    const PURPOSE: u8 = 33;
}
impl DurableLease {
    pub fn check(
        &self,
        machine: &Key,
        node: &Key,
        hub: &Key,
        lease_hash: &Key,
        nonce: &Key,
        now: u64,
    ) -> Result<(), Error> {
        if self.machine != *machine
            || self.node != *node
            || self.hub != *hub
            || self.lease_hash != *lease_hash
            || self.nonce != *nonce
            || self.machine == [0; 32]
            || self.node == [0; 32]
            || self.hub == [0; 32]
            || self.lease_hash == [0; 32]
            || self.nonce == [0; 32]
            || self.issued > now.saturating_add(CLOCK_SKEW)
        {
            return Err(Error::Identity);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathRecoveryRequest {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub lease_hash: Key,
    pub nonce: Key,
    pub issued: u64,
    pub expires: u64,
    pub paths: Paths,
}
impl Message for PathRecoveryRequest {
    const PURPOSE: u8 = 34;
}
impl PathRecoveryRequest {
    pub fn parse(raw: &[u8]) -> Result<Self, Error> {
        let machine: Key = raw
            .get(5..37)
            .ok_or(Error::Format)?
            .try_into()
            .map_err(|_| Error::Format)?;
        let request = Self::verify(raw, &machine)?;
        if request.machine != machine
            || request.machine == [0; 32]
            || request.node == [0; 32]
            || request.hub == [0; 32]
            || request.lease_hash == [0; 32]
            || request.nonce == [0; 32]
            || !request.paths.valid()
            || request.paths.empty()
        {
            return Err(Error::Identity);
        }
        Ok(request)
    }

    pub fn check(&self, now: u64) -> Result<(), Error> {
        if self.expires <= now
            || self.issued > now.saturating_add(CLOCK_SKEW)
            || self.expires <= self.issued
            || self.expires - self.issued > PATH_LIFETIME
        {
            return Err(Error::Expired);
        }
        Ok(())
    }
}

/// Short-lived observed paths returned after the hub has authenticated a
/// fresh punch ticket. A grant cannot authorize a device or replace its lease.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathGrant {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub lease_hash: Key,
    pub nonce: Key,
    pub issued: u64,
    pub expires: u64,
    pub paths: Paths,
}
impl Message for PathGrant {
    const PURPOSE: u8 = 35;
}
impl PathGrant {
    pub fn check(&self, request: &PathRecoveryRequest, now: u64) -> Result<(), Error> {
        if self.issued > now.saturating_add(CLOCK_SKEW)
            || self.expires <= now
            || self.expires > request.expires
            || self.expires <= self.issued
            || self.expires - self.issued > PATH_LIFETIME
        {
            return Err(Error::Expired);
        }
        if self.machine != request.machine
            || self.node != request.node
            || self.hub != request.hub
            || self.lease_hash != request.lease_hash
            || self.nonce != request.nonce
            || !self.paths.valid()
            || self.paths.empty()
        {
            return Err(Error::Identity);
        }
        Ok(())
    }
}

/// Signed terminal refusal for an authenticated but no longer enrolled node.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlDenied {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub nonce: Key,
}
impl Message for ControlDenied {
    const PURPOSE: u8 = 36;
}

/// The signed protocol is understood and the device remains enrolled, but the
/// hub did not confirm this short-lived punch. Callers may use the relay while
/// retaining their verified lease.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecoveryUnavailable {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub nonce: Key,
}
impl Message for RecoveryUnavailable {
    const PURPOSE: u8 = 37;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{public, Message};

    #[test]
    fn durable_grant_binds_identity_lease_and_challenge() {
        let signed_lease = b"signed endpoint lease";
        let hash = lease_hash(signed_lease);
        let grant = DurableLease {
            machine: [1; 32],
            node: [2; 32],
            hub: [3; 32],
            lease_hash: hash,
            nonce: [4; 32],
            issued: 100,
        };
        let raw = grant.sign(&[9; 32]).unwrap();
        let verified = DurableLease::verify(&raw, &public(&[9; 32])).unwrap();
        assert!(verified
            .check(&[1; 32], &[2; 32], &[3; 32], &hash, &[4; 32], 101)
            .is_ok());
        assert!(verified
            .check(&[1; 32], &[2; 32], &[3; 32], &hash, &[5; 32], 101)
            .is_err());
        assert!(verified
            .check(&[1; 32], &[2; 32], &[3; 32], &[0; 32], &[4; 32], 101)
            .is_err());
        assert!(verified
            .check(&[1; 32], &[2; 32], &[3; 32], &hash, &[4; 32], 39)
            .is_err());
    }

    #[test]
    fn path_recovery_grant_is_challenge_bound_and_short_lived() {
        let seed = [8; 32];
        let mut paths = Paths::default();
        paths.add("192.0.2.9:49152".parse().unwrap()).unwrap();
        let request = PathRecoveryRequest {
            machine: public(&seed),
            node: [2; 32],
            hub: [3; 32],
            lease_hash: [4; 32],
            nonce: [5; 32],
            issued: 100,
            expires: 120,
            paths,
        };
        let raw = request.sign(&seed).unwrap();
        let parsed = PathRecoveryRequest::parse(&raw).unwrap();
        assert!(parsed.check(100).is_ok());
        let grant = PathGrant {
            machine: request.machine,
            node: request.node,
            hub: request.hub,
            lease_hash: request.lease_hash,
            nonce: request.nonce,
            issued: 101,
            expires: 120,
            paths,
        };
        let signed = grant.sign(&[9; 32]).unwrap();
        let verified = PathGrant::verify(&signed, &public(&[9; 32])).unwrap();
        assert!(verified.check(&request, 101).is_ok());
        assert!(verified.check(&request, 120).is_err());
        let replay = PathGrant {
            nonce: [6; 32],
            ..grant
        };
        assert!(replay.check(&request, 101).is_err());
    }
}
