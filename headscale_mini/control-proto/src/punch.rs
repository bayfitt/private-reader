//! Ephemeral paths never grant access. Separate signatures bind the phone and
//! hub observations to the X-Wing offer, and the private hop to this hub boot.
use super::{Error, Key, Message, MAX_FRAME};
use alloc::vec::Vec;
use core::net::{SocketAddr, SocketAddrV4, SocketAddrV6};
use serde::{Deserialize, Serialize};

pub const PUNCH: u8 = 23;
pub const RECEIPT: u8 = 24;
pub const LIFETIME: u64 = 20;
const EXT: &[u8; 4] = b"RVP1";

/// Exactly one UDP socket per address family. No DNS, port ranges or lists.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paths {
    pub v6: Option<SocketAddrV6>,
    pub v4: Option<SocketAddrV4>,
}

pub fn permitted(addr: SocketAddr) -> bool {
    if addr.port() < 1024 || !super::update::valid_hint(addr) {
        return false;
    }
    match addr {
        SocketAddr::V6(a) => {
            a.scope_id() == 0
                && a.flowinfo() == 0
                && !matches!(a.ip().segments(), [0x2002, ..] | [0x2001, 0, ..])
        }
        SocketAddr::V4(a) => !matches!(
            a.ip().octets(),
            [100, 64..=127, ..] | [192, 0, 0, _] | [192, 88, 99, _] | [198, 18..=19, ..]
        ),
    }
}
impl Paths {
    pub fn iter(&self) -> impl Iterator<Item = SocketAddr> {
        self.v6
            .map(SocketAddr::V6)
            .into_iter()
            .chain(self.v4.map(SocketAddr::V4))
    }
    pub fn add(&mut self, addr: SocketAddr) -> Result<(), Error> {
        if !permitted(addr) {
            return Err(Error::Identity);
        }
        match addr {
            SocketAddr::V6(a) if self.v6.is_none() => self.v6 = Some(a),
            SocketAddr::V4(a) if self.v4.is_none() => self.v4 = Some(a),
            _ => return Err(Error::Format),
        }
        Ok(())
    }
    pub fn valid(&self) -> bool {
        self.iter().all(permitted)
    }
    pub fn empty(&self) -> bool {
        self.v6.is_none() && self.v4.is_none()
    }
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Claim {
    pub nonce: Key,
    pub expires: u64,
    pub paths: Paths,
}
impl Message for Claim {
    const PURPOSE: u8 = 22;
}

impl Claim {
    pub fn check(&self, nonce: &Key, now: u64) -> Result<(), Error> {
        if self.nonce != *nonce {
            return Err(Error::Identity);
        }
        self.valid_at(now)
    }

    // The broker checks the offer nonce. The hub knows only the signed
    // ticket, and checks freshness and candidate bounds independently.
    pub(crate) fn valid_at(&self, now: u64) -> Result<(), Error> {
        // A short allowance for a clock difference between phone and broker.
        if self.expires <= now || self.expires - now > LIFETIME + 15 {
            return Err(Error::Expired);
        }
        if self.nonce == [0; 32] || !self.paths.valid() {
            return Err(Error::Identity);
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Punch {
    pub hub: Key,
    pub boot: Key,
    pub seq: u64,
    pub node: Key,
    pub claim: Claim,
}
impl Message for Punch {
    const PURPOSE: u8 = PUNCH;
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Receipt {
    pub hub: Key,
    pub boot: Key,
    pub seq: u64,
    pub node: Key,
    pub nonce: Key,
    pub paths: Paths,
}
impl Message for Receipt {
    const PURPOSE: u8 = RECEIPT;
}

/// Signed by the lease issuer and safe to carry alongside the sealed cache.
#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Routes {
    pub hub: Key,
    pub node: Key,
    pub nonce: Key,
    pub expires: u64,
    pub paths: Paths,
}
impl Message for Routes {
    const PURPOSE: u8 = 25;
}

/// Keep the exact existing signed X-Wing frames, including AEAD AAD. Opt-in
/// callers add a single detached, independently signed routing assertion.
pub fn attach(body: &[u8], proof: &[u8]) -> Result<Vec<u8>, Error> {
    if body.len() < 69
        || proof.len() < 69
        || body.len().saturating_add(proof.len()).saturating_add(6) > MAX_FRAME
    {
        return Err(Error::Format);
    }
    Ok([
        EXT.as_slice(),
        &(body.len() as u16).to_be_bytes(),
        body,
        proof,
    ]
    .concat())
}
pub fn split(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), Error> {
    if bytes.len() > MAX_FRAME {
        return Err(Error::Format);
    }
    let Some(rest) = bytes.strip_prefix(EXT) else {
        return Ok((bytes, None));
    };
    let (&[a, b], data) = rest.split_first_chunk::<2>().ok_or(Error::Format)?;
    let n = u16::from_be_bytes([a, b]) as usize;
    if n < 69 || n + 69 > data.len() {
        return Err(Error::Format);
    }
    Ok((&data[..n], Some(&data[n..])))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_lan_cgnat_or_reserved_destinations() {
        for addr in [
            "127.0.0.1:51820",
            "192.168.1.1:51820",
            "10.1.0.1:5555",
            "169.254.169.254:51820",
            "100.64.0.1:51820",
            "1.2.3.4:53",
            "[::1]:51820",
            "[::ffff:10.0.0.1]:34567",
            "[fe80::a]:1234",
            "[fc00::1]:50000",
            "[2002:7f00:1::]:5555",
            "224.0.0.1:1234",
        ] {
            assert!(!permitted(addr.parse().unwrap()), "{addr}");
        }
        let mut paths = Paths::default();
        for addr in ["192.0.2.2:49152", "[2001:db8::1]:45123"] {
            paths.add(addr.parse().unwrap()).unwrap();
            assert!(paths.add(addr.parse().unwrap()).is_err());
        }
        assert!(paths.valid());
    }
    #[test]
    fn frame_bounds_and_offer_binding() {
        let claim = Claim {
            nonce: [4; 32],
            expires: 116,
            paths: Paths::default(),
        };
        assert!(claim.check(&[3; 32], 100).is_err());
        assert!(claim.check(&[4; 32], 116).is_err());
        assert!(claim.check(&[4; 32], 80).is_err());
        let signed = claim.sign(&[2; 32]).unwrap();
        let frame = attach(&[9; 89], &signed).unwrap();
        for n in 4..6 + 89 + 69 {
            assert!(split(&frame[..n]).is_err());
        }
        let (body, proof) = split(&frame).unwrap();
        assert_eq!(body, &[9; 89]);
        let check = Claim::verify(proof.unwrap(), &crate::public(&[2; 32])).unwrap();
        assert!(check.check(&[4; 32], 100).is_ok());
        assert!(attach(&[0; MAX_FRAME], &signed).is_err());
    }
}
