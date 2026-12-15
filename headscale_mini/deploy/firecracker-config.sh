#!/bin/bash
# Render a configuration relative to the jail root. IDs are validated before interpolation.
set -euo pipefail
args='console=ttyS0 reboot=k panic=1 pci=off rdinit=/init loglevel=4 hsm.state=/dev/vda'
interfaces='[]'
case "${1:-}" in
  smoke) args+=" hsm.smoke=1" ;;
  run|verify)
    id=${2:?missing instance ID}
    [[ $id =~ ^[1-9][0-9]{0,2}$ ]] && ((id<=254)) || exit 2
    printf -v mac '02:fc:00:00:%02x:02' "$id"
    args+=" hsm.iface=eth0 hsm.ip=10.203.$id.2 hsm.netmask=255.255.255.0 hsm.gateway=10.203.$id.1"
    if [[ $1 == verify ]]; then args+=" hsm.smoke=1"; fi
    interfaces="[{\"iface_id\":\"control\",\"host_dev_name\":\"fct$id\",\"guest_mac\":\"$mac\"}]"
    ;;
  *) exit 2 ;;
esac
cat <<EOF
{
  "boot-source": {
    "kernel_image_path": "vmlinux",
    "initrd_path": "initramfs.cpio.gz",
    "boot_args": "$args"
  },
  "drives": [
    {"drive_id":"state", "path_on_host":"state.ext4", "is_root_device":false, "is_read_only":false}
  ],
  "machine-config": {"vcpu_count":1, "mem_size_mib":256, "smt":false},
  "network-interfaces": $interfaces,
  "entropy": {}
}
EOF
