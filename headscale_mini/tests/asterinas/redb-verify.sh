#!/usr/bin/env bash
# Run from any directory. No network device, mounts, root or release promotion.
set -euo pipefail
umask 077
cd "$(dirname "$(realpath "$0")")/../.."
base=$(realpath "${1:?path to reader-control-hardening/artifacts}")
out=$(realpath -m "${2:?fresh output directory}")
target=x86_64-unknown-linux-musl
export CARGO_TARGET_DIR=$(realpath -m "${CARGO_TARGET_DIR:-target}")
export CARGO_NET_OFFLINE=true CARGO_PROFILE_RELEASE_STRIP=none
mkdir "$out"
(cd "$base/release/image" && sha256sum -c SHA256SUMS)
(cd "$base/puzzle" && sha256sum -c SHA256SUMS)
for feature in asterinas arti-probe; do
    flags=(--locked -p headscale_mini --target "$target" --features "$feature")
    cargo tree "${flags[@]}" -e normal,build > "$out/$feature.tree"
    grep -q 'redb v2\.' "$out/$feature.tree"
    if grep -Ei 'libsqlite3-sys|rusqlite' "$out/$feature.tree"; then exit 1; fi
    cargo build --release "${flags[@]}"
    binary="$CARGO_TARGET_DIR/$target/release/headscale_mini"
    nm -C "$binary" > "$out/$feature.nm"
    test -s "$out/$feature.nm"
    if grep -i sqlite3 "$out/$feature.nm"; then exit 1; fi
    readelf -l -d "$binary" > "$out/$feature.elf"
    if grep -E 'INTERP|NEEDED' "$out/$feature.elf"; then exit 1; fi
    strip -o "$out/$feature" "$binary"
    stat -c '%n %s' "$out/$feature"
done
tree="$out/tree"
mkdir -p "$tree"/{bin,dev,etc,proc,sys,tmp,run,state,var/lib}
install -m755 "$base/arti410/root/init" "$tree/init"
install -m755 "$out/arti-probe" "$tree/bin/headscale_mini"
ln -s headscale_mini "$tree/bin/reader"
echo 'root:x:0:0::/state:/nonexistent' > "$tree/etc/passwd"
echo 'root:x:0:' > "$tree/etc/group"
python3 -B -c 'import sys;sys.stdout.buffer.write(bytes(i%251 for i in range(131103)))' > "$tree/etc/read-test"
for name in rootfs repeat; do
    "$base/puzzle/puzzlefs-pack" "$tree" "$out/$name.pzfs"
done
cmp "$out/rootfs.pzfs" "$out/repeat.pzfs"
rm "$out/repeat.pzfs"
chmod 444 "$out/rootfs.pzfs"
python3 -B tests/asterinas/offline-boot.py "$base/release/image" "$base/arti410/vmlinux" "$out/rootfs.pzfs" "$out/boots"
(cd "$out" && sha256sum asterinas arti-probe rootfs.pzfs > SHA256SUMS)
