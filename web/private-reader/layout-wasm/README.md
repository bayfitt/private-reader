# Reader screen layout WASM

This crate exposes the Android screen layout planner to the Private Reader
PWA. It calls `reader_gpu::reading::build_comments` and returns grouped
`reading::Document` placements. It does not call `print::paginate` and does not
claim parity with the separate native print planner.

## Build

The build target is `wasm32-unknown-unknown`. This release artifact was built on
Doran with rustc 1.99.1 (`58cf8f9c3`, 2026-10-13) and Cargo 1.99.1
(`5f94df478`, 2026-08-27). Build from the repository root with:

```sh
cargo build --offline --locked --release --target wasm32-unknown-unknown \
  --manifest-path web/private-reader/layout-wasm/Cargo.toml
```

This crate disables the root crate's default `gpu` feature. The selected build
toolchain must have the `wasm32-unknown-unknown` target installed.

The verified release artifact is 10,375,336 bytes (9.90 MiB), with SHA-256
`a28e6557cde30f24d0d84e2493da25b4905f3559d6f5db2fe657049b67584e70`.
Source evidence for that build:

- Wrapper `src/lib.rs`: `eee6387afa27eb6659171e10fbba28aa92f2ddf73ab246bfa2fe8f51dec0a305`.
- Wrapper `Cargo.toml`: `356b6952a505abce13b7339f1b0595b9b8b0d99222bc56dd8e5d64a10352d3a7`.
- Wrapper `Cargo.lock`: `a3d922d3e2b06e7461b78d5929dcebf6d4c5f24e3cc1408ea5d7050747fb4f82`.
- Shared planner `../../../src/reading/flow.rs`:
  `20821a030e94eb7dece0dc50a575aa62db11d70f0fa31da015ef5e39f26c7b5c`.

The artifact is the output of the command above using the recorded Doran
toolchain; changing the wrapper or planner source requires rebuilding and
updating this size and digest.

## C ABI

- `reader_alloc(u32) -> u32` allocates a byte buffer in WASM linear memory.
- `reader_dealloc(u32, u32)` frees a buffer with its exact original length.
- `reader_layout(u32, u32) -> u64` accepts UTF-8 JSON and returns
  `(output_len << 32) | output_ptr`. Zero means an invalid pointer or length,
  or a failed output allocation. Invalid JSON and unsupported input values
  return a JSON object with an `error` field.

Input is limited to 4,000,000 bytes; encoded output is limited to 8,000,000
bytes. The request allows at most 300 top-level verses, 300 comments, and 300
comment verses in aggregate. The request object accepts `layout`, `options`,
`verses`, and optional `comments`. `layout` uses the shared planner fields
`width`, `height`, `size`, `density`, `face`, `trope`, `hebrew_font`,
`english_font`, `columns`, and `theme`. `options` is the public
`reading::Options` JSON shape. `verses` uses the native `Verse` JSON shape. A
comment has `anchor`, optional `label`, and a `verses` array.

The response has `schema: 1`, the document `height`, and `rows`. Each row has a
zero-based top-level verse index, its reference, track number, row ordinal,
logical text, `x`, `baseline`, and horizontal `scale`. Rows are grouped by exact
`(verse, track, baseline)`; row ordinals are ordered by baseline within each
verse and track. Track 4 contains comment placements. Emphasis-split placements
are restored to logical source order by sorting their minimum Rustybuzz glyph
cluster byte offset; Hebrew text is not reversed according to visual glyph
order.

The screen planner loads the root crate's pinned font table through
`Fonts::load()`. The 18 root TTF assets total 9,301,540 raw bytes (8.87 MiB),
including 11 source fallback fonts totaling 6,893,144 bytes. The PWA's current
font files total 2,320,136 bytes (2.21 MiB). The linked artifact size above is
the measured result; link-time deduplication and generated code are included.
Using a smaller caller-supplied font set would require a root API change and
would need to preserve the Android planner's font coverage and digests.

The wrapper crate's original code is dual-licensed under MIT OR Apache-2.0.
The root planner and bundled font assets retain their own licenses and notices.
