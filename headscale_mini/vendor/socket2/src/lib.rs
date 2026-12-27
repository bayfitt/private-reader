#![allow(clippy::needless_lifetimes)]
#![deny(missing_docs, missing_debug_implementations, rust_2018_idioms)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(test, deny(warnings))]
#![cfg_attr(target_os = "hermit", deny(unsafe_op_in_unsafe_fn))]
#![doc(test(attr(deny(warnings))))]

//! Utilities for creating and using sockets.
//!
//! This crate exposes advanced socket configuration for Unix and Windows,
//! plus a smaller Hermit backend for the Reader guest.

#[cfg(target_os = "hermit")]
include!("lib_hermit.rs");

#[cfg(not(target_os = "hermit"))]
include!("lib_other.rs");
