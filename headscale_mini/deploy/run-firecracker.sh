#!/bin/bash
# One foreground, single-hub instance. Run from a root-owned release directory.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 077
fail(){ echo "$*" >&2; exit 1; }
[[ $# == 7 ]] || fail "usage: run-firecracker.sh run|verify ID STATE_DIR UPLINK_IF HUB_IF HUB_IPV4 RELAYS"
[[ $EUID == 0 ]] || fail 'The jailer, TAPs and cgroups require a privileged deployment host.'
mode=$1 id=$2
[[ $mode == run || $mode == verify ]] || fail 'invalid mode'
[[ $id =~ ^[1-9][0-9]{0,2}$ ]] && ((id <= 254)) || fail 'ID must be 1..254'
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
image=$(dirname -- "$here")
state=$(realpath -e -- "$3")
uplink=$4 private=$5 hub=$6 relays=$(realpath -e -- "$7")
# The reserved UID and GID are intentionally never the host login identity.
uid=$((60000+id))
for path in "$image" "$image/bin" "$here" "$state" "$relays" \
            "$here/firecracker-net.sh" "$here/firecracker-config.sh" \
            "$image/bin/jailer" "$image/bin/firecracker" "$image/vmlinux" "$image/initramfs.cpio.gz"; do
    [[ ! -L $path && $(stat -c %u "$path") == 0 ]] || fail "require root-owned $path"
    perm=$(stat -c %a "$path")
    (( (8#$perm & 022) == 0 )) || fail "require trusted permissions on $path"
done
[[ $(stat -c %a "$state") == 700 ]] || fail 'use a 0700 state directory'
[[ -c /dev/kvm && -c /dev/net/tun && -f /sys/fs/cgroup/cgroup.controllers ]] || fail 'KVM, TUN and cgroup v2 required'
if getent passwd "$uid" >/dev/null || getent group "$uid" >/dev/null; then
    fail "reserve an unused uid/gid. $uid is already assigned"
fi
exec 9<"$state"
flock -n 9 || fail 'state already in use'
disk=$state/state.ext4
[[ -f $disk && ! -L $disk && $(stat -c '%u:%g:%a:%s' "$disk") == "$uid:$uid:600:67108864" ]] || \
    fail "state.ext4 must be a private 64 MiB file owned by $uid:$uid"
name=reader-$id
cg=/sys/fs/cgroup/private-reader/$name
[[ ! -e $cg ]] || fail "existing cgroup $cg needs inspection"
base=$(mktemp -d "$state/jail.XXXXXXXX")
root=$base/firecracker/$name/root
net=0
child=
cleanup(){
    trap - EXIT INT TERM HUP
    if [[ -n $child ]]; then
        # The supervisor may mask TERM while waiting for namespace PID 1.
        if [[ -w $cg/cgroup.kill ]]; then echo 1 > "$cg/cgroup.kill" || true; fi
        kill -KILL "$child" 2>/dev/null || true
        wait "$child" 2>/dev/null || true
    fi
    if [[ -d $cg ]]; then
        for tick in {1..20}; do
            if rmdir "$cg" 2>/dev/null; then break; fi
            sleep 0.05
        done
        [[ ! -d $cg ]] || echo 'cgroup cleanup incomplete' >&2
    fi
    if ((net)); then "$here/firecracker-net.sh" cleanup "$id" || echo 'network cleanup incomplete' >&2; fi
    # The writable disk also has a link outside the disposable jail.
    rm -rf --one-file-system -- "$base"
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
mkdir -p "$root"
install -m0444 "$image/vmlinux" "$image/initramfs.cpio.gz" "$root/"
ln -- "$disk" "$root/state.ext4"
"$here/firecracker-config.sh" "$mode" "$id" > "$root/reader.json"
chmod 0444 "$root/reader.json"
"$here/firecracker-net.sh" create "$id" "$uplink" "$private" "$hub" "$relays" "$uid" "$uid"
net=1
"$here/firecracker-net.sh" validate "$id"
# Keep PID namespace supervision in the foreground. The jailer enters the netns,
# chroots, limits resources and drops privileges. Firecracker uses default seccomp.
unshare --fork --pid --kill-child=KILL "$image/bin/jailer" \
    --id "$name" --exec-file "$image/bin/firecracker" --chroot-base-dir "$base" \
    --netns "/run/netns/fc-n$id" --uid "$uid" --gid "$uid" \
    --cgroup-version 2 --parent-cgroup private-reader \
    --cgroup memory.max=402653184 --cgroup pids.max=32 --cgroup 'cpu.max=100000 100000' \
    --resource-limit no-file=512 --resource-limit fsize=67108864 \
    -- --no-api --config-file reader.json < /dev/null &
child=$!
wait "$child"
child=
