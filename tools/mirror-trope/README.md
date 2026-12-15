# Reader cantillation fonts

Run these commands at the Reader project root.

```sh
cargo run --locked --manifest-path tools/mirror-trope/Cargo.toml -- --write
cargo run --locked --manifest-path tools/mirror-trope/Cargo.toml -- --check
cargo test --locked --manifest-path tools/mirror-trope/Cargo.toml
cargo test --locked --test mirror_marks --test contracts
```

The Rust tool reads the two pinned original Latin faces and the historical
`*-donor.ttf` outlines in `assets/font-sources`, with Ezra SIL SR as a fallback.
The donor files are build inputs only. The Reader uses the unmodified
`SILEOT.ttf` and `SILEOTSR.ttf` from [SIL's release](https://software.sil.org/ezra/)
for Hebrew. The tool never overwrites either Hebrew face or uses a previously
generated Latin face as input. The check recomputes both outputs in memory
and compares the actual bytes and the packaged font manifest.

* The 345 letter combinations keep their assignments in `assets/variants.json`. Each cantillation sign is reflected horizontally about its own bounds, including individual signs in a stack. The base letter, advance, and placement stay fixed. Each reversed contour keeps its winding.
* Less common stacks use U+EA00 plus the offset of the mark from U+0591. The supported signs are U+0591 through U+05AF and U+05BD. These private glyphs have zero advance. OpenType GDEF and GPOS handle their classification and attachment. The Reader controls the mapping.
* Hebrew text and fonts stay unchanged. Turning cantillation off selects the plain Latin track for drawing and copying. Accented Latin letters remain intact. Eligibility for transliteration is stored separately in the library.
* The preserved historical FontTools source in `assets/font-sources` documents how the original faces were made. Only the generated fonts and metadata needed for display belong in the APK. See the project font licenses for redistribution terms.
