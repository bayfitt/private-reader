//! Android transport for the private Reader. No device VPN or external daemon.
pub use reader_client::{DirectSession, Reader, Route, Stage};
#[cfg(target_os = "android")]
mod android;
pub mod bootstrap;
pub mod tcp;
pub mod transport;

#[cfg(all(test, unix))]
mod upgrade;
