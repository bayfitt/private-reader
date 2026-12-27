# Local patch notes

This directory contains Cloudflare BoringTun 0.7.1 from crates.io, published
from upstream commit `051c9d47dc9c5cb36e461b7d36dcd673820dc98b`. The upstream
BSD-3-Clause license is retained in `LICENSE.md`.

The local delta in `src/sleepyinstant/mod.rs` selects `std::time` on Hermit.
Hermit does not set Rust's `unix` cfg, and BoringTun's wrapper otherwise has no
`inner::Instant` implementation for this target. The standard-library clock
keeps the same monotonic timer API required by the WireGuard protocol engine.
