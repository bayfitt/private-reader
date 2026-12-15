#!/usr/bin/env bash
# Run the real network setup script in an isolated nested-KVM Debian-kernel VM.
set -Eeuo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 077

usage() {
    cat <<'USAGE'
Usage:
  tests/firecracker-net-lab.sh [--keep]
  tests/firecracker-net-lab.sh --live --release FIRECRACKER_DIR --state STATE_EXT4 --relays RELAY_FILE [--keep]

The default run boots with no NIC and tests only private fake networks in QEMU.
--live adds QEMU user networking (outbound only, no host port forwards), then
boots the supplied release through the tested TAP/firewall path. No host link,
route, namespace, sysctl, or nft state is changed.
USAGE
}

fail() { printf 'firecracker-net lab: %s\n' "$*" >&2; exit 1; }

LIVE=0
KEEP=0
RELEASE=
STATE=
RELAYS=
while (($#)); do
    case $1 in
        --live) LIVE=1; shift ;;
        --keep) KEEP=1; shift ;;
        --release) (($# >= 2)) || fail '--release requires a directory'; RELEASE=$2; shift 2 ;;
        --state) (($# >= 2)) || fail '--state requires an ext4 file'; STATE=$2; shift 2 ;;
        --relays) (($# >= 2)) || fail '--relays requires a relay allowlist'; RELAYS=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; fail "unknown option: $1" ;;
    esac
done
if ((LIVE)); then
    [[ -n $RELEASE && -n $STATE && -n $RELAYS ]] || fail '--live requires --release, --state, and --relays'
    [[ -f $RELEASE/vmlinux && -f $RELEASE/initramfs.cpio.gz ]] || fail 'release directory must contain vmlinux and initramfs.cpio.gz'
    [[ -f $STATE && -f $RELAYS ]] || fail 'state and relay allowlist must be regular files'
fi

QEMU=$(command -v qemu-system-x86_64) || fail 'qemu-system-x86_64 is required'
PACKER=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../deploy" && pwd -P)/mknewc.py
KERNEL=/boot/vmlinuz-$(uname -r)
MODULE_ROOT=/lib/modules/$(uname -r)
[[ -f $KERNEL && -d $MODULE_ROOT ]] || fail 'matching Debian kernel and modules are required'
[[ -r /dev/kvm && -w /dev/kvm ]] || fail '/dev/kvm must be available to the current user'
command -v modprobe >/dev/null || fail 'kmod/modprobe is required'
command -v xz >/dev/null || fail 'xz is required to stage the Debian kernel modules'
command -v cc >/dev/null || fail 'a C compiler is required to stage the initramfs launcher'

PROJECT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
LAB_ROOT=$(mktemp -d /tmp/firecracker-net-lab.XXXXXXXX)
chmod 0700 "$LAB_ROOT"
STAGE=$LAB_ROOT/root
mkdir -p "$STAGE"/{bin,dev,deploy,lab,lib,modules,release,state,test,usr/bin,usr/lib,usr/sbin}

cleanup() {
    local rc=$?
    trap - EXIT INT TERM
    if ((KEEP)); then
        printf 'Kept private lab files at %s\n' "$LAB_ROOT" >&2
    else
        rm -r -- "$LAB_ROOT"
    fi
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

copy_file() {
    local source=$1 target="$STAGE$1"
    mkdir -p "$(dirname -- "$target")"
    cp -L -- "$source" "$target"
}

copy_dependencies() {
    local source=$1 library
    local -a libraries=()
    while IFS= read -r library; do
        [[ -n $library && -f $library ]] && libraries+=("$library")
    done < <(ldd "$source" 2>/dev/null | awk '$2 == "=>" && $3 ~ /^\// {print $3} $1 ~ /^\// {print $1}')
    for library in "${libraries[@]}"; do copy_file "$library"; done
}

copy_program() {
    local source=$1
    [[ -f $source ]] || fail "missing program: $source"
    copy_file "$source"
    copy_dependencies "$source"
}

for program in /usr/bin/bash /usr/bin/busybox /usr/sbin/ip /usr/sbin/nft /usr/sbin/sysctl /usr/bin/python3.13; do
    copy_program "$program"
done
cp -L /usr/bin/bash "$STAGE/bin/bash"
cp -L /usr/bin/busybox "$STAGE/bin/busybox"
cp -rL /usr/lib/python3.13 "$STAGE/usr/lib/python3.13"

# BusyBox supplies only the small applet set used by the lab scripts.
for applet in cat chmod grep mkdir mount rm sed sleep stat umount; do
    cp -L /usr/bin/busybox "$STAGE/bin/$applet"
done

cp -- "$PROJECT/tests/firecracker-net-lab-init.sh" "$STAGE/init.sh"
cp -- "$PROJECT/tests/firecracker-net-packets.py" "$STAGE/test/firecracker-net-packets.py"
cp -- "$PROJECT/deploy/firecracker-net.sh" "$STAGE/deploy/firecracker-net.sh"

if ((LIVE)); then
    copy_program "$QEMU"
    cp -L -- "$RELEASE/vmlinux" "$STAGE/release/vmlinux"
    cp -L -- "$RELEASE/initramfs.cpio.gz" "$STAGE/release/initramfs.cpio.gz"
    cp -L -- "$STATE" "$STAGE/state/state.ext4"
    cp -L -- "$RELAYS" "$STAGE/test/live-relays.txt"
    : >"$STAGE/lab/live"
fi

MODULE_LOAD=$STAGE/modules.load
: >"$MODULE_LOAD"
declare -A COPIED_MODULES=()
module_index=0
for module in veth tun nf_conntrack nf_nat nf_tables nft_chain_nat nft_nat nft_masq nft_ct nft_set_hash nft_counter kvm kvm-amd virtio_net; do
    while IFS= read -r module_path; do
        [[ -f $module_path ]] || continue
        [[ ! ${COPIED_MODULES[$module_path]+yes} ]] || continue
        COPIED_MODULES[$module_path]=1
        module_index=$((module_index + 1))
        target="$STAGE/modules/$(printf '%02d' "$module_index").ko"
        if [[ $module_path == *.xz ]]; then xz -dc -- "$module_path" >"$target"; else cp -- "$module_path" "$target"; fi
        printf '/modules/%s\n' "$(basename -- "$target")" >>"$MODULE_LOAD"
    done < <(modprobe --show-depends "$module" 2>/dev/null | awk '$1 == "insmod" {print $2}')
done
[[ -s $MODULE_LOAD ]] || fail 'no kernel modules were staged'

cc -static -O2 -s -o "$STAGE/init" "$PROJECT/tests/firecracker-net-lab-init.c"
/usr/bin/python3.13 "$PACKER" "$STAGE" "$LAB_ROOT/lab.cpio.gz" --epoch 0

printf 'Nested KVM firewall lab: %s\n' "$LAB_ROOT" >&2
qemu_args=(
    -machine q35,accel=kvm -cpu host -smp 2 -m 1536
    -kernel "$KERNEL" -initrd "$LAB_ROOT/lab.cpio.gz"
    -append 'console=ttyS0,115200n8 rdinit=/init panic=1 loglevel=3 quiet'
    -display none -monitor none -serial stdio -no-reboot
)
if ((LIVE)); then
    qemu_args+=(-netdev user,id=wan,net=172.20.0.0/24,host=172.20.0.2,dhcpstart=172.20.0.15)
    qemu_args+=(-device virtio-net-pci,netdev=wan,mac=52:54:00:20:00:01)
else
    qemu_args+=(-nic none)
fi
"$QEMU" "${qemu_args[@]}"
