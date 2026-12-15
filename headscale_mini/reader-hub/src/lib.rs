#![forbid(unsafe_code)]
pub mod catalog;
#[cfg(not(target_os = "hermit"))]
mod listeners;
#[cfg(not(target_os = "hermit"))]
mod reflection;
#[cfg(not(target_os = "hermit"))]
pub mod service;
#[cfg(target_os = "hermit")]
#[path = "service_hermit.rs"]
pub mod service;
pub mod web;
