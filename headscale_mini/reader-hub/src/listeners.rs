//! Receive only the two pre-bound WireGuard sockets from the host service.
//! The guest's private peer table connection never shares either socket.
use anyhow::{Result, bail, ensure};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SocketType, recvmsg,
    sockopt::{ipv6_v6only, socket_broadcast, socket_type},
};
use std::{
    io::IoSliceMut, mem::MaybeUninit, net::UdpSocket, os::unix::net::UnixStream, path::Path,
    time::Duration,
};
use wg_link::WIREGUARD_PORT;

fn receive(stream: &UnixStream) -> Result<[UdpSocket; 2]> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut bytes = [0u8; 4];
    let mut data = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut data);
    let result = recvmsg(
        stream,
        &mut [IoSliceMut::new(&mut bytes)],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC | RecvFlags::WAITALL,
    )?;
    ensure!(
        result.bytes == 4
            && bytes == *b"RWG1"
            && !result.flags.contains(rustix::net::ReturnFlags::CTRUNC),
        "invalid handoff"
    );
    let mut sockets = Vec::new();
    for msg in ancillary.drain() {
        let RecvAncillaryMessage::ScmRights(fds) = msg else {
            bail!("unexpected ancillary data")
        };
        for fd in fds {
            ensure!(
                socket_type(&fd)? == SocketType::DGRAM && !socket_broadcast(&fd)?,
                "expected unicast datagram sockets"
            );
            sockets.push(UdpSocket::from(fd));
        }
    }
    sockets
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected exactly two sockets"))
}

pub fn from_host(path: &Path) -> Result<(UdpSocket, UdpSocket)> {
    let [v4, v6] = receive(&UnixStream::connect(path)?)?;
    for (sock, is_v6) in [(&v4, false), (&v6, true)] {
        let local = sock.local_addr()?;
        ensure!(
            local.port() == WIREGUARD_PORT
                && local.is_ipv6() == is_v6
                && !local.ip().is_unspecified()
                && !local.ip().is_multicast()
                && !local.ip().is_loopback()
                && sock.peer_addr().is_err(),
            "wrong host binding"
        );
        sock.set_nonblocking(true)?;
        sock.set_write_timeout(Some(Duration::from_millis(10)))?;
    }
    ensure!(ipv6_v6only(&v6)?, "inherited IPv6 socket is not IPv6-only");
    Ok((v4, v6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
    use std::io::IoSlice;
    use std::os::fd::AsFd;
    #[test]
    fn requires_two_socket_rights_and_version_tag() -> Result<()> {
        let a = UdpSocket::bind("127.0.0.1:0")?;
        // This test covers descriptor count and the handoff tag. Keep it
        // independent of whether the runner exposes IPv6 loopback.
        let b = UdpSocket::bind("127.0.0.1:0")?;
        for (tag, n) in [(b"RWG1", 2usize), (b"RWG1", 1), (b"BAD!", 2)] {
            let (send, recv) = UnixStream::pair()?;
            let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
            let fds = [a.as_fd(), b.as_fd()];
            let mut ancillary = SendAncillaryBuffer::new(&mut storage);
            assert!(ancillary.push(SendAncillaryMessage::ScmRights(&fds[..n])));
            sendmsg(
                &send,
                &[IoSlice::new(tag)],
                &mut ancillary,
                SendFlags::empty(),
            )?;
            let accepted = receive(&recv);
            if tag == b"RWG1" && n == 2 {
                let [v4, v6] = accepted?;
                assert_eq!(v4.local_addr()?, a.local_addr()?);
                assert_eq!(v6.local_addr()?, b.local_addr()?);
            } else {
                assert!(accepted.is_err());
            }
        }
        Ok(())
    }
}
