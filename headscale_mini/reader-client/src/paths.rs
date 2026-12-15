//! The actual UDP file descriptors survive the signed onion rendezvous.
//! There is exactly one candidate socket per family, never a spray of ports.
use control_proto::punch::{Paths, permitted};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::net::UdpSocket;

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

    pub async fn gather(servers: Paths, hints: &[SocketAddr]) -> (Self, Paths) {
        let native = hints.iter().copied().find(|e| e.is_ipv6() && permitted(*e));
        let (v6, v4) = tokio::join!(
            observe(servers.v6.map(SocketAddr::V6), native),
            observe(servers.v4.map(SocketAddr::V4), None)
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
) -> Option<(UdpSocket, SocketAddr)> {
    let peer = server.or(v6_route)?;
    let local = match peer {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    let stats = crate::diagnostics::udp(peer);
    let sock = UdpSocket::bind((local, 0))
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
