# Host-side Snix-Castore snapshot pipeline

This pipeline copies an immutable Reader snapshot into a local Snix Castore on the release host, exports it again, and verifies the round trip before publishing a new candidate directory. Snix runs on the host only; it is not added to the Hermit guest or exposed as a service.

The Snix source revision is pinned in `headscale_mini/deploy/install-snix-export`. The installer builds `snix-store`, the existing Asterinas exporter, and the additive Hermit snapshot exporter from that clean checkout. It writes a local provenance sidecar containing the pinned revision plus SHA-256 digests for both `snix-store` and the Hermit snapshot exporter. Before invoking either tool, the importer checks that the installed files are owner-controlled regular files and match those recorded digests; it also asks the exporter to report the pinned source revision as a secondary check.

## Build the host tools

Use a clean Snix checkout at the revision pinned by the installer. From the Reader repository:

```sh
headscale_mini/deploy/install-snix-export /path/to/clean/snix
cargo build --locked -p reader-snapshot --bin reader-snapshot-verify
```

The installed Snix tools go under `$HOME/.local/bin`. The snapshot verifier is built by the Reader workspace and can be selected with `READER_SNAPSHOT_VERIFY`.

## Import and verify a candidate

Pass a trusted SHA-256 for `manifest.bin` from the release record. The wrapper also checks that the source is a read-only flat snapshot, verifies all shards before import, checks disk capacity, serializes wrapper writers, exports the content-addressed root, re-verifies it, and byte-compares the complete file inventory. The final candidate directory is read-only, and an existing destination is refused.

The snapshot root must contain `manifest.bin` and contiguous canonical `shard-000000.rkyv` files only. The Castore root and output parent must be under owner-only directories. Use a new output directory for each candidate.

```sh
PATH="$HOME/.local/bin:$PATH" \
READER_SNAPSHOT_VERIFY=/path/to/reader-snapshot-verify \
reader-hermit-pilot/deploy/hermit/import-snapshot-castore \
  --snapshot /private/releases/reader-snapshot \
  --manifest-sha256 "$TRUSTED_MANIFEST_SHA256" \
  --castore-root /private/state/reader-hermit-castore \
  --output /private/releases/reader-hermit-candidate
```

The importer configures local file-backed blob and chunk services plus local redb directory and path-info services. It does not use a remote Castore, guest state, application database, or public route. The `.writer.lock` serializes this wrapper; do not run another Snix writer against the same store at the same time.

The capacity gate reserves space for both Snix object copies and the exported candidate. Plan for about three times the snapshot size plus at least 64 MiB of headroom. The actual required space is checked immediately before import.

## Focused checks

The default Reader package test run exercises the manifest verifier’s trusted-pin, writable-input, symlink, extra-file, and corrupted-shard rejections. The Snix exporter has unit tests for canonical flat names, contiguous shards, executable files, and file-size bounds.

The opt-in `snix_castore_roundtrip` test requires the exact pinned Snix tools and local file/redb services. It uses a tiny generated two-shard snapshot, checks wrong-pin rejection before Castore creation, round-trip bytes, repeat-import CA identity, and refusal to overwrite. It is harness evidence only; a real release candidate still needs its trusted manifest SHA and production-corpus gate.

```sh
python3 -B reader-hermit-pilot/deploy/hermit/test_import_snapshot_castore.py
cargo test --locked --features builder -p reader-snapshot

PATH="$HOME/.local/bin:$PATH" \
READER_IMPORT_WRAPPER="$PWD/reader-hermit-pilot/deploy/hermit/import-snapshot-castore" \
READER_SNIX_BIN_DIR="$HOME/.local/bin" \
cargo test --locked --features builder -p reader-snapshot \
  --test snix_castore_roundtrip -- \
  --ignored --exact imports_and_exports_a_valid_snapshot_without_changing_bytes
```

Keep candidate receipts and manifest digests in private operator evidence. Do not place host paths, local Castore identities, or candidate hashes in public release documentation.
