#![forbid(unsafe_code)]
pub mod catalog;
#[cfg(all(feature = "direct-hub", not(target_os = "hermit")))]
mod listeners;
#[cfg(all(feature = "direct-hub", not(target_os = "hermit")))]
mod reflection;
#[cfg(all(feature = "direct-hub", not(target_os = "hermit")))]
pub mod service;
#[cfg(all(feature = "direct-hub", target_os = "hermit"))]
#[path = "service_hermit.rs"]
pub mod service;
#[cfg(all(feature = "direct-hub", not(target_os = "hermit")))]
#[path = "service_hermit.rs"]
pub mod service_adapter;
#[cfg(feature = "direct-hub")]
pub mod web;
