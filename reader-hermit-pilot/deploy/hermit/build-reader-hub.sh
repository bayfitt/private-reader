#!/usr/bin/env bash
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
pilot_root=$(cd -- "$script_dir/../.." && pwd)
workspace_root=$(cd -- "$pilot_root/.." && pwd)
toolchain="$pilot_root/target/hermit-toolchain/toolchains/nightly-2026-12-01-x86_64-unknown-linux-gnu"
kernel_archive="$pilot_root/target/hermit-kernel.tar.gz"
cache_root=${READER_HERMIT_BUILD_ROOT:-$HOME/.cache/reader-hermit}
target_dir=${CARGO_TARGET_DIR:-$cache_root/target}
tmp_root=${TMPDIR:-$cache_root/tmp}
cargo_home="$cache_root/cargo-home"

[[ -x "$toolchain/bin/cargo" && -x "$toolchain/bin/rustc" ]] || {
	echo "pinned Hermit toolchain is missing: $toolchain" >&2
	exit 2
}
[[ -f "$kernel_archive" ]] || {
	echo "pinned Hermit kernel archive is missing: $kernel_archive" >&2
	exit 2
}
printf '%s  %s\n' d2b2d8d7f344c26c9bf9e34003ff8c6803545e39ad3cdb28e2d9a17f5e72f71d "$kernel_archive" | sha256sum --check --status
mkdir -p -- "$cache_root" "$target_dir" "$tmp_root"
mkdir -p -- "$cargo_home/bin"
for cargo_cache in registry git; do
	[[ -e "$HOME/.cargo/$cargo_cache" ]] || continue
	ln -sfn -- "$HOME/.cargo/$cargo_cache" "$cargo_home/$cargo_cache"
done
kernel_src=$(mktemp -d "$cache_root/kernel-source.XXXXXX")
kernel_out=$(mktemp -d "$cache_root/kernel-output.XXXXXX")
trap 'rm -rf -- "$kernel_src" "$kernel_out"' EXIT

tar -xzf "$kernel_archive" -C "$kernel_src" --strip-components=1
for patch in \
	dual-stack-dhcp.patch \
	reader-lan-multicast.patch \
	reader-udp-tx-queue.patch \
	reader-udp-connected-source.patch \
	secure-entropy.patch; do
	patch --batch --forward -s -p1 -d "$kernel_src" -i "$script_dir/$patch"
done

export PATH="$toolchain/bin:$PATH"
export RUSTC_BOOTSTRAP=1
export CARGO_TARGET_DIR="$target_dir"
export CARGO_INCREMENTAL=0
export CARGO_BUILD_JOBS=2
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_PROFILE_RELEASE_INCREMENTAL=false
export TMPDIR="$tmp_root"
export SOURCE_DATE_EPOCH=1
export CARGO_HOME="$cargo_home"
export CC_x86_64_unknown_hermit=${CC_x86_64_unknown_hermit:-cc}
export CFLAGS_x86_64_unknown_hermit='-ffreestanding -mno-red-zone -fno-stack-protector'
export RUSTC_SYSROOT="$toolchain"
export READER_HERMIT_STDLIB="$toolchain/lib/rustlib/src/rust/library"
chmod 0644 "$cargo_home/bin/rustup" 2>/dev/null || true
cat > "$cargo_home/bin/rustup" <<'EOF'
#!/bin/sh
# Hermit xtask asks rustup to install x86_64-unknown-none even though this
# build uses the pinned rust-src and `-Zbuild-std` for its targets.
if [ "$#" -eq 3 ] && [ "$1" = target ] && [ "$2" = add ] && [ "$3" = x86_64-unknown-none ]; then
	[ -f "$READER_HERMIT_STDLIB/Cargo.toml" ]
	exit $?
fi
echo "build-reader-hub: unexpected rustup request" >&2
exit 127
EOF
chmod 0555 "$cargo_home/bin/rustup"
ln -sfn -- "$toolchain/bin/cargo" "$cargo_home/bin/cargo"

std_lock="$pilot_root/deploy/rust-std-2026-12-01.Cargo.lock"
rust_src="$toolchain/lib/rustlib/src/rust/library/Cargo.lock"
cmp "$std_lock" "$rust_src"

cd "$kernel_src"
cargo fetch --locked
: > "$cargo_home/config.toml"
cargo build --offline --locked --package xtask --target-dir "$kernel_src/build-target"
cat > "$cargo_home/config.toml" <<'EOF'
[unstable]
build-std = ["core", "alloc"]
build-std-features = ["compiler-builtins-mem"]
EOF
"$kernel_src/build-target/debug/xtask" build \
	--arch x86_64 --release --target-dir "$target_dir/kernel" \
	--artifact-dir "$kernel_out" --no-default-features \
	--features dhcpv4,dns,fsgsbase,kernel-stack,loader,mman,pci,tcp,udp,uhyve,virtio-blk,virtio-net,virtio-rng
: > "$cargo_home/config.toml"

cd "$pilot_root"
cargo rustc --offline --locked --release --manifest-path hermit-hub/Cargo.toml \
	--bin reader-hermit-wg-hub --target x86_64-unknown-hermit \
	-Zbuild-std=std,panic_abort -- \
	-Lnative="$kernel_out" -lstatic=hermit

guest="$target_dir/x86_64-unknown-hermit/release/reader-hermit-wg-hub"
readelf -h "$guest" | grep -E 'Entry point address:' | grep -vE '0x0$'
readelf -n "$guest" | grep -i hermit
printf '%s\n' "$guest"
