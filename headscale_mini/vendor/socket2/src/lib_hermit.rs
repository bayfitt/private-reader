use std::ffi::c_int;

#[path = "sys/hermit.rs"]
mod sys;
mod sockaddr;
#[path = "socket_hermit.rs"]
mod socket;
#[path = "sockref_hermit.rs"]
mod sockref;

pub use sockaddr::{sa_family_t, socklen_t, SockAddr, SockAddrStorage};
pub use socket::{InterfaceIndexOrAddress, Socket};
pub use sockref::SockRef;

/// Domain for creating a socket.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Domain(pub(crate) c_int);

impl Domain {
    /// IPv4 communication (`AF_INET`).
    pub const IPV4: Domain = Domain(sys::AF_INET);
    /// IPv6 communication (`AF_INET6`).
    pub const IPV6: Domain = Domain(sys::AF_INET6);

    /// Returns the correct domain for the address.
    pub const fn for_address(address: std::net::SocketAddr) -> Domain {
        match address {
            std::net::SocketAddr::V4(_) => Domain::IPV4,
            std::net::SocketAddr::V6(_) => Domain::IPV6,
        }
    }
}

impl From<c_int> for Domain {
    fn from(value: c_int) -> Self { Self(value) }
}

impl From<Domain> for c_int {
    fn from(value: Domain) -> Self { value.0 }
}

/// Socket communication semantics.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Type(pub(crate) c_int);

impl Type {
    /// TCP stream socket.
    pub const STREAM: Type = Type(sys::SOCK_STREAM);
    /// UDP datagram socket.
    pub const DGRAM: Type = Type(sys::SOCK_DGRAM);

    /// Mark the new socket nonblocking at creation time.
    pub const fn nonblocking(self) -> Type { Type(self.0 | sys::SOCK_NONBLOCK) }
}

impl From<c_int> for Type {
    fn from(value: c_int) -> Self { Self(value) }
}

impl From<Type> for c_int {
    fn from(value: Type) -> Self { value.0 }
}

/// Protocol for a socket.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Protocol(pub(crate) c_int);

impl Protocol {
    /// TCP protocol.
    pub const TCP: Protocol = Protocol(sys::IPPROTO_TCP);
    /// UDP protocol.
    pub const UDP: Protocol = Protocol(sys::IPPROTO_UDP);
}

impl From<c_int> for Protocol {
    fn from(value: c_int) -> Self { Self(value) }
}

impl From<Protocol> for c_int {
    fn from(value: Protocol) -> Self { value.0 }
}

/// TCP keepalive parameters.
#[derive(Debug, Clone, Default)]
pub struct TcpKeepalive {
    pub(crate) time: Option<std::time::Duration>,
    pub(crate) interval: Option<std::time::Duration>,
    pub(crate) retries: Option<u32>,
}

impl TcpKeepalive {
    /// Create an empty keepalive configuration.
    pub const fn new() -> Self { Self { time: None, interval: None, retries: None } }
    /// Set the idle duration before keepalive probes begin.
    pub const fn with_time(mut self, time: std::time::Duration) -> Self {
        self.time = Some(time);
        self
    }
    /// Set the interval between probes.
    pub const fn with_interval(mut self, interval: std::time::Duration) -> Self {
        self.interval = Some(interval);
        self
    }
    /// Set the maximum number of probes.
    pub const fn with_retries(mut self, retries: u32) -> Self {
        self.retries = Some(retries);
        self
    }
}
