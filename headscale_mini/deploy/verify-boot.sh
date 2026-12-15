#!/bin/bash
# Isolated KVM integration test. No TAP, no API socket, no administrator privileges.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
here=$(cd -- "$(dirname "$0")" && pwd)
image=$(realpath "${1:-$here/..}")
tmp=$(mktemp -d)
pid=
stop() {
    if [[ -n $pid ]]; then
        kill -TERM "$pid" 2>/dev/null || true
        wait "$pid" || true
        pid=
    fi
}
trap 'stop; rm -rf -- "$tmp"' EXIT
cd "$tmp"
truncate -s 64M state.ext4
mkfs.ext4 -q state.ext4
ln -s "$image/vmlinux" .
ln -s "$image/initramfs.cpio.gz" .
"$here/firecracker-config.sh" smoke > config.json
for expected in new restored; do
    log="$expected.log"
    "$image/bin/firecracker" --no-api --config-file config.json >"$log" 2>&1 &
    pid=$!
    marker="headscale_mini: boot verified (state=$expected, generation=2)"
    for tick in $(seq 1 160); do
        grep -Fq "$marker" "$log" && break
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.2
    done
    # Firecracker may keep the vCPU halted after Linux powers off.
    sleep 1
    stop
    grep -F "headscale_mini: AF_PACKET blocked with SIGSYS" "$log" || { tail -24 "$log" >&2; exit 1; }
    grep -F "$marker" "$log" || { tail -24 "$log" >&2; exit 1; }
done
