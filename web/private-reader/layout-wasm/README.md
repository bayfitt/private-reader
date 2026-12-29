# Reader screen layout WASM

This crate exposes the Android screen layout planner to the Private Reader
PWA. It calls `reader_gpu::reading::build_comments` and returns grouped
`reading::Document` placements. It does not call `print::paginate` and does not
claim parity with the separate native print planner.

## Build

The build target is wasm32-unknown-unknown. Cargo.lock pins the crate
dependencies; it does not select a Rust compiler. Use a Rust toolchain with
the wasm32-unknown-unknown target installed:

    cargo build --offline --locked --release --target wasm32-unknown-unknown --manifest-path web/private-reader/layout-wasm/Cargo.toml

This crate disables the root crate's default `gpu` feature. The selected build
toolchain must have the `wasm32-unknown-unknown` target installed. Rebuild the
WASM asset whenever the wrapper or shared planner changes.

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

The response has `schema: 1`, document `height`, and `rows`. Each row has a
zero-based top-level verse index, its reference, track number, row ordinal,
logical text, `x`, `baseline`, and horizontal `scale`. Rows are grouped by exact
`(verse, track, baseline)`; row ordinals are ordered by baseline within each
verse and track. Track 4 contains comment placements. Emphasis-split
placements are restored to logical source order by sorting their minimum
Rustybuzz glyph cluster byte offset; Hebrew text is not reversed according
to visual glyph order.

The screen planner loads the root crate's pinned font table through
Fonts::load(). The linked artifact includes the planner and generated code.
Using a smaller caller-supplied font set would require a root API change and
would need to preserve the Android planner's font coverage and digests.

The wrapper crate's original code is dual-licensed under MIT OR Apache-2.0.
The root planner and bundled font assets retain their own licenses and notices.
