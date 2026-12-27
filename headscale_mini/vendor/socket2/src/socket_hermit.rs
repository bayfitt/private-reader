//! Hermit socket operations used by Tokio and Arti.

use std::ffi::c_void;
use std::io;
use std::mem::{size_of, ManuallyDrop};
use std::net::{self, Ipv4Addr, Shutdown};
use std::os::hermit::io::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::time::Duration;

use crate::{Domain, Protocol, SockAddr, TcpKeepalive, Type};

const UNSUPPORTED: &str = "socket option is not exposed by the Hermit socket ABI";

/// A local interface identifier. Hermit currently supports only the address form.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum InterfaceIndexOrAddress {
    /// Interface index.
    Index(u32),
    /// IPv4 address assigned to an interface.
    Address(Ipv4Addr),
}

/// An owned Hermit socket handle.
pub struct Socket {
    inner: OwnedFd,
}

impl std::fmt::Debug for Socket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Socket").field("fd", &self.as_raw_fd()).finish()
    }
}

impl Socket {
    /// Create a socket with the requested domain, type, and protocol.
    pub fn new(domain: Domain, ty: Type, protocol: Option<Protocol>) -> io::Result<Socket> {
        let fd = cvt(unsafe {
            libc::socket(domain.0, ty.0 | libc::SOCK_CLOEXEC, protocol.map_or(0, |p| p.0))
        })?;
        // SAFETY: `socket` returned a newly owned descriptor.
        Ok(Socket { inner: unsafe { OwnedFd::from_raw_fd(fd) } })
    }

    /// Create a socket without adding close-on-exec flags.
    pub fn new_raw(domain: Domain, ty: Type, protocol: Option<Protocol>) -> io::Result<Socket> {
        let fd = cvt(unsafe { libc::socket(domain.0, ty.0, protocol.map_or(0, |p| p.0)) })?;
        // SAFETY: `socket` returned a newly owned descriptor.
        Ok(Socket { inner: unsafe { OwnedFd::from_raw_fd(fd) } })
    }

    /// Bind this socket to a local address.
    pub fn bind(&self, address: &SockAddr) -> io::Result<()> {
        cvt(unsafe {
            libc::bind(
                self.as_raw_fd(),
                address.as_ptr().cast::<libc::sockaddr>(),
                address.len(),
            )
        }).map(|_| ())
    }

    /// Connect to a remote address.
    pub fn connect(&self, address: &SockAddr) -> io::Result<()> {
        cvt(unsafe {
            libc::connect(
                self.as_raw_fd(),
                address.as_ptr().cast::<libc::sockaddr>(),
                address.len(),
            )
        }).map(|_| ())
    }

    /// Mark the socket as listening.
    pub fn listen(&self, backlog: i32) -> io::Result<()> {
        cvt(unsafe { libc::listen(self.as_raw_fd(), backlog) }).map(|_| ())
    }

    /// Return the local address.
    pub fn local_addr(&self) -> io::Result<SockAddr> {
        // SAFETY: on success, getsockname returns an initialized sockaddr with
        // a matching family and length; errors are propagated without construction.
        unsafe {
            SockAddr::try_init(|storage, len| {
                cvt(unsafe {
                    // SAFETY: `try_init` supplies valid writable storage and length
                    // pointers; `self` holds a live socket descriptor.
                    libc::getsockname(
                        self.as_raw_fd(),
                        storage.cast::<libc::sockaddr>(),
                        len,
                    )
                })
            })
        }.map(|(_, address)| address)
    }

    /// Return the connected peer address.
    pub fn peer_addr(&self) -> io::Result<SockAddr> {
        // SAFETY: on success, getpeername returns an initialized sockaddr with
        // a matching family and length; errors are propagated without construction.
        unsafe {
            SockAddr::try_init(|storage, len| {
                cvt(unsafe {
                    // SAFETY: `try_init` supplies valid writable storage and length
                    // pointers, and `self` holds a live socket descriptor. On success,
                    // getpeername fills those outputs; errors skip address construction.
                    libc::getpeername(
                        self.as_raw_fd(),
                        storage.cast::<libc::sockaddr>(),
                        len,
                    )
                })
            })
        }.map(|(_, address)| address)
    }

    /// Set nonblocking mode.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        let fd = self.as_raw_fd();
        let flags = cvt(unsafe { libc::fcntl(fd, libc::F_GETFL, 0) })?;
        let next = if nonblocking { flags | libc::O_NONBLOCK } else { flags & !libc::O_NONBLOCK };
        cvt(unsafe { libc::fcntl(fd, libc::F_SETFL, next) }).map(|_| ())
    }

    /// Query nonblocking mode.
    pub fn nonblocking(&self) -> io::Result<bool> {
        let flags = cvt(unsafe { libc::fcntl(self.as_raw_fd(), libc::F_GETFL, 0) })?;
        Ok(flags & libc::O_NONBLOCK != 0)
    }

    /// Retrieve a pending socket error.
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        let error: i32 = get_option(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_ERROR)?;
        Ok((error != 0).then(|| io::Error::from_raw_os_error(error)))
    }

    /// Set address reuse.
    pub fn set_reuse_address(&self, value: bool) -> io::Result<()> {
        set_int_option(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_REUSEADDR, value as i32)
    }

    /// Query address reuse.
    pub fn reuse_address(&self) -> io::Result<bool> {
        Ok(get_option::<i32>(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_REUSEADDR)? != 0)
    }

    /// Set TCP keepalive.
    pub fn set_keepalive(&self, value: bool) -> io::Result<()> {
        set_int_option(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_KEEPALIVE, value as i32)
    }

    /// Query TCP keepalive.
    pub fn keepalive(&self) -> io::Result<bool> {
        Ok(get_option::<i32>(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_KEEPALIVE)? != 0)
    }

    /// Set the send buffer size.
    pub fn set_send_buffer_size(&self, size: usize) -> io::Result<()> {
        set_int_option(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, size.min(i32::MAX as usize) as i32)
    }

    /// Get the send buffer size.
    pub fn send_buffer_size(&self) -> io::Result<usize> {
        Ok(get_option::<i32>(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF)?.max(0) as usize)
    }

    /// Set the receive buffer size.
    pub fn set_recv_buffer_size(&self, size: usize) -> io::Result<()> {
        set_int_option(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVBUF, size.min(i32::MAX as usize) as i32)
    }

    /// Get the receive buffer size.
    pub fn recv_buffer_size(&self) -> io::Result<usize> {
        Ok(get_option::<i32>(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVBUF)?.max(0) as usize)
    }

    /// Set the IPv6-only mode.
    pub fn set_only_v6(&self, value: bool) -> io::Result<()> {
        set_int_option(self.as_raw_fd(), libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, value as i32)
    }

    /// Get the IPv6-only mode.
    pub fn only_v6(&self) -> io::Result<bool> {
        Ok(get_option::<i32>(self.as_raw_fd(), libc::IPPROTO_IPV6, libc::IPV6_V6ONLY)? != 0)
    }

    /// Set the TCP no-delay option.
    pub fn set_tcp_nodelay(&self, value: bool) -> io::Result<()> {
        set_int_option(self.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_NODELAY, value as i32)
    }

    /// Get the TCP no-delay option.
    pub fn tcp_nodelay(&self) -> io::Result<bool> {
        Ok(get_option::<i32>(self.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_NODELAY)? != 0)
    }

    /// Set a linger timeout.
    pub fn set_linger(&self, value: Option<Duration>) -> io::Result<()> {
        let linger = Linger {
            enabled: i32::from(value.is_some()),
            seconds: value.map_or(0, |duration| duration.as_secs().min(i32::MAX as u64) as i32),
        };
        set_option(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER, &linger)
    }

    /// Get the linger timeout.
    pub fn linger(&self) -> io::Result<Option<Duration>> {
        let value: Linger = get_option(self.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER)?;
        Ok((value.enabled != 0).then(|| Duration::from_secs(value.seconds.max(0) as u64)))
    }

    /// Get the IPv4 type-of-service value.
    pub fn tos_v4(&self) -> io::Result<u32> {
        Ok(get_option::<i32>(self.as_raw_fd(), libc::IPPROTO_IP, libc::IP_TOS)?.max(0) as u32)
    }

    /// Set the IPv4 type-of-service value.
    pub fn set_tos_v4(&self, value: u32) -> io::Result<()> {
        set_int_option(self.as_raw_fd(), libc::IPPROTO_IP, libc::IP_TOS, value.min(i32::MAX as u32) as i32)
    }

    /// Get the IPv6 traffic class. Hermit does not currently expose this ABI option.
    pub fn tclass_v6(&self) -> io::Result<u32> { Err(unsupported()) }

    /// Set the IPv6 traffic class. Hermit does not currently expose this ABI option.
    pub fn set_tclass_v6(&self, _value: u32) -> io::Result<()> { Err(unsupported()) }

    /// Set a reuse-port policy. Hermit does not currently expose this ABI option.
    pub fn set_reuse_port(&self, _value: bool) -> io::Result<()> { Err(unsupported()) }

    /// Query a reuse-port policy. Hermit does not currently expose this ABI option.
    pub fn reuse_port(&self) -> io::Result<bool> { Err(unsupported()) }

    /// Bind to a network device. Hermit does not currently expose this ABI option.
    pub fn bind_device(&self, _interface: Option<&[u8]>) -> io::Result<()> { Err(unsupported()) }

    /// Get the bound network device. Hermit does not currently expose this ABI option.
    pub fn device(&self) -> io::Result<Option<Vec<u8>>> { Err(unsupported()) }

    /// Set detailed TCP keepalive parameters. Hermit does not currently expose these ABI options.
    pub fn set_tcp_keepalive(&self, _value: &TcpKeepalive) -> io::Result<()> { Err(unsupported()) }

    /// Shut down one or both directions of the socket.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        let how = match how {
            Shutdown::Read => libc::SHUT_RD,
            Shutdown::Write => libc::SHUT_WR,
            Shutdown::Both => libc::SHUT_RDWR,
        };
        cvt(unsafe { libc::shutdown(self.as_raw_fd(), how) }).map(|_| ())
    }

    /// Duplicate this socket descriptor.
    pub fn try_clone(&self) -> io::Result<Socket> {
        let fd = cvt(unsafe { libc::dup(self.as_raw_fd()) })?;
        // SAFETY: dup returned a new owned descriptor.
        Ok(Socket { inner: unsafe { OwnedFd::from_raw_fd(fd) } })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Linger {
    enabled: i32,
    seconds: i32,
}

fn unsupported() -> io::Error { io::Error::new(io::ErrorKind::Unsupported, UNSUPPORTED) }

fn cvt(value: i32) -> io::Result<i32> {
    if value < 0 { Err(io::Error::last_os_error()) } else { Ok(value) }
}

fn set_int_option(fd: RawFd, level: i32, name: i32, value: i32) -> io::Result<()> {
    set_option(fd, level, name, &value)
}

fn set_option<T>(fd: RawFd, level: i32, name: i32, value: &T) -> io::Result<()> {
    cvt(unsafe {
        libc::setsockopt(
            fd,
            level,
            name,
            (value as *const T).cast::<c_void>(),
            size_of::<T>() as libc::socklen_t,
        )
    }).map(|_| ())
}

fn get_option<T: Copy + Default>(fd: RawFd, level: i32, name: i32) -> io::Result<T> {
    let mut value = T::default();
    let mut length = size_of::<T>() as libc::socklen_t;
    cvt(unsafe {
        libc::getsockopt(
            fd,
            level,
            name,
            (&mut value as *mut T).cast::<c_void>(),
            &mut length,
        )
    })?;
    Ok(value)
}

impl AsRawFd for Socket {
    fn as_raw_fd(&self) -> RawFd { self.inner.as_raw_fd() }
}

impl AsFd for Socket {
    fn as_fd(&self) -> BorrowedFd<'_> { self.inner.as_fd() }
}

impl FromRawFd for Socket {
    unsafe fn from_raw_fd(fd: RawFd) -> Self {
        // SAFETY: caller upholds the `FromRawFd` contract.
        Self { inner: unsafe { OwnedFd::from_raw_fd(fd) } }
    }
}

impl IntoRawFd for Socket {
    fn into_raw_fd(self) -> RawFd { self.inner.into_raw_fd() }
}

macro_rules! into_std_socket {
    ($type:ty) => {
        impl From<Socket> for $type {
            fn from(socket: Socket) -> Self {
                // SAFETY: ownership of the valid descriptor transfers to the std type.
                unsafe { <$type>::from_raw_fd(socket.into_raw_fd()) }
            }
        }
        impl From<$type> for Socket {
            fn from(socket: $type) -> Self {
                // SAFETY: `into_raw_fd` transfers ownership of the valid descriptor.
                unsafe { Socket::from_raw_fd(socket.into_raw_fd()) }
            }
        }
    };
}

into_std_socket!(net::TcpStream);
into_std_socket!(net::TcpListener);
into_std_socket!(net::UdpSocket);

impl From<Socket> for OwnedFd {
    fn from(socket: Socket) -> Self { socket.inner }
}

impl From<OwnedFd> for Socket {
    fn from(inner: OwnedFd) -> Self { Self { inner } }
}

impl Socket {
    /// Borrow this socket's owned descriptor without taking ownership.
    pub(crate) fn borrow_owned(&self) -> BorrowedFd<'_> { self.inner.as_fd() }

    /// Construct a `Socket` from a raw descriptor for the internal SockRef wrapper.
    pub(crate) unsafe fn borrowed_from_raw(fd: RawFd) -> ManuallyDrop<Socket> {
        // SAFETY: the caller keeps the borrowed descriptor alive for the wrapper lifetime.
        ManuallyDrop::new(unsafe { Socket::from_raw_fd(fd) })
    }
}
