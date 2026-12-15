//! The actual UDP file descriptors survive the signed onion rendezvous.
//! There is exactly one candidate socket per family, never a spray of ports.
use control_proto::Key;
use control_proto::punch::{Paths, permitted};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::{io, sync::atomic::Ordering::Relaxed};
use tokio::net::UdpSocket;

// Both the signed registration and its verified cached lease carry this
// random offer nonce. Keep a local source port stable for that lease only.
// It's a routing hint, never an authenticator or a promise about the NAT.
fn preferred_port(nonce: &Key, v6: bool) -> u16 {
    // Dynamic range, skipping the hub's well-known listening port. Offset
    // the two families so a dual-stack bind cannot claim the IPv4 socket.
    let index = u16::from_be_bytes([nonce[0], nonce[1]]);
    let slot = (index ^ if v6 { 0x2000 } else { 0 }) & 0x3fff;
    let port = 49152 + slot;
    if port == wg_link::WIREGUARD_PORT {
        port + 1
    } else {
        port
    }
}

pub(super) async fn bind_for_lease(peer: SocketAddr, nonce: &Key) -> io::Result<UdpSocket> {
    let local = match peer {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    let stats = crate::diagnostics::udp(peer);
    let port = preferred_port(nonce, peer.is_ipv6());
    match UdpSocket::bind((local, port)).await {
        Ok(socket) => {
            stats.preferred.fetch_add(1, Relaxed);
            Ok(socket)
        }
        // Another app or a concurrent candidate may own that port. Never
        // set SO_REUSEPORT. Let the OS pick a free port exactly once.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::AddrInUse
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::AddrNotAvailable
            ) =>
        {
            let socket = UdpSocket::bind((local, 0)).await?;
            stats.ephemeral.fetch_add(1, Relaxed);
            Ok(socket)
        }
        Err(e) => Err(e),
    }
}

#[derive(Default)]
pub(crate) struct Sockets {
    pub v4: Option<UdpSocket>,
    pub v6: Option<UdpSocket>,
}

impl Sockets {
    pub fn take(&mut self, endpoint: SocketAddr) -> Option<UdpSocket> {
        if endpoint.is_ipv6() {
            self.v6.take()
        } else {
            self.v4.take()
        }
    }

    pub async fn gather(servers: Paths, hints: &[SocketAddr], nonce: &Key) -> (Self, Paths) {
        let native = hints.iter().copied().find(|e| e.is_ipv6() && permitted(*e));
        let (v6, v4) = tokio::join!(
            observe(servers.v6.map(SocketAddr::V6), native, nonce),
            observe(servers.v4.map(SocketAddr::V4), None, nonce)
        );
        let mut paths = Paths::default();
        let mut retain = |v: Option<(UdpSocket, SocketAddr)>| {
            v.and_then(|(sock, addr)| {
                paths.add(addr).ok()?;
                Some(sock)
            })
        };
        let sockets = Self {
            v4: retain(v4),
            v6: retain(v6),
        };
        (sockets, paths)
    }
}
async fn observe(
    server: Option<SocketAddr>,
    v6_route: Option<SocketAddr>,
    nonce: &Key,
) -> Option<(UdpSocket, SocketAddr)> {
    let peer = server.or(v6_route)?;
    let stats = crate::diagnostics::udp(peer);
    let sock = bind_for_lease(peer, nonce)
        .await
        .inspect_err(|e| stats.io_error(e))
        .ok()?;
    if let Some(server) = server {
        stats
            .probes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(addr) = crate::stun::discover_mapped_addr(&sock, server).await {
            if addr.is_ipv6() == server.is_ipv6() && permitted(addr) {
                stats
                    .observed
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Some((sock, addr));
            }
        }
    }
    // A UDP connect selects a route/source without transmitting anything.
    // Advertise only a usable global IPv6 source, never a local IPv4 guess.
    sock.connect(v6_route?)
        .await
        .inspect_err(|e| stats.io_error(e))
        .ok()?;
    let addr = sock.local_addr().ok()?;
    (addr.is_ipv6() && permitted(addr)).then_some((sock, addr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_lease_port_choices_are_dynamic_and_family_separated() {
        let mut nonce = [0; 32];
        let mut seen = std::collections::HashSet::new();
        for word in 0..=u16::MAX {
            nonce[..2].copy_from_slice(&word.to_be_bytes());
            let v4 = preferred_port(&nonce, false);
            let v6 = preferred_port(&nonce, true);
            assert_ne!(v4, v6);
            for port in [v4, v6] {
                assert!(port >= 49152);
                assert_ne!(port, wg_link::WIREGUARD_PORT);
                seen.insert(port);
            }
        }
        assert_eq!(seen.len(), 16383);
    }

    #[tokio::test]
    async fn busy_lease_port_falls_back_without_displacing_its_owner() -> io::Result<()> {
        let endpoint = SocketAddr::from(([127, 0, 0, 1], 51820));
        // Find a free preferred port without assuming an idle host.
        let (nonce, owner) = (0..=255u8)
            .find_map(|n| {
                let nonce = [n; 32];
                let port = preferred_port(&nonce, false);
                std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))
                    .ok()
                    .map(|sock| (nonce, sock))
            })
            .expect("no free test port");
        let port = owner.local_addr()?.port();
        let fallback = bind_for_lease(endpoint, &nonce).await?;
        assert_ne!(fallback.local_addr()?.port(), port);
        assert_eq!(owner.local_addr()?.port(), port);
        drop(owner);
        let retry = bind_for_lease(endpoint, &nonce).await?;
        assert_eq!(retry.local_addr()?.port(), port);
        Ok(())
    }
}
