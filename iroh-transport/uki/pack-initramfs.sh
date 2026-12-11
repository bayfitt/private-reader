#!/usr/bin/env bash
set -euo pipefail
umask 022
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1
if [[ "$#" != 6 ]]; then
    echo "usage: $0 MODULE_DIR INIT BUSYBOX NFT CA_CERTIFICATES OUTPUT.cpio.zst" >&2
    exit 2
fi
modules=$(realpath -- "$1")
init=$(realpath -- "$2")
busybox=$(realpath -- "$3")
nft=$(realpath -- "$4")
ca=$(realpath -- "$5")
output=$(realpath -m -- "$6")
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(mktemp -d)
archive=""
cleanup() {
    rm -rf -- "$root"
    if [[ -n "$archive" ]]; then rm -f -- "$archive"; fi
}
trap cleanup EXIT

# Verify that the only Rust executable can run before any userspace is mounted.
headers=$(readelf -lW "$init")
if [[ "$headers" == *INTERP* ]]; then
    echo 'The appliance init must be statically linked.' >&2
    exit 1
fi
applets=$("$busybox" --list)
if grep -Eq '^(ash|bash|hush|sh)$' <<< "$applets"; then
    echo 'The appliance BusyBox must omit shell applets.' >&2
    exit 1
fi
for applet in ip ifconfig udhcpc; do
    grep -Fxq "$applet" <<< "$applets" || { echo "BusyBox missing $applet" >&2; exit 1; }
done
install -d -m0755 "$root"/{proc,sys,dev,run,opt/app,opt/releases,var/lib/iroh}
install -d -m1777 "$root/tmp"
install -Dm0755 "$init" "$root/init"
install -Dm0755 "$busybox" "$root/bin/busybox"
install -Dm0755 "$nft" "$root/usr/sbin/nft"
install -Dm0644 "$ca" "$root/etc/ssl/certs/ca-certificates.crt"
install -Dm0644 "$source_dir/nftables.nft" "$root/etc/nftables.nft"
ln -s /run/resolv.conf "$root/etc/resolv.conf"

# For a host using its distro nft instead of static nft, stage only the ELF interpreter and libs.
if [[ -n "${NFT_RUNTIME_DIR:-}" ]]; then
    cp -a -- "$NFT_RUNTIME_DIR/." "$root/"
elif readelf -lW "$nft" | grep -q 'INTERP'; then
    echo 'Use static nft or supply its ELF interpreter and libraries in NFT_RUNTIME_DIR.' >&2
    exit 1
fi
chmod 0755 "$root"
python3 "$source_dir/pack-modules.py" "$modules" "$root"
find "$root" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
archive=$(mktemp "${output}.XXXXXX")
(
    cd -- "$root"
    find . -print0 | sort -z | cpio --null --quiet --reproducible --owner=0:0 -o -H newc
) | zstd -q -19 -T1 -c > "$archive"
chmod 0644 "$archive"
mv -T -- "$archive" "$output"
archive=""
