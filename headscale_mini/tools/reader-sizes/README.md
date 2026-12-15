# Reader text sizes

Generate the Android `assets/text-sizes.bin` file whenever a signed corpus release changes. Use the trusted release manifest pin, a read-only snapshot directory and a fresh output path.

```sh
cargo test --locked --release
cargo run --locked --release -- "$SNAPSHOT" "$MANIFEST_SHA256" "$NEW_INDEX"
```

The command prints a JSON inventory and refuses to overwrite an existing file. The optional final argument `--samples` adds multipart reference names and lengths to the console report only. Keep that output private. For a reproducibility check, use a second fresh output path and run `cmp` on the two files. Supply the resulting index to the Reader asset directory before packaging the APK.

Sizes count the **decoded UTF-8 JSON bodies** of all passage parts, including all tracks and their markup. The library total excludes catalog/index bodies, compression, HTTP framing and tunnel overhead. Catalog and work metadata have separate counters. Each body must match the declared length and digest. A duplicate or unreachable part, missing link, invalid size, inconsistent section count or changed manifest aborts generation.

## Binary layout

All integers use big-endian byte order. The complete file is capped at 8 MiB.

| Region | Contents |
|---|---|
| 64-byte header | `PRSZ0001`, four u32 counts (catalogs, works, sections, parts), u64 text bytes, 32-byte manifest digest |
| 36 bytes per catalog | SHA-256, u32 response length |
| 64 bytes per work | SHA-256, u32 header length, u64 total index bytes, u64 text bytes, u32 absolute part-table offset, u32 part count, u32 section count |
| 4 bytes per part | u32 decoded body length |

Catalog and work rows are sorted by their full digest. Part lengths stay in signed index, section and part order, including multipart sections. Reader looks up the live work by its full digest. When it changes, Reader uses the actual object lengths that become available in the new version and omits the stale denominator. The table holds no text, account identifiers, keys or endpoints.
