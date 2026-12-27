//! The canonical envelope is postcard((version, purpose, value)) || Ed25519 signature.
//! Each purpose has a separate domain. Never encode private keys in a rotation record.
#![no_std]
extern crate alloc;
use alloc::vec::Vec;
use core::net::SocketAddr;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
pub use peer_wire::{self, HUB_IP};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
pub type Key = [u8; 32];
pub const MAX_FRAME: usize = 2048;
pub const MAX_LEASE: u64 = 86400;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct RegisterRequest {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub nonce: Key,
    pub invite: Option<Key>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct EndpointLease {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub nonce: Key,
    pub assigned: [u8; 4],
    pub endpoint: SocketAddr,
    pub issued: u64,
    pub expires: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct Site {
    pub onion_id: Key,
    pub lease_key: Key,
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct Bootstrap {
    pub epoch: u64,
    pub expires: u64,
    pub hub: Key,
    pub primary: Site,
    pub standby: Option<Site>,
}

/// Signed response for an authenticated registration offer whose invite was
/// rejected. The nonce commits to the offer's X-Wing encapsulation key.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct InviteRejected {
    pub hub: Key,
    pub machine: Key,
    pub node: Key,
    pub nonce: Key,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Format,
    Signature,
    Identity,
    Expired,
}

pub fn public(seed: &Key) -> Key {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

pub trait Message: Serialize + DeserializeOwned {
    const PURPOSE: u8;
    fn sign(&self, seed: &Key) -> Result<Vec<u8>, Error> {
        let mut bytes =
            postcard::to_allocvec(&(*b"PRC1", Self::PURPOSE, self)).map_err(|_| Error::Format)?;
        let sig = SigningKey::from_bytes(seed).sign(&bytes);
        bytes.extend_from_slice(&sig.to_bytes());
        if bytes.len() > MAX_FRAME {
            return Err(Error::Format);
        }
        Ok(bytes)
    }
    fn verify(data: &[u8], signer: &Key) -> Result<Self, Error> {
        decode_envelope(data, signer, authenticate)
    }
}

fn authenticate(body: &[u8], signature: &[u8], signer: &Key) -> Result<(), Error> {
    let pk = VerifyingKey::from_bytes(signer).map_err(|_| Error::Signature)?;
    let signature = Signature::from_slice(signature).map_err(|_| Error::Signature)?;
    pk.verify_strict(body, &signature)
        .map_err(|_| Error::Signature)
}

// Private so production callers cannot select another verification policy.
fn decode_envelope<M: Message>(
    data: &[u8],
    signer: &Key,
    check: impl FnOnce(&[u8], &[u8], &Key) -> Result<(), Error>,
) -> Result<M, Error> {
    if !(69..=MAX_FRAME).contains(&data.len()) {
        return Err(Error::Format);
    }
    let (body, signature) = data.split_at(data.len() - 64);
    check(body, signature, signer)?;
    let ((magic, kind, m), rest) =
        postcard::take_from_bytes::<([u8; 4], u8, M)>(body).map_err(|_| Error::Format)?;
    if magic != *b"PRC1" || kind != M::PURPOSE || !rest.is_empty() {
        return Err(Error::Format);
    }
    Ok(m)
}
impl Message for RegisterRequest {
    const PURPOSE: u8 = 1;
}
impl Message for EndpointLease {
    const PURPOSE: u8 = 2;
}
impl Message for Bootstrap {
    const PURPOSE: u8 = 3;
}
impl Message for InviteRejected {
    const PURPOSE: u8 = 21;
}

impl RegisterRequest {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        // Fixed header and machine ID are covered by the signature itself.
        let machine = data
            .get(5..37)
            .ok_or(Error::Format)?
            .try_into()
            .map_err(|_| Error::Format)?;
        let m = Self::verify(data, &machine)?;
        if m.machine != machine || m.node == m.hub || m.nonce == [0; 32] {
            return Err(Error::Identity);
        }
        Ok(m)
    }
}
impl EndpointLease {
    pub fn check_identity(&self, request: &RegisterRequest) -> Result<(), Error> {
        if self.nonce != request.nonce
            || self.node != request.node
            || self.machine != request.machine
            || self.hub != request.hub
            || self.assigned[..3] != HUB_IP[..3]
            || !(2..=254).contains(&self.assigned[3])
            || self.endpoint.port() != 51820
            || self.endpoint.ip().is_unspecified()
            || self.endpoint.ip().is_multicast()
        {
            return Err(Error::Identity);
        }
        Ok(())
    }

    pub fn check_durable(&self, request: &RegisterRequest, now: u64) -> Result<(), Error> {
        if self.issued > now.saturating_add(60)
            || self.expires <= self.issued
            || self.expires - self.issued > MAX_LEASE
        {
            return Err(Error::Expired);
        }
        self.check_identity(request)
    }

    pub fn check(&self, request: &RegisterRequest, now: u64) -> Result<(), Error> {
        if self.expires <= now
            || self.issued > now.saturating_add(60)
            || self.expires <= self.issued
            || self.expires - self.issued > MAX_LEASE
        {
            return Err(Error::Expired);
        }
        self.check_identity(request)
    }
}
impl Bootstrap {
    pub fn rotate(
        data: &[u8],
        root: &Key,
        hub: &Key,
        accepted_epoch: u64,
        now: u64,
    ) -> Result<Self, Error> {
        let b = Self::verify(data, root)?;
        if b.epoch <= accepted_epoch || b.expires <= now {
            return Err(Error::Expired);
        }
        if b.hub != *hub || b.standby.is_some_and(|s| s.onion_id == b.primary.onion_id) {
            return Err(Error::Identity);
        }
        Ok(b)
    }
}
pub mod admin;
pub mod entitlement;
pub mod hub_frame;
pub mod punch;
pub mod relay;
pub mod routes;
pub mod stun;
pub mod update;
pub use routes::{DerpRoute, NostrRoute, RouteConfig};
