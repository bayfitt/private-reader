# Krilla 0.8.2

This directory carries the upstream `krilla` crate from
`https://github.com/LaurenzV/krilla` at commit
`3ffdf0588cf98050aad6edba51ca70162e1fb5b5` (crate directory
`crates/krilla`). It remains licensed under the upstream `MIT OR Apache-2.0`
license expression; see `LICENSE-MIT` and `LICENSE-APACHE`.

The local patch adds `Document::finish_with_max_size`, which rejects a
serialized chunk-size estimate above a caller-provided ceiling before
allocating Krilla's final PDF byte vector. The original `finish` behavior is
unchanged.
