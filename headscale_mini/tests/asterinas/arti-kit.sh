#!/usr/bin/env bash
# Build the transport comparison offline. Nothing here publishes an onion,
# starts a guest, provisions a Reader invite or binds a network interface.
set -euo pipefail
umask 077
[[ $# == 2 && $2 =~ ^[a-f0-9]{64}$ ]] || { echo 'usage: arti-kit.sh NEW_OUT MANIFEST_SHA256' >&2; exit 2; }
out=$(realpath -m "$1")
[[ ! -e $out ]] || { echo 'Choose a new output directory.' >&2; exit 2; }
cd "$(dirname "$(realpath "$0")")/../.."
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
desktop=$(realpath -m "${BROKER_TARGET_DIR:-target}")
mobile=$(realpath -m "${GPU_READER_TARGET_DIR:-target}")
ndk="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the Android NDK}/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CC_x86_64_linux_android="$ndk/x86_64-linux-android26-clang"
export AR_x86_64_linux_android="$ndk/llvm-ar"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$CC_x86_64_linux_android"
export CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384"
[[ -x $CC_x86_64_linux_android ]]
bench=../reader-hermit-pilot/target/hermit-reader-integration/cargo
CARGO_TARGET_DIR="$bench" cargo build --locked --manifest-path integration/tor-text-bench/Cargo.toml
CARGO_TARGET_DIR="$desktop" CARGO_PROFILE_RELEASE_STRIP=none cargo build --locked \
    -p headscale_mini --target x86_64-unknown-linux-musl --features arti-probe --release --example tor-text-service
CARGO_TARGET_DIR="$mobile" cargo build --locked --release --target x86_64-linux-android \
    -p reader-client --example tor-text-android
python3 -B tests/asterinas/arti_payloads.py "$out" "$2"
install -m500 "$desktop/x86_64-unknown-linux-musl/release/examples/tor-text-service" "$out/service"
install -m500 "$mobile/x86_64-linux-android/release/examples/tor-text-android" "$out/android"
