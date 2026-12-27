# Local patch notes

This directory contains `dirs-sys` 0.5.0 from crates.io. Its upstream MIT and
Apache-2.0 notices are retained alongside the source.

The local change adds a `target_os = "hermit"` implementation. Hermit does not
set Rust's `unix` cfg, so upstream `dirs-sys` exposes no directory functions
while `dirs` still selects its generic non-Windows implementation. The Hermit
implementation reads `HOME` when present and reports XDG user directories as
unavailable. Arti's `fs-mistrust` dependency needs these symbols even though
the Reader guest uses explicitly configured, in-memory Arti state.
