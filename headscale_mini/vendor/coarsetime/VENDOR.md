This is the upstream `coarsetime` 0.1.39 crate (BSD-2-Clause); see `LICENSE`
and `Cargo.toml.orig` for its original license and package metadata.

The only source change is a `target_os = "hermit"` implementation of
`Instant::_now` in `src/instant.rs`. Rust's Hermit target does not set `cfg(unix)`,
so upstream's generic Unix fallback is not selected. The Hermit implementation
uses `std::time::Instant`, which the Rust standard library backs with Hermit's
monotonic clock, and converts elapsed nanoseconds from a process-local origin.
It adds one nanosecond so the initial value cannot collide with the crate's
zero-as-uninitialized cache marker.
All other platform implementations are unchanged.
