# Asterinas guest and offline verification

The broker runs in Asterinas under Firecracker. Hermit serves reading traffic separately. The guest needs a SHA-256 pin supplied by a trusted launcher for the read-only PuzzleFS root and a different writable ext2 disk for state. Never use an invitation, onion key or state disk as a build input.

## Pinned source

The [kernel runner](rebuild-kernel.sh) extracts a clean copy of [Asterinas](https://github.com/asterinas/asterinas/tree/44ea402b8c98b9845f7ff6250aed00d5ab7a3565), checks [linux_vdso](https://github.com/asterinas/linux_vdso/tree/8af571775a3d3a1df3e84fc9709b9d6b160c771a) and applies these patches in order.

1. [Seccomp](asterinas-seccomp.patch) adds the filter subset required by the broker.
2. [PuzzleFS](asterinas-puzzlefs.patch) adds the project’s linear block format, read-only VFS, manifest pin, chunk checks, packer, virtio-blk segment cap and bounded tests. The format is specific to this project. It does not mount arbitrary upstream PuzzleFS OCI images.
3. [Vectored I/O](asterinas-vectored-io.patch) supports the positional write flags used by the broker. Linux uses `0x10` for `RWF_APPEND` and `0x20` for `RWF_NOAPPEND`.
4. [IPv4 ICMP](asterinas-icmp.patch) limits the packet quote to its selected length.

These patches describe the integrated deployment. Standalone upstream submissions may include further changes and tests. The [generated OSDK lock](puzzle-run-base.lock) is separate from the historical seccomp-only lock.

## Build without a deployed disk

Use a Linux x86-64 build host with Rust stable, nightly-2026-11-16 and the Asterinas build prerequisites, including rust-src, the bare-metal target, OSDK prerequisites and Clippy. Use a fresh private build directory with ample space. For this OSDK revision, avoid the path component `src/` in the extraction path. Keep a clean VDSO checkout at the pinned revision.

The [broker flake](../headscale_mini/flake.nix) exposes `asterinas-init` and `firecracker-tools` for a configured builder. The following path also builds a separate probe binary for the two offline Arti boots. The locked broker script uses an offline Cargo cache. Populate that cache and install the `x86_64-unknown-linux-musl` target first.

```sh
# From headscale_mini. Set absolute paths outside this checkout.
cargo fetch --locked
cargo fetch --locked --manifest-path tools/puzzle-init/Cargo.toml
tests/asterinas/locked-broker.sh "$WORK/broker"
mkdir "$WORK/seed"
install -m555 "$WORK/broker/init" "$WORK/seed/init"
python3 deploy/mknewc.py "$WORK/seed" "$WORK/initramfs.cpio.gz" --epoch 1700000000
../reader-control-hardening/rebuild-kernel.sh "$ASTERINAS_DIR" "$VDSO_LIBRARY_DIR" \
    "$WORK/initramfs.cpio.gz" "$WORK/kernel"
iets build --json .#firecracker-tools
```

The seed archive is a kernel build input. The verification VM boots the pinned block root without passing an initrd to Firecracker.

## Pack and test with no network interface

Set `FIRECRACKER_TOOLS` to the pinned output containing `bin/firecracker` and `bin/jailer`. Install `snix-store` and build `reader-snix-export` with [the pinned Snix helper](../headscale_mini/deploy/install-snix-export). The test requires KVM, Python 3, e2fsprogs, cpio, gzip and coreutils. Supply independently checked SHA-256 digests of the kernel and packer. Different build paths and toolchains can change these two digests. Check the build and its provenance before trusting new values.

```sh
# From headscale_mini. OUT must be new.
tests/asterinas/candidate.sh --source "$FIRECRACKER_TOOLS" "$WORK/broker" \
    "$OUT" "$WORK/kernel" "$KERNEL_SHA256" "$PACKER_SHA256"
```

The runner checks the VMM pins and both supplied digests, imports a closure into an isolated Snix store, materializes it, compares the exported files and packs the same inputs twice. It runs seven production-root checks and two probe boots using a disposable state disk. The [verification report](../docs/verification.md) distinguishes the tested inputs from new source builds. Logs in the output directory can include a temporary onion address. Never publish the complete directory.

The older `make asterinas-image` pilot requires an external, separately pinned legacy ELF. It is not the bootstrap path for a public checkout.

## Bounded checks

In the patched kernel tree, run `kernel/libs/puzzlefs-format/rerun.sh models` with Kani installed. The default suite includes the superblock, extent and slice checks plus three fixed-array inode harnesses. `all` additionally enables the high-memory heap model. The differential tests compare the bounded model with the production validator. Their scope is limited to the tested bounds. They cannot establish arbitrary graph correctness, full kernel isolation or cryptographic security.
