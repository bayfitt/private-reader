#!/usr/bin/env bash
# Rebuild a patched PVH kernel from an upstream checkout and the matching VDSO.
# Inputs are read-only. WORK must be a new directory.
set -euo pipefail
base=$(dirname "$(realpath "$0")")
upstream=$(realpath "${1:?Asterinas git checkout}")
export VDSO_LIBRARY_DIR=$(realpath "${2:?linux_vdso git checkout}")
initrd=$(realpath "${3:?path to initramfs.cpio.gz}")
work=$(realpath -m "${4:?new directory for the build}")
rev=44ea402b8c98b9845f7ff6250aed00d5ab7a3565
vdso=8af571775a3d3a1df3e84fc9709b9d6b160c771a
git -C "$upstream" cat-file -e "$rev^{commit}"
[[ $(git -C "$VDSO_LIBRARY_DIR" rev-parse HEAD) == "$vdso" ]]
git -C "$VDSO_LIBRARY_DIR" diff --quiet HEAD -- vdso_x86_64.so
test -e "$initrd"
# Asterinas matches registry entries by truncating file!() at the first
# "src/". An earlier match makes an otherwise valid ELF panic before PID 1.
case "$work/" in *src/*) echo 'Select a build directory without src/ in its path' >&2; exit 2;; esac
mkdir "$work"
mkdir "$work/asterinas"
git -C "$upstream" archive "$rev" | tar -xf - -C "$work/asterinas"
cd "$work/asterinas"
for patch in seccomp puzzlefs vectored-io icmp; do
    git apply --check "$base/asterinas-$patch.patch"
    git apply "$base/asterinas-$patch.patch"
done
export RUSTUP_TOOLCHAIN=nightly-2026-11-16 CARGO_INCREMENTAL=0
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-3}
tools=${OSDK_TARGET_DIR:-"$work/tools"}
OSDK_LOCAL_DEV=1 CARGO_TARGET_DIR="$tools" cargo build --locked --manifest-path osdk/Cargo.toml --bin cargo-osdk
export PATH="$tools/debug:$PATH" CARGO_TARGET_DIR="$work/target" CARGO_PROFILE_DEV_DEBUG=0
cd kernel
build_kernel() {
    cargo osdk build --boot-method=vmm-direct --features=pvh_boot \
        --initramfs="$initrd" --output="$work/pvh" --kcmd-args=loglevel=error \
        --kcmd-args=earlycon --kcmd-args=console=ttyS0
}
# OSDK generates a separate base crate and reuses it on matching builds.
build_kernel
lock="$work/pvh/asterinas-run-base/Cargo.lock"
if ! cmp -s "$base/puzzle-run-base.lock" "$lock"; then
    cp "$base/puzzle-run-base.lock" "$lock"
    build_kernel
fi
cmp "$base/puzzle-run-base.lock" "$lock"
elf="$work/pvh/asterinas-osdk-bin.elf"
readelf -n "$elf" | grep 'Xen.*0x00000012'
sha256sum "$elf"
cargo test --locked -p puzzlefs-format
cargo check --locked -p puzzlefs-format --target x86_64-unknown-none
cargo osdk clippy --features=pvh_boot -- --no-deps
cd core
cargo osdk clippy -- --no-deps
cd "$work/asterinas"
CARGO_TARGET_DIR="$work/pack" cargo +stable test --locked --manifest-path tools/puzzlefs-pack/Cargo.toml
CARGO_TARGET_DIR="$work/pack" cargo +stable build --release --locked --manifest-path tools/puzzlefs-pack/Cargo.toml
install -m444 "$elf" "$work/vmlinux"
install -m555 "$work/pack/release/puzzlefs-pack" "$work/puzzlefs-pack"
(cd "$work" && sha256sum vmlinux puzzlefs-pack > SHA256SUMS)
