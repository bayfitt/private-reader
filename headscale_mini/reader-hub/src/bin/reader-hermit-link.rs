//! Host-side UDP/WGH1 bridge for the reader hub.
//!
//! The private broker tuple stays fixed. The default adapter uses the Hermit
//! /30; READER_LINK_ASTERINAS=1 selects the same-vNIC Asterinas adapter. Public
//! UDP sockets are inherited from the existing supervisor via
//! READER_HUB_SOCKETS. Without that handoff it runs broker-only, which keeps
//! isolated labs from accidentally opening a public UDP path.
#![cfg_attr(target_os = "hermit", allow(dead_code))]
#![forbid(unsafe_code)]

#[cfg(not(target_os = "hermit"))]
mod host {
    use anyhow::{Context, Result, ensure};
    use control_proto::{
        hub_frame::{self, BROKER, PUBLIC},
        punch::{self, Paths},
        stun,
    };
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        net::{
            RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SocketType, recvmsg,
            sockopt::{ipv6_v6only, socket_broadcast, socket_type},
        },
    };
    use std::{
        env,
        io::IoSliceMut,
        mem::MaybeUninit,
        net::{Ipv4Addr, SocketAddr, UdpSocket},
        os::unix::net::UnixStream,
        path::Path,
        time::Duration,
    };

    const HUB_PORT: u16 = 51820;
    const MAX_PACKET: usize = hub_frame::MAX_PAYLOAD;
    const MAX_FRAME: usize = hub_frame::MAX_FRAME;
    const BROKER_ADDR: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
        Ipv4Addr::new(10, 0, 2, 15),
        9000,
    ));
    const HERMIT_ADAPTER: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
        Ipv4Addr::new(10, 0, 4, 2),
        HUB_PORT,
    ));
    const PRIVATE_BIND: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
        Ipv4Addr::new(10, 0, 2, 2),
        HUB_PORT,
    ));
    const HERMIT_ADAPTER_BIND: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
        Ipv4Addr::new(10, 0, 4, 1),
        HUB_PORT,
    ));
    const ASTERINAS_ADAPTER: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
        Ipv4Addr::new(10, 0, 2, 15),
        HUB_PORT,
    ));
    const ASTERINAS_ADAPTER_BIND: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
        Ipv4Addr::new(10, 0, 2, 2),
        HUB_PORT + 1,
    ));

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct AdapterLink {
        bind: SocketAddr,
        peer: SocketAddr,
        mode: &'static str,
    }

    const HERMIT_LINK: AdapterLink = AdapterLink {
        bind: HERMIT_ADAPTER_BIND,
        peer: HERMIT_ADAPTER,
        mode: "hermit",
    };
    const ASTERINAS_LINK: AdapterLink = AdapterLink {
        bind: ASTERINAS_ADAPTER_BIND,
        peer: ASTERINAS_ADAPTER,
        mode: "asterinas",
    };

    fn adapter_link(setting: Option<&str>) -> Result<AdapterLink> {
        match setting {
            None | Some("0") => Ok(HERMIT_LINK),
            Some("1") => Ok(ASTERINAS_LINK),
            Some(_) => anyhow::bail!("READER_LINK_ASTERINAS must be unset, 0, or 1"),
        }
    }

    fn valid_wireguard(packet: &[u8]) -> bool {
        (32..=MAX_PACKET).contains(&packet.len())
            && matches!(packet.get(..4), Some([1..=4, 0, 0, 0]))
    }

    fn is_stun_success(packet: &[u8]) -> bool {
        if packet.len() < 20 || packet.get(..2) != Some(&[1, 1]) {
            return false;
        }
        let body = u16::from_be_bytes([packet[2], packet[3]]) as usize;
        packet.len() == 20 + body
            && body % 4 == 0
            && packet.get(4..8) == Some(&[0x21, 0x12, 0xa4, 0x42])
    }

    fn is_configured_stun(address: SocketAddr, servers: &Paths) -> bool {
        servers.iter().any(|server| server == address)
    }

    fn private_frame(peer: SocketAddr, packet: &[u8]) -> bool {
        if peer.ip() != BROKER_ADDR.ip() || packet.len() > MAX_PACKET {
            return false;
        }
        if peer == BROKER_ADDR {
            packet.starts_with(b"PRC1")
        } else {
            (32768..=60999).contains(&peer.port()) && valid_wireguard(packet)
        }
    }

    fn public_ingress(peer: SocketAddr, packet: &[u8], servers: &Paths) -> bool {
        if !punch::permitted(peer) || packet.len() > MAX_PACKET || packet.starts_with(b"PRC1") {
            return false;
        }
        valid_wireguard(packet) || (is_configured_stun(peer, servers) && is_stun_success(packet))
    }

    fn guest_frame(channel: u8, remote: SocketAddr, packet: &[u8], servers: &Paths) -> bool {
        if packet.len() > MAX_PACKET {
            return false;
        }
        match channel {
            BROKER => private_frame(remote, packet),
            PUBLIC => {
                punch::permitted(remote)
                    && (valid_wireguard(packet)
                        || (is_configured_stun(remote, servers)
                            && stun::decode_binding_request(packet).is_ok()))
            }
            _ => false,
        }
    }

    fn parse_stun_servers() -> Result<Paths> {
        let mut servers = Paths::default();
        if let Some(raw) = env::var_os("READER_STUN_SERVERS") {
            let raw = raw
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid STUN server configuration"))?;
            if !raw.is_empty() {
                for value in raw.split(',') {
                    let address: SocketAddr =
                        value.trim().parse().context("invalid STUN server")?;
                    servers
                        .add(address)
                        .map_err(|_| anyhow::anyhow!("invalid STUN server set"))?;
                }
            }
        }
        Ok(servers)
    }

    fn receive_handoff(stream: &UnixStream) -> Result<[UdpSocket; 2]> {
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut tag = [0u8; 4];
        let mut data = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut data);
        let result = recvmsg(
            stream,
            &mut [IoSliceMut::new(&mut tag)],
            &mut ancillary,
            RecvFlags::CMSG_CLOEXEC | RecvFlags::WAITALL,
        )?;
        ensure!(
            result.bytes == tag.len()
                && tag == *b"RWG1"
                && !result.flags.contains(rustix::net::ReturnFlags::CTRUNC),
            "invalid public socket handoff"
        );
        let mut sockets = Vec::with_capacity(2);
        for message in ancillary.drain() {
            let RecvAncillaryMessage::ScmRights(fds) = message else {
                anyhow::bail!("unexpected socket handoff data")
            };
            for fd in fds {
                ensure!(
                    socket_type(&fd)? == SocketType::DGRAM && !socket_broadcast(&fd)?,
                    "expected unicast UDP handoff sockets"
                );
                sockets.push(UdpSocket::from(fd));
            }
        }
        sockets
            .try_into()
            .map_err(|_| anyhow::anyhow!("expected two public UDP sockets"))
    }

    fn public_sockets(path: &Path) -> Result<(UdpSocket, UdpSocket)> {
        let stream = UnixStream::connect(path).context("connect public socket handoff")?;
        let [ipv4, ipv6] = receive_handoff(&stream)?;
        for (socket, is_v6) in [(&ipv4, false), (&ipv6, true)] {
            let local = socket.local_addr()?;
            ensure!(
                local.port() == HUB_PORT
                    && local.is_ipv6() == is_v6
                    && !local.ip().is_unspecified()
                    && !local.ip().is_multicast()
                    && !local.ip().is_loopback()
                    && socket.peer_addr().is_err(),
                "invalid public UDP listener handoff"
            );
            socket.set_nonblocking(true)?;
            socket.set_write_timeout(Some(Duration::from_millis(10)))?;
        }
        ensure!(
            ipv6_v6only(&ipv6)?,
            "inherited IPv6 listener is not v6-only"
        );
        Ok((ipv4, ipv6))
    }

    fn recoverable(error: &std::io::Error) -> bool {
        matches!(
            error.kind(),
            std::io::ErrorKind::Interrupted
                | std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::HostUnreachable
                | std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::AddrNotAvailable
        )
    }

    fn timeout(wait: Duration) -> Timespec {
        Timespec {
            tv_sec: wait.as_secs().try_into().unwrap_or(i64::MAX),
            tv_nsec: wait.subsec_nanos().into(),
        }
    }

    fn poll_ready(sockets: &[&UdpSocket], wait: Duration) -> Result<Vec<bool>> {
        let mut fds: Vec<_> = sockets
            .iter()
            .map(|socket| PollFd::new(*socket, PollFlags::IN))
            .collect();
        let interval = timeout(wait);
        loop {
            match poll(&mut fds, Some(&interval)) {
                Ok(_) => break,
                Err(error) if error == rustix::io::Errno::INTR => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(fds
            .iter()
            .map(|fd| {
                fd.revents()
                    .intersects(PollFlags::IN | PollFlags::ERR | PollFlags::HUP)
            })
            .collect())
    }

    fn receive_one(
        socket: &UdpSocket,
        ready: bool,
        buffer: &mut [u8],
    ) -> std::io::Result<Option<(usize, SocketAddr)>> {
        if !ready {
            return Ok(None);
        }
        match socket.recv_from(buffer) {
            Ok(result) => Ok(Some(result)),
            Err(error) if recoverable(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn encode_to_adapter(socket: &UdpSocket, channel: u8, remote: SocketAddr, packet: &[u8]) {
        let mut frame = [0; MAX_FRAME];
        if let Some(frame) = hub_frame::encode(channel, remote, packet, &mut frame) {
            let _ = socket.send(frame);
        }
    }

    fn route_guest_frame(
        bytes: &[u8],
        private: &UdpSocket,
        public4: Option<&UdpSocket>,
        public6: Option<&UdpSocket>,
        servers: &Paths,
    ) {
        if bytes.len() > MAX_FRAME {
            return;
        }
        let Some((channel, remote, packet)) = hub_frame::decode(bytes) else {
            return;
        };
        if !guest_frame(channel, remote, packet, servers) {
            return;
        }
        let socket = match (channel, remote) {
            (BROKER, SocketAddr::V4(_)) => Some(private),
            (PUBLIC, SocketAddr::V4(_)) => public4,
            (PUBLIC, SocketAddr::V6(_)) => public6,
            _ => None,
        };
        if let Some(socket) = socket {
            let _ = socket.send_to(packet, remote);
        }
    }

    fn serve(
        public: Option<(UdpSocket, UdpSocket)>,
        servers: Paths,
        link: AdapterLink,
    ) -> Result<()> {
        let private = UdpSocket::bind(PRIVATE_BIND).context("bind private broker relay")?;
        private.set_nonblocking(true)?;
        private.set_write_timeout(Some(Duration::from_millis(10)))?;

        let adapter = UdpSocket::bind(link.bind).context("bind WGH1 adapter")?;
        adapter
            .connect(link.peer)
            .context("connect pinned WGH1 adapter")?;
        adapter.set_nonblocking(true)?;
        adapter.set_write_timeout(Some(Duration::from_millis(10)))?;

        let public4 = public.as_ref().map(|pair| &pair.0);
        let public6 = public.as_ref().map(|pair| &pair.1);
        let mut inputs: Vec<&UdpSocket> = vec![&private, &adapter];
        if let Some(socket) = public4 {
            inputs.push(socket);
        }
        if let Some(socket) = public6 {
            inputs.push(socket);
        }
        eprintln!(
            "reader-hermit-link: WGH1 adapter ready; mode={}; public={}",
            link.mode,
            if public.is_some() {
                "inherited"
            } else {
                "disabled"
            }
        );

        let mut buffer = [0; MAX_FRAME + 1];
        loop {
            let ready = poll_ready(&inputs, Duration::from_millis(100))?;
            // The order of entries is private, adapter, then inherited v4/v6.
            if let Some((len, peer)) = receive_one(&private, ready[0], &mut buffer)?
                && private_frame(peer, &buffer[..len])
            {
                encode_to_adapter(&adapter, BROKER, peer, &buffer[..len]);
            }

            if let Some((len, peer)) = receive_one(&adapter, ready[1], &mut buffer)?
                && peer == link.peer
            {
                route_guest_frame(&buffer[..len], &private, public4, public6, &servers);
            }

            if let Some(socket) = public4
                && let Some((len, peer)) =
                    receive_one(socket, ready.get(2).copied().unwrap_or(false), &mut buffer)?
                && public_ingress(peer, &buffer[..len], &servers)
            {
                encode_to_adapter(&adapter, PUBLIC, peer, &buffer[..len]);
            }

            if let Some(socket) = public6
                && let Some((len, peer)) =
                    receive_one(socket, ready.get(3).copied().unwrap_or(false), &mut buffer)?
                && public_ingress(peer, &buffer[..len], &servers)
            {
                encode_to_adapter(&adapter, PUBLIC, peer, &buffer[..len]);
            }
        }
    }

    pub fn main() -> Result<()> {
        ensure!(
            env::args_os().len() == 1,
            "usage: reader-hermit-link (configuration is environment-only)"
        );
        let public = match env::var_os("READER_HUB_SOCKETS") {
            Some(path) => Some(public_sockets(Path::new(&path))?),
            None => None,
        };
        let servers = parse_stun_servers()?;
        let mode = match env::var("READER_LINK_ASTERINAS") {
            Ok(value) => Some(value),
            Err(env::VarError::NotPresent) => None,
            Err(env::VarError::NotUnicode(_)) => {
                anyhow::bail!("invalid READER_LINK_ASTERINAS mode")
            }
        };
        serve(public, servers, adapter_link(mode.as_deref())?)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn wg_packet(kind: u8) -> [u8; 32] {
            let mut packet = [0; 32];
            packet[0] = kind;
            packet
        }

        fn stun_servers() -> Paths {
            let mut servers = Paths::default();
            servers.add("192.0.2.5:3478".parse().unwrap()).unwrap();
            servers
                .add("[2001:db8:421::5]:3478".parse().unwrap())
                .unwrap();
            servers
        }

        #[test]
        fn private_control_and_relay_are_disjoint_and_pinned() {
            let wg = wg_packet(4);
            let control = b"PRC1signed-control";
            assert!(private_frame(BROKER_ADDR, control));
            assert!(!private_frame(BROKER_ADDR, &wg));
            assert!(private_frame("10.0.2.15:32768".parse().unwrap(), &wg));
            assert!(private_frame("10.0.2.15:60999".parse().unwrap(), &wg));
            for (peer, packet) in [
                ("10.0.2.15:32767", wg.as_slice()),
                ("10.0.2.15:61000", wg.as_slice()),
                ("10.0.2.15:32768", control.as_slice()),
                ("10.0.2.16:32768", wg.as_slice()),
                ("192.0.2.15:9000", control.as_slice()),
            ] {
                assert!(!private_frame(peer.parse().unwrap(), packet));
            }
        }

        #[test]
        fn public_channel_rejects_private_reserved_and_non_wireguard_destinations() {
            let servers = stun_servers();
            let wg = wg_packet(1);
            for address in [
                "10.0.2.15:51820",
                "127.0.0.1:51820",
                "192.168.1.1:51820",
                "169.254.169.254:51820",
                "100.64.0.1:51820",
                "[::1]:51820",
                "[fe80::1]:51820",
                "[fc00::1]:51820",
                "[::ffff:192.0.2.1]:51820",
            ] {
                assert!(!guest_frame(
                    PUBLIC,
                    address.parse().unwrap(),
                    &wg,
                    &servers
                ));
            }
            assert!(!guest_frame(
                PUBLIC,
                "192.0.2.8:51820".parse().unwrap(),
                b"plain",
                &servers
            ));
            assert!(!guest_frame(
                PUBLIC,
                "192.0.2.8:51820".parse().unwrap(),
                b"PRC1",
                &servers
            ));
            assert!(guest_frame(
                PUBLIC,
                "192.0.2.8:51820".parse().unwrap(),
                &wg,
                &servers
            ));
            assert!(!guest_frame(
                PUBLIC,
                "192.0.2.8:51820".parse().unwrap(),
                &wg_packet(5),
                &servers
            ));
        }

        #[test]
        fn only_configured_stun_requests_and_successes_cross_public_channel() {
            let servers = stun_servers();
            let server4: SocketAddr = "192.0.2.5:3478".parse().unwrap();
            let request = stun::encode_binding_request(&[9; 12]);
            assert!(guest_frame(PUBLIC, server4, &request, &servers));
            assert!(!guest_frame(
                PUBLIC,
                "192.0.2.6:3478".parse().unwrap(),
                &request,
                &servers
            ));
            assert!(!guest_frame(PUBLIC, server4, b"arbitrary", &servers));

            let tx = stun::decode_binding_request(&request).unwrap();
            let reply =
                stun::encode_binding_success(tx, "198.51.100.2:45678".parse().unwrap()).unwrap();
            assert!(public_ingress(server4, &reply, &servers));
            assert!(!public_ingress(
                "192.0.2.6:3478".parse().unwrap(),
                &reply,
                &servers
            ));
            assert!(!public_ingress(server4, &request, &servers));
        }

        #[test]
        fn frames_are_pinned_and_bounded_before_udp_routing() {
            let servers = stun_servers();
            let private = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut frame = [0; MAX_FRAME + 1];
            let wg = wg_packet(4);
            let encoded =
                hub_frame::encode(BROKER, "10.0.2.15:32768".parse().unwrap(), &wg, &mut frame)
                    .unwrap()
                    .to_vec();
            assert!(hub_frame::decode(&encoded).is_some());
            assert!(guest_frame(
                BROKER,
                "10.0.2.15:32768".parse().unwrap(),
                &wg,
                &servers
            ));
            assert!(!guest_frame(
                BROKER,
                "10.0.2.16:32768".parse().unwrap(),
                &wg,
                &servers
            ));
            assert_ne!(private.local_addr().unwrap().port(), HUB_PORT);
        }

        #[test]
        fn adapter_peer_and_link_bindings_stay_fixed() {
            assert_eq!(adapter_link(None).unwrap(), HERMIT_LINK);
            assert_eq!(adapter_link(Some("0")).unwrap(), HERMIT_LINK);
            assert_eq!(HERMIT_LINK.peer, "10.0.4.2:51820".parse().unwrap());
            assert_eq!(HERMIT_LINK.bind, "10.0.4.1:51820".parse().unwrap());
            assert_eq!(PRIVATE_BIND, "10.0.2.2:51820".parse().unwrap());
        }

        #[test]
        fn asterinas_adapter_uses_same_vnic_and_keeps_private_broker_tuple() {
            let link = adapter_link(Some("1")).unwrap();
            assert_eq!(link.mode, "asterinas");
            assert_eq!(link.bind, "10.0.2.2:51821".parse().unwrap());
            assert_eq!(link.peer, "10.0.2.15:51820".parse().unwrap());
            assert_eq!(PRIVATE_BIND, "10.0.2.2:51820".parse().unwrap());
            assert_eq!(BROKER_ADDR, "10.0.2.15:9000".parse().unwrap());
            assert!(adapter_link(Some("true")).is_err());
        }
    }
}

#[cfg(not(target_os = "hermit"))]
fn main() -> anyhow::Result<()> {
    host::main()
}

#[cfg(target_os = "hermit")]
fn main() {
    panic!("reader-hermit-link is a host-only binary");
}
