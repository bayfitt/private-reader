#![deny(unsafe_op_in_unsafe_fn)]
#[cfg(target_os = "android")]
mod android;
pub mod client;
mod updates;
