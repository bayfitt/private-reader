//! Address ABI bindings for the Hermit socket2 subset.

use std::net::{Ipv4Addr, Ipv6Addr};

pub(crate) use std::ffi::c_int;
pub(crate) use libc::{
    in6_addr, in_addr, sa_family_t, sockaddr, sockaddr_in, sockaddr_in6, sockaddr_storage,
    socklen_t, AF_INET, AF_INET6, IPPROTO_TCP, IPPROTO_UDP, SOCK_DGRAM, SOCK_STREAM,
};

pub(crate) const SOCK_NONBLOCK: c_int = libc::SOCK_NONBLOCK;

pub(crate) const fn to_in_addr(addr: &Ipv4Addr) -> in_addr {
    in_addr { s_addr: u32::from_ne_bytes(addr.octets()) }
}

pub(crate) fn from_in_addr(addr: in_addr) -> Ipv4Addr {
    Ipv4Addr::from(addr.s_addr.to_ne_bytes())
}

pub(crate) const fn to_in6_addr(addr: &Ipv6Addr) -> in6_addr {
    in6_addr { s6_addr: addr.octets() }
}

pub(crate) fn from_in6_addr(addr: in6_addr) -> Ipv6Addr {
    Ipv6Addr::from(addr.s6_addr)
}
