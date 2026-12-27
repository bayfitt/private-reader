//! Borrowed socket handle for the Hermit socket2 subset.

use std::fmt;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::os::hermit::io::{AsFd, AsRawFd, FromRawFd};

use crate::Socket;

/// A non-owning socket reference.
pub struct SockRef<'a> {
    socket: ManuallyDrop<Socket>,
    _lifetime: PhantomData<&'a Socket>,
}

impl Deref for SockRef<'_> {
    type Target = Socket;

    fn deref(&self) -> &Self::Target { &self.socket }
}

impl<'a, S: AsFd> From<&'a S> for SockRef<'a> {
    fn from(socket: &'a S) -> Self {
        let fd = socket.as_fd().as_raw_fd();
        assert!(fd >= 0, "invalid file descriptor");
        // SAFETY: this wrapper never drops the `Socket`; its lifetime borrows `socket`.
        let socket = unsafe { Socket::from_raw_fd(fd) };
        Self { socket: ManuallyDrop::new(socket), _lifetime: PhantomData }
    }
}

impl fmt::Debug for SockRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SockRef").field("fd", &self.socket.as_raw_fd()).finish()
    }
}
