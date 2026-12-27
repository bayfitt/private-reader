# socket2 vendor note

This vendors `socket2` 0.6.7 from crates.io. `lib_other.rs` retains the
upstream Unix and Windows implementation for non-Hermit targets. Hermit uses
the separate `lib_hermit.rs` subset because Hermit is not a Unix target and
does not expose the full Unix socket ABI. The Hermit subset implements the
socket operations needed by this Reader's Tokio and Arti runtime; unsupported
options return `io::ErrorKind::Unsupported`.

Upstream source: https://github.com/rust-lang/socket2/tree/v0.6.7

The upstream `LICENSE-APACHE` and `LICENSE-MIT` files are retained unchanged.
