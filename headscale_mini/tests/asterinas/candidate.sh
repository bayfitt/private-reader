#!/usr/bin/env bash
# Reuse the pinned local Snix tools and kernel, without the daemon, network or a release promotion.
set -euo pipefail
umask 077
cd "$(dirname "$(realpath "$0")")/../.."
args=()
if [[ ${1:-} == --source ]]; then
    [[ $# == 7 ]] || { echo "Usage: $0 --source FIRECRACKER_TOOLS BROKER OUT KERNEL_DIR KERNEL_SHA256 PACKER_SHA256" >&2; exit 2; }
    shift
    base=$(realpath "$1")
    vm=$base
    kernel_dir=$(realpath "$4")
    kernel="$kernel_dir/vmlinux"
    [[ $5 =~ ^[a-f0-9]{64}$ && $6 =~ ^[a-f0-9]{64}$ ]]
    printf '%s  vmlinux\n%s  puzzlefs-pack\n' "$5" "$6" | (cd "$kernel_dir"; sha256sum -c -)
    awk '$2=="bin/firecracker" || $2=="bin/jailer" { print; n++ } END {exit n!=2}' nix/asterinas-reference.sha256 |
        (cd "$vm"; sha256sum -c -)
    args=(--source "$kernel_dir" "$5" "$6")
else
    base=$(realpath "${1:?base artifacts directory}")
    vm="$base/release/image"
    (cd "$vm" && sha256sum -c SHA256SUMS)
    cmp "$vm/SHA256SUMS" nix/asterinas-reference.sha256
    (cd "$base/puzzle" && sha256sum -c SHA256SUMS)
    kernel=$(realpath "${4:-$base/arti410/vmlinux}")
fi
build=$(realpath "${2:?locked-broker output}")
out=$(realpath -m "${3:?fresh output path}")
mkdir "$out"
(cd "$build" && sha256sum -c SHA256SUMS)
db="$out/snix"
stage="$out/reader-guest"
mkdir -p "$db/blobs" "$out/image" "$stage/bin" "$out/init-staging"
install -m555 "$build/asterinas" "$stage/bin/headscale_mini"
install -m555 "$vm/bin/"{firecracker,jailer} "$stage/bin/"
install -m444 "$kernel" "$stage/vmlinux"
# Carry /init in the exporter's existing boot archive slot. Only PuzzleFS is
# used at boot. The VMM is never configured with a second, unauthenticated initrd.
install -m555 "$build/init" "$out/init-staging/init"
touch -d @1 "$out/init-staging/init"
(cd "$out/init-staging"; printf 'init\0' | cpio --null --quiet --reproducible --owner 0:0 -o -H newc | gzip -n > "$stage/initramfs.cpio.gz")
(cd "$stage"; sha256sum bin/{firecracker,headscale_mini,jailer} vmlinux initramfs.cpio.gz >SHA256SUMS)
export BLOB_STORE_ADDR="objectstore+file:$db/blobs" CHUNK_STORE_ADDR="objectstore+file:$db/blobs"
export DIRECTORY_SERVICE_ADDR="redb:$db/directories.redb" PATH_INFO_SERVICE_ADDR="redb:$db/paths.redb"
unset EXPERIMENTAL_STORE_COMPOSITION
snix-store import-path "$stage" >"$out/store-path" 2>"$out/import.log"
reader-snix-export "$(cat "$out/store-path")" "$out/image" >"$out/blobs.jsonl" 2>"$out/export.log"
cmp "$stage/SHA256SUMS" "$out/image/SHA256SUMS"
(cd "$out/image"; sha256sum -c SHA256SUMS)
gzip -dc "$out/image/initramfs.cpio.gz" | cpio -i --to-stdout --quiet init > "$out/init"
cmp "$build/init" "$out/init"
chmod 555 "$out/init"
python3 -B tests/asterinas/candidate.py "$base" "$build" "$out" "${args[@]}"
