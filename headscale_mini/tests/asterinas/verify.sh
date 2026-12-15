#!/usr/bin/env bash
# Verify the packaged guest on a disposable disk. No tap device or host keys.
set -euo pipefail
umask 077
cd "$(dirname "$(realpath "$0")")/../.."
image=$(realpath "${1:?supply absolute path to the asterinas-image output}")
out=$(realpath -m "${2:?supply a new results directory}")
mkdir -p "$(dirname "$out")"
mkdir "$out"
[[ -r /dev/kvm && -w /dev/kvm ]] || { echo 'KVM required' >&2; exit 1; }
(cd "$image" && sha256sum -c SHA256SUMS) | tee "$out/checksums.log"
readelf -l "$image/bin/headscale_mini" > "$out/init-elf.log"
if grep -q INTERP "$out/init-elf.log"; then
    echo 'Expected a static init' >&2
    exit 1
fi
target=x86_64-unknown-linux-musl
if [[ -z ${CARGO_TARGET_DIR:-} ]]; then
    CARGO_TARGET_DIR=$(mktemp -d)
    export CARGO_TARGET_DIR
    trap 'rm -rf -- "$CARGO_TARGET_DIR"' EXIT
fi
cargo build --release --locked --manifest-path tests/seccomp-probe/Cargo.toml \
    --target "$target" --features asterinas
probe="$CARGO_TARGET_DIR/$target/release/reader-seccomp-probe"
sha256sum "$probe" | cut -d' ' -f1 > "$out/probe.sha256"
python3 tests/asterinas/run-probe.py "$image" "$image/vmlinux" "$probe" \
    --memory 1024 --timeout 30 --require-exit | tee "$out/probe.log"
grep -q 'missing NNP rejected' "$out/probe.log"
python3 tests/asterinas/raw-boot.py "$image" "$image/vmlinux" --asterinas-only \
    --main-cpus 2 --output-dir "$out"
cat "$out/raw-main"
echo 'Asterinas verification passed'
