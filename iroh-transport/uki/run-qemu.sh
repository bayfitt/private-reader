#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 3 && $# != 4 ]]; then
  echo 'usage: run-qemu.sh UKI DATA_SQFS KEY_DIRECTORY [RELEASE_SQFS]' >&2
  exit 2
fi
uki="$(realpath -- "$1")"
data="$(realpath -- "$2")"
keys="$(realpath -- "$3")"
firmware="${OVMF_CODE:-/usr/share/OVMF/OVMF_CODE_4M.fd}"
[[ -r "$uki" && -r "$data" && -r "$keys/server.key" && -r "$firmware" ]]
release=()
if [[ $# == 4 ]]; then
  release_path="$(realpath -- "$4")"
  [[ -r "$release_path" ]]
  release=(-drive "if=virtio,format=raw,readonly=on,file=$release_path")
fi
if [[ -n ${IROH_MACVTAP:-} ]]; then
  [[ -c "$IROH_MACVTAP" ]]
  exec 3<>"$IROH_MACVTAP"
  network=(-netdev tap,id=reader,fd=3 -device "virtio-net-pci,netdev=reader,mac=${IROH_MAC:-52:54:00:49:52:01}")
else
  network=(-nic user,model=virtio-net-pci)
fi
exec qemu-system-x86_64 -enable-kvm -machine q35 -cpu host -m 512 -smp 2 \
  -nodefaults -no-user-config -no-reboot -display none -monitor none -serial stdio \
  -sandbox on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny \
  -drive "if=pflash,unit=0,format=raw,readonly=on,file=$firmware" \
  -kernel "$uki" \
  -drive "if=virtio,format=raw,readonly=on,file=$data" \
  "${release[@]}" \
  -virtfs "local,path=$keys,mount_tag=app-key,security_model=none,readonly=on" \
  "${network[@]}"
