//! Optional, nonblocking STUN on the actual data sockets. No resolver, external
//! default, extra listener, port lease, or dependency on the broker's address.
use anyhow::{Result, ensure};
use control_proto::{
    punch::Paths,
    stun::{self, TransactionId},
};
use std::{
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

struct Binding {
    server: SocketAddr,
    outstanding: Option<(TransactionId, Instant)>,
    known: Option<(SocketAddr, Instant)>,
    next: Instant,
}
pub(crate) struct Reflection {
    v6_bound: Option<SocketAddr>,
    bindings: Vec<Binding>,
}

impl Reflection {
    pub fn new(config: Option<&str>, v6: Option<&UdpSocket>) -> Result<Self> {
        let mut servers = Paths::default();
        if let Some(raw) = config {
            for value in raw.split(',') {
                let addr = value.trim().parse()?;
                ensure!(
                    servers.add(addr).is_ok(),
                    "expected one public STUN address per family"
                );
            }
        }
        let v6_bound = v6
            .map(UdpSocket::local_addr)
            .transpose()?
            .filter(|addr| control_proto::punch::permitted(*addr));
        let bindings = servers
            .iter()
            .map(|server| Binding {
                server,
                known: None,
                outstanding: None,
                next: Instant::now(),
            })
            .collect();
        Ok(Self { v6_bound, bindings })
    }
    pub fn service(&mut self, now: Instant, v4: &UdpSocket, v6: Option<&UdpSocket>) -> Paths {
        let mut paths = Paths::default();
        for binding in &mut self.bindings {
            if let Some((addr, _)) = binding.known.filter(|(_, until)| now < *until) {
                let _ = paths.add(addr);
            }
            if now < binding.next {
                continue;
            }
            binding.next = now + Duration::from_secs(3);
            let socket = if binding.server.is_ipv6() {
                v6
            } else {
                Some(v4)
            };
            if let Some(sock) = socket {
                let mut id = [0; 12];
                if getrandom::fill(&mut id).is_ok()
                    && sock
                        .send_to(&stun::encode_binding_request(&id), binding.server)
                        .is_ok()
                {
                    binding.outstanding = Some((id, now + Duration::from_secs(2)));
                }
            }
        }
        if let Some(addr) = self.v6_bound {
            let _ = paths.add(addr);
        }
        paths
    }
    pub fn consume(&mut self, from: SocketAddr, bytes: &[u8], now: Instant) -> bool {
        if !bytes.starts_with(&[1, 1]) || bytes.get(4..8) != Some(&[0x21, 0x12, 0xa4, 0x42]) {
            return false;
        }
        for b in &mut self.bindings {
            if from == b.server
                && let Some((id, until)) = b.outstanding
                && now < until
                && let Ok(mapped) = stun::decode_binding_success(bytes, &id)
                && mapped.is_ipv4() == from.is_ipv4()
                && control_proto::punch::permitted(mapped)
            {
                b.known = Some((mapped, now + Duration::from_secs(35)));
                b.outstanding = None;
                b.next = now + Duration::from_secs(15);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transaction_source_timeout_and_no_listener_when_disabled() -> Result<()> {
        let v4 = UdpSocket::bind("127.0.0.1:0")?;
        let t = Instant::now();
        let mut off = Reflection::new(None, None)?;
        assert!(off.service(t, &v4, None).empty());
        assert!(Reflection::new(Some("127.0.0.1:3478"), None).is_err());
        let server = "192.0.2.5:3478".parse()?;
        let mut r = Reflection::new(Some("192.0.2.5:3478"), None)?;
        r.bindings[0].outstanding = Some(([9; 12], t + Duration::from_secs(1)));
        let expected = "192.0.2.20:49100".parse()?;
        let pkt = stun::encode_binding_success([9; 12], expected).unwrap();
        assert!(!r.consume(server, &[1; 148], t));
        assert!(r.consume("192.0.2.6:3478".parse()?, &pkt, t));
        assert!(r.bindings[0].known.is_none());
        r.consume(server, &pkt, t);
        assert_eq!(r.service(t, &v4, None).iter().next(), Some(expected));
        r.bindings[0].next = t + Duration::from_secs(90);
        assert!(r.service(t + Duration::from_secs(40), &v4, None).empty());
        Ok(())
    }
}
