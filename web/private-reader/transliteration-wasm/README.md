# Reader transliteration WASM

This small `cdylib` wraps the vendored `sefaria-transliteration` crate for the
Private Reader PWA. It mirrors `src/transliteration.rs`: vowel-pointed Hebrew
is translated word by word, unresolved words are omitted, and cantillation
marks use the same source-syllable schema and frozen variant table.

## Build

From the repository root, with Rust and the `wasm32-unknown-unknown` target:

```sh
rustup target add wasm32-unknown-unknown
cargo test --locked --manifest-path web/private-reader/transliteration-wasm/Cargo.toml
cargo build --locked --release --target wasm32-unknown-unknown \
  --manifest-path web/private-reader/transliteration-wasm/Cargo.toml
cp web/private-reader/transliteration-wasm/target/wasm32-unknown-unknown/release/reader_transliteration_wasm.wasm \
  web/private-reader/transliteration.wasm
```

The built file is a static PWA asset; no server-side transliteration service or
runtime network request is required.

## ABI

- `reader_alloc(u32) -> u32` allocates a byte buffer.
- `reader_dealloc(u32, u32)` releases a buffer using its exact length.
- `reader_transliterate(u32, u32) -> u64` accepts UTF-8 Hebrew and returns
  `(output_len << 32) | output_ptr`. A zero return means the source is
  unpointed, unavailable, invalid, or produced no display text.

Input and output buffers are released with `reader_dealloc`. Output bytes are
UTF-8 and use the native renderer's transliteration casing and cantillation
display behavior.
