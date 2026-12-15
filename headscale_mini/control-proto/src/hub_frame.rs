//! One datagram on the isolated supervisor ↔ Hermit link. Both directions
//! carry the remote endpoint (sender on ingress, destination on egress).
//! This header is never accepted on a public socket. The transport must pin
//! the adjacent VM, check the channel's address policy, and authenticate the
//! enclosed protocol independently. It does not confer any authorization.
#![forbid(unsafe_code)]
use core::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

pub const PUBLIC: u8 = 0;
pub const BROKER: u8 = 1;
const MAGIC: &[u8; 4] = b"WGH1";
const FIXED: usize = 10;
/// The dedicated IPv4 TAP has MTU 1500. Allow the longest remote address.
pub const MAX_PAYLOAD: usize = 1500 - 20 - 8 - FIXED - 16;
pub const MAX_FRAME: usize = FIXED + 16 + MAX_PAYLOAD;

fn valid(channel: u8, addr: SocketAddr, len: usize) -> bool {
    if !(1..=MAX_PAYLOAD).contains(&len)
        || addr.port() == 0
        || addr.ip().is_unspecified()
        || addr.ip().is_multicast()
        || addr.ip().is_loopback()
    {
        return false;
    }
    match addr {
        SocketAddr::V4(v4) => matches!(channel, PUBLIC | BROKER) && !v4.ip().is_broadcast(),
        SocketAddr::V6(v6) => {
            channel == PUBLIC
                && v6.ip().to_ipv4_mapped().is_none()
                && v6.flowinfo() == 0
                && v6.scope_id() == 0
        }
    }
}

pub fn encode<'a>(
    channel: u8,
    remote: SocketAddr,
    payload: &[u8],
    buf: &'a mut [u8],
) -> Option<&'a [u8]> {
    if !valid(channel, remote, payload.len()) {
        return None;
    }
    let n = if remote.is_ipv4() { 4 } else { 16 };
    let bytes = buf.get_mut(..FIXED + n + payload.len())?;
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4] = if n == 4 { 4 } else { 6 };
    bytes[5] = channel;
    bytes[6..8].copy_from_slice(&remote.port().to_be_bytes());
    bytes[8..10].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    match remote {
        SocketAddr::V4(v) => bytes[FIXED..FIXED + 4].copy_from_slice(&v.ip().octets()),
        SocketAddr::V6(v) => bytes[FIXED..FIXED + 16].copy_from_slice(&v.ip().octets()),
    }
    bytes[FIXED + n..].copy_from_slice(payload);
    Some(bytes)
}

pub fn decode(bytes: &[u8]) -> Option<(u8, SocketAddr, &[u8])> {
    let h = bytes.get(..FIXED)?;
    if &h[..4] != MAGIC || bytes.len() > MAX_FRAME {
        return None;
    }
    let port = u16::from_be_bytes([h[6], h[7]]);
    let len = u16::from_be_bytes([h[8], h[9]]) as usize;
    let (ip, n) = match h[4] {
        4 => (
            Ipv4Addr::from(<[u8; 4]>::try_from(bytes.get(FIXED..FIXED + 4)?).ok()?).into(),
            4,
        ),
        6 => (
            Ipv6Addr::from(<[u8; 16]>::try_from(bytes.get(FIXED..FIXED + 16)?).ok()?).into(),
            16,
        ),
        _ => return None,
    };
    let remote = SocketAddr::new(ip, port);
    let payload = bytes.get(FIXED + n..)?;
    (payload.len() == len && valid(h[5], remote, len)).then_some((h[5], remote, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_framing_and_lengths() {
        for (lane, remote) in [
            (PUBLIC, "192.0.2.7:61342"),
            (PUBLIC, "[2001:db8::12]:49991"),
            (BROKER, "10.0.2.15:9000"),
        ] {
            for len in [1, 28, 148, 1280, MAX_PAYLOAD] {
                let address = remote.parse().unwrap();
                let mut buf = [0; MAX_FRAME + 1];
                let payload = &[0x31; MAX_PAYLOAD][..len];
                let frame = encode(lane, address, payload, &mut buf).unwrap();
                assert_eq!(decode(frame), Some((lane, address, payload)));
                let n = frame.len();
                for i in 0..n {
                    assert!(decode(&frame[..i]).is_none());
                }
                assert!(decode(&buf[..=n]).is_none());
                assert!(encode(lane, address, payload, &mut buf[..n - 1]).is_none());
            }
        }
    }

    #[test]
    fn malformed_headers_and_ambiguous_destinations() {
        let mut buf = [0; MAX_FRAME];
        let addr = "10.0.2.15:9000".parse().unwrap();
        assert!(encode(BROKER, addr, &[], &mut buf).is_none());
        assert!(encode(BROKER, addr, &[0; MAX_PAYLOAD + 1], &mut buf).is_none());
        for (lane, addr) in [
            (2, "10.0.2.15:9000"),
            (PUBLIC, "0.0.0.0:53"),
            (PUBLIC, "127.0.0.1:9000"),
            (PUBLIC, "[::ffff:10.0.2.15]:9000"),
            (BROKER, "[2001:db8::1]:9000"),
            (PUBLIC, "10.0.2.2:0"),
        ] {
            assert!(encode(lane, addr.parse().unwrap(), b"x", &mut buf).is_none());
        }
        for i in [0, 1, 2, 3, 4, 5, 8, 9] {
            let len = encode(BROKER, addr, b"PRC1", &mut buf).unwrap().len();
            buf[i] ^= 0xff;
            assert!(decode(&buf[..len]).is_none());
        }
    }
}
