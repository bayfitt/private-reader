#!/usr/bin/env bash
# Static checks for the release. Run inside the Nix build or against a local copy.
set -euo pipefail
export LC_ALL=C
cd "${1:?pass the release directory}"
sha256sum -c SHA256SUMS
readelf -h vmlinux | grep -F 'Advanced Micro Devices X86-64'
for elf in vmlinux bin/headscale_mini bin/firecracker bin/jailer; do
    headers=$(readelf -lWd "$elf")
    if grep -Eq 'INTERP|NEEDED' <<< "$headers"; then
        echo "unexpected runtime dependency in $elf" >&2
        exit 1
    fi
done
# The only executable in the guest must be the same binary the host checked.
list=$(gzip -dc initramfs.cpio.gz | cpio --quiet -it | sort)
diff -u <(printf '%s\n' . dev dev/console dev/pts etc etc/group etc/passwd init proc run state sys tmp) \
    <(printf '%s\n' "$list")
gzip -dc initramfs.cpio.gz | cpio -i --quiet --to-stdout init | cmp bin/headscale_mini -
for file in deploy/*.sh; do bash -n "$file"; done
python3 - <<'PY'
import json
import subprocess
from pathlib import Path

config = set(Path("kernel.config").read_text().splitlines())
for option in ("VIRTIO_MMIO", "VIRTIO_MMIO_CMDLINE_DEVICES", "VIRTIO_NET",
               "VIRTIO_BLK", "HW_RANDOM_VIRTIO", "EXT4_FS", "RD_GZIP",
               "SECCOMP_FILTER", "STACKPROTECTOR_STRONG"):
    assert f"CONFIG_{option}=y" in config, option
for option in ("MODULES", "ACPI", "PCI", "SWAP", "EXT4_USE_FOR_EXT2",
               "BPF_SYSCALL", "IO_URING", "USERFAULTFD", "KEXEC", "DEBUG_FS"):
    assert f"CONFIG_{option}=y" not in config, option
for mode in ("smoke", "verify", "run"):
    vm = json.loads(subprocess.check_output(["bash", "deploy/firecracker-config.sh", mode, "1"]))
    assert vm["boot-source"]["kernel_image_path"] == "vmlinux"
    assert vm["boot-source"]["initrd_path"] == "initramfs.cpio.gz"
    cmdline = vm["boot-source"]["boot_args"].split()
    assert "rdinit=/init" in cmdline and "hsm.state=/dev/vda" in cmdline
    assert ("hsm.smoke=1" in cmdline) == (mode != "run")
    assert len(vm["drives"]) == 1 and vm["drives"][0]["path_on_host"] == "state.ext4"
    assert "entropy" in vm
    interfaces = vm["network-interfaces"]
    assert len(interfaces) == (0 if mode == "smoke" else 1)
    if interfaces:
        assert interfaces[0]["host_dev_name"] == "fct1"
print("Verified guest contents, static ELFs and all three Firecracker configurations")
PY
