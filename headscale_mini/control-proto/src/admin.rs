//! Narrow, signed commands for the private operator link. Only the hash of an
//! invite and its public descriptor key cross the VM boundary. The dashboard
//! creates and retains the bearer locally. A receipt is bound to one command.
use crate::{Error, Key, Message};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const GUEST_PORT: u16 = 9002;
pub const HOST_PORT: u16 = 9003;
pub const VALID_FOR: u64 = 60;
pub type Serial = [u8; 12];
pub type Descriptor = heapless::String<72>;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub enum Change {
    Issue { digest: Key, descriptor: Descriptor },
    Inspect(Serial),
    Revoke(Serial),
}
impl Change {
    pub fn serial(&self) -> Serial {
        match self {
            Self::Issue { digest, .. } => {
                let mut id = [0; 12];
                id.copy_from_slice(&digest[..12]);
                id
            }
            Self::Inspect(id) | Self::Revoke(id) => *id,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Request {
    pub hub: Key,
    pub nonce: Key,
    pub expires: u64,
    pub change: Change,
}
impl Message for Request {
    const PURPOSE: u8 = 30;
}
impl Request {
    pub fn check(&self, hub: &Key, now: u64) -> Result<(), Error> {
        if self.hub != *hub || self.nonce == [0; 32] {
            return Err(Error::Identity);
        }
        if self.expires <= now || self.expires.saturating_sub(now) > VALID_FOR {
            return Err(Error::Expired);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Status {
    Missing,
    Issued,
    Enrolled,
    Revoked,
    Declined,
    Unavailable,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Receipt {
    pub request_hash: Key,
    pub status: Status,
    pub generation: u64,
    pub hub_applied: bool,
}
impl Message for Receipt {
    const PURPOSE: u8 = 31;
}
impl Receipt {
    pub fn new(request: &[u8], status: Status, generation: u64, hub_applied: bool) -> Self {
        Self {
            request_hash: Sha256::digest(request).into(),
            status,
            generation,
            hub_applied,
        }
    }
    pub fn check(&self, request: &[u8]) -> Result<(), Error> {
        if self.request_hash != Key::from(Sha256::digest(request)) {
            return Err(Error::Identity);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_scoped_to_hub_time_and_operator() {
        let command = Request {
            hub: [1; 32],
            nonce: [8; 32],
            expires: 60,
            change: Change::Revoke([3; 12]),
        };
        let mut data = command.sign(&[2; 32]).unwrap();
        let key = crate::public(&[2; 32]);
        let q = Request::verify(&data, &key).unwrap();
        assert!(q.check(&[1; 32], 1).is_ok());
        assert!(q.check(&[2; 32], 1).is_err());
        assert!(q.check(&[1; 32], 60).is_err());
        assert!(Request::verify(&data, &crate::public(&[1; 32])).is_err());
        let result = Receipt::new(&data, Status::Revoked, 4, true)
            .sign(&[4; 32])
            .unwrap();
        assert!(Request::verify(&result, &crate::public(&[4; 32])).is_err());
        let ack = Receipt::verify(&result, &crate::public(&[4; 32])).unwrap();
        assert!(ack.check(&data).is_ok());
        data[10] ^= 1;
        assert!(Request::verify(&data, &key).is_err());
        assert!(ack.check(&data).is_err());
    }
}
