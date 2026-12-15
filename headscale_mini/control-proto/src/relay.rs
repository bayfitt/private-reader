//! Authenticated framing for WireGuard packets carried over a restricted onion stream.
use crate::{Error, Key, Message};
use serde::{Deserialize, Serialize};

pub const CHALLENGE: [u8; 4] = *b"RWG1";
pub const ACCEPTED: [u8; 4] = *b"RWA1";
pub const DENIED: [u8; 4] = *b"RWD1";
pub const UNAVAILABLE: [u8; 4] = *b"RWU1";
pub const MAX_WG_DATAGRAM: usize = 65_507;
pub const MIN_WG_DATAGRAM: usize = 32;
const AUTH_PURPOSE: u8 = 22;

/// A fresh broker challenge binds the proof to this hub and device for one stream.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Auth {
    pub machine: Key,
    pub node: Key,
    pub hub: Key,
    pub nonce: Key,
}
impl Message for Auth {
    const PURPOSE: u8 = AUTH_PURPOSE;
}
impl Auth {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let machine: Key = bytes
            .get(5..37)
            .ok_or(Error::Format)?
            .try_into()
            .map_err(|_| Error::Format)?;
        let auth = Self::verify(bytes, &machine)?;
        if auth.machine != machine
            || auth.machine == [0; 32]
            || auth.node == [0; 32]
            || auth.hub == [0; 32]
            || auth.nonce == [0; 32]
        {
            return Err(Error::Identity);
        }
        Ok(auth)
    }
}

/// Accept only one complete, normal WireGuard UDP datagram.
pub fn valid_wireguard_datagram(bytes: &[u8]) -> bool {
    if !(MIN_WG_DATAGRAM..=MAX_WG_DATAGRAM).contains(&bytes.len()) {
        return false;
    }
    matches!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), 1..=4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{public, Message};
    use alloc::vec;

    #[test]
    fn relay_auth_is_signed_and_bound_to_one_challenge_and_hub() {
        let seed = [9; 32];
        let auth = Auth {
            machine: public(&seed),
            node: [1; 32],
            hub: [2; 32],
            nonce: [3; 32],
        };
        let bytes = auth.sign(&seed).unwrap();
        assert!(Auth::parse(&bytes).unwrap() == auth);
        let mut changed = bytes.clone();
        changed[40] ^= 1;
        assert!(Auth::parse(&changed).is_err());
        changed = bytes.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        assert!(Auth::parse(&changed).is_err());
        let zero = Auth {
            nonce: [0; 32],
            ..auth
        }
        .sign(&seed)
        .unwrap();
        assert!(Auth::parse(&zero).is_err());
    }

    #[test]
    fn wireguard_frame_gate_rejects_short_long_and_non_wireguard_payloads() {
        for kind in 1..=4u32 {
            let mut packet = vec![0; MIN_WG_DATAGRAM];
            packet[..4].copy_from_slice(&kind.to_le_bytes());
            assert!(valid_wireguard_datagram(&packet));
        }
        for kind in [0, 5, u32::MAX] {
            let mut packet = vec![0; MIN_WG_DATAGRAM];
            packet[..4].copy_from_slice(&kind.to_le_bytes());
            assert!(!valid_wireguard_datagram(&packet));
        }
        assert!(!valid_wireguard_datagram(&[1; MIN_WG_DATAGRAM - 1]));
        assert!(!valid_wireguard_datagram(&vec![0; MAX_WG_DATAGRAM + 1]));
    }
}
