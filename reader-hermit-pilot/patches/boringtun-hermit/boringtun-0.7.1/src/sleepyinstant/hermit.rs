//! Hermit has a monotonic `std::time::Instant` but is not a Unix target.
pub(crate) use std::time::Instant;
