#!/usr/bin/env python3
"""Validate and prepare an Asterinas PuzzleFS Firecracker bundle.

This tool never creates network namespaces or applies firewall rules.  It
validates a private raw broker snapshot, builds the ext2 state volume expected
by puzzle-init, and writes a jailed Firecracker configuration plus an
unapplied nftables policy.  `prepare` requires root and emits a runnable
foreground wrapper; `preflight` is safe for an unprivileged disposable run
and emits no launcher.
"""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import zlib


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
REFERENCE = PROJECT / "nix/asterinas-reference.sha256"
E2TOOLS = {
    "mke2fs": Path("/usr/sbin/mke2fs"),
    "debugfs": Path("/usr/sbin/debugfs"),
    "e2fsck": Path("/usr/sbin/e2fsck"),
}
SECTOR = 4096
SLOT_HALF = 32 * 1024 * 1024
SLOT_SIZE = 2 * SLOT_HALF
SLOT_MAGIC = b"PRSTATE1"
SLOT_PREFIX = 60
STATE_IMAGE_SIZE = 80 * 1024 * 1024
GUEST_IP = "10.0.2.15"
GATEWAY_IP = "10.0.2.2"
SYNC_BIND = f"{GUEST_IP}:9000"
SYNC_HUB = f"{GATEWAY_IP}:51820"
HASH_RE = re.compile(r"^[0-9a-f]{64}$")
IFNAME_RE = re.compile(r"^[A-Za-z0-9_.-]{1,15}$")


class DeployError(RuntimeError):
    pass


def fail(message: str) -> None:
    raise DeployError(message)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def regular_file(path: Path, label: str, *, executable: bool = False) -> Path:
    try:
        metadata = path.lstat()
    except OSError:
        fail(f"missing {label}")
    if not stat.S_ISREG(metadata.st_mode):
        fail(f"{label} must be a regular file, not a symlink")
    if executable and not metadata.st_mode & 0o111:
        fail(f"{label} is not executable")
    return path.resolve(strict=True)


def private_dir(path: Path, label: str, *, owner: int | None = None) -> Path:
    try:
        metadata = path.lstat()
    except OSError:
        fail(f"missing {label}")
    if not stat.S_ISDIR(metadata.st_mode) or metadata.st_mode & 0o077:
        fail(f"{label} must be a private mode-0700 directory")
    if owner is not None and metadata.st_uid != owner:
        fail(f"{label} has the wrong owner")
    return path.resolve(strict=True)


def artifact_dir(path: Path, label: str) -> Path:
    try:
        metadata = path.lstat()
    except OSError:
        fail(f"missing {label}")
    if not stat.S_ISDIR(metadata.st_mode):
        fail(f"{label} must be a directory, not a symlink")
    return path.resolve(strict=True)


def private_file(path: Path, label: str, *, owner: int | None = None) -> Path:
    path = regular_file(path, label)
    metadata = path.stat()
    if metadata.st_mode & 0o077:
        fail(f"{label} must have no group or other permissions")
    if owner is not None and metadata.st_uid != owner:
        fail(f"{label} has the wrong owner")
    return path


def output_path(path: Path, label: str) -> tuple[Path, Path]:
    parent = private_dir(path.parent, f"{label} parent", owner=os.geteuid())
    destination = parent / path.name
    if destination.exists() or destination.is_symlink():
        fail(f"{label} already exists")
    return parent, destination


def read_json(path: Path, label: str, *, private: bool = False) -> dict:
    path = private_file(path, label) if private else regular_file(path, label)
    if path.stat().st_size > 1024 * 1024:
        fail(f"{label} is too large")
    try:
        result = json.loads(path.read_text(encoding="utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        fail(f"{label} is not valid JSON")
    if not isinstance(result, dict):
        fail(f"{label} must contain a JSON object")
    return result


def parse_pins(path: Path) -> dict[str, str]:
    value = read_json(path, "trusted pins", private=True)
    expected = {"schema", "kernel_sha256", "rootfs_sha256", "manifest_sha256", "broker_sha256", "gate_sha256"}
    if set(value) != expected or value.get("schema") != 1:
        fail("trusted pins must use schema 1 with the five SHA-256 pins")
    pins = {name: value[name] for name in expected - {"schema"}}
    if any(not isinstance(item, str) or not HASH_RE.fullmatch(item) for item in pins.values()):
        fail("trusted pins contain an invalid SHA-256 value")
    return pins


def parse_manifest(path: Path, allowed: set[str] | None = None, *, exact: bool = True) -> dict[str, str]:
    path = regular_file(path, "checksum manifest")
    values: dict[str, str] = {}
    try:
        rows = path.read_text(encoding="ascii").splitlines()
    except UnicodeDecodeError:
        fail("checksum manifest is not ASCII")
    for row in rows:
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)*)", row)
        if not match:
            fail("checksum manifest has an unsafe or malformed row")
        digest, name = match.groups()
        if (allowed is not None and name not in allowed) or name in values:
            fail("checksum manifest has an unexpected or duplicate file")
        values[name] = digest
    if allowed is not None and exact and set(values) != allowed:
        fail("checksum manifest does not cover the complete expected file set")
    return values


def check_manifest(directory: Path, manifest: Path, allowed: set[str]) -> dict[str, str]:
    values = parse_manifest(manifest, allowed)
    for name, expected in values.items():
        file = regular_file(directory / name, f"manifest member {name}")
        if sha256(file) != expected:
            fail(f"checksum mismatch for {name}")
    return values


def verify_puzzlefs(path: Path, expected_manifest: str) -> None:
    path = regular_file(path, "PuzzleFS root")
    with path.open("rb") as stream:
        header = stream.read(64)
        if len(header) != 64:
            fail("PuzzleFS root has a short superblock")
        magic, version, flags, offset, length, digest = struct.unpack("<8sIIQQ32s", header)
        size = path.stat().st_size
        if (magic, version, flags) != (b"PZFS_BLK", 1, 0):
            fail("PuzzleFS root has an unsupported superblock")
        if not (64 <= offset <= offset + length <= size):
            fail("PuzzleFS manifest is outside the root image")
        if digest.hex() != expected_manifest:
            fail("PuzzleFS manifest pin mismatch")
        stream.seek(offset)
        manifest = stream.read(length)
    if len(manifest) != length or hashlib.sha256(manifest).digest() != digest:
        fail("PuzzleFS manifest digest mismatch")


def candidate_paths(path: Path) -> tuple[Path, Path]:
    candidate = artifact_dir(path, "Asterinas candidate")
    image = artifact_dir(candidate / "image", "candidate image")
    gate = artifact_dir(candidate / "release-test", "release-test gate")
    return image, gate


def verify_candidate(path: Path, pins: dict[str, str], reference: Path = REFERENCE) -> tuple[Path, dict, dict[str, str]]:
    image, gate_dir = candidate_paths(path)
    files = {"bin/firecracker", "bin/headscale_mini", "bin/jailer", "vmlinux", "initramfs.cpio.gz"}
    values = check_manifest(image, image / "SHA256SUMS", files)
    trusted = parse_manifest(reference, exact=False)
    for name in ("bin/firecracker", "bin/jailer"):
        if name not in trusted or values[name] != trusted[name]:
            fail(f"candidate {name} does not match the pinned runtime reference")
    if values["bin/headscale_mini"] != pins["broker_sha256"]:
        fail("candidate broker hash does not match trusted pin")
    if values["vmlinux"] != pins["kernel_sha256"]:
        fail("candidate kernel hash does not match trusted pin")

    report_path = regular_file(gate_dir / "root-checks.json", "seven-boot gate record")
    report = read_json(report_path, "seven-boot gate record")
    if sha256(report_path) != pins["gate_sha256"]:
        fail("seven-boot gate record pin mismatch")
    gates = {
        "boots": 7,
        "ext2_check": True,
        "replacement_rejected": True,
        "snapshot_bytes_preserved": True,
        "manifest_tamper_rejected": True,
    }
    if any(report.get(name) != value for name, value in gates.items()):
        fail("PuzzleFS artifact lacks the complete seven-boot verification gate")
    root = regular_file(gate_dir / "rootfs.pzfs", "PuzzleFS root")
    manifest_path = regular_file(gate_dir / "manifest.sha256", "PuzzleFS manifest pin")
    if sha256(image / "vmlinux") != pins["kernel_sha256"]:
        fail("kernel pin mismatch")
    if sha256(root) != pins["rootfs_sha256"]:
        fail("PuzzleFS root pin mismatch")
    manifest_file = manifest_path.read_text(encoding="ascii")
    if manifest_file != pins["manifest_sha256"] + "\n":
        fail("external PuzzleFS manifest pin mismatch")
    verify_puzzlefs(root, pins["manifest_sha256"])
    if any(report.get(name) != value for name, value in (
        ("kernel_sha256", pins["kernel_sha256"]),
        ("root_sha256", pins["rootfs_sha256"]),
        ("manifest_sha256", pins["manifest_sha256"]),
        ("broker_sha256", pins["broker_sha256"]),
    )):
        fail("seven-boot gate hashes do not match trusted pins")
    return image, report, values


def inspect_slots(path: Path) -> list[int]:
    """Check the raw two-slot envelope; the broker then checks payload semantics."""
    path = private_file(path, "prepacked reader.slots")
    if path.stat().st_size != SLOT_SIZE:
        fail("prepacked reader.slots must be exactly 64 MiB")
    sequences: list[int] = []
    valid: list[int] = []
    blank = 0
    with path.open("rb") as stream:
        for offset in (0, SLOT_HALF):
            stream.seek(offset)
            header = stream.read(SECTOR)
            if header == bytes(SECTOR):
                blank += 1
                continue
            if header[:8] != SLOT_MAGIC:
                continue
            if header[SLOT_PREFIX:] != bytes(SECTOR - SLOT_PREFIX):
                continue
            seq, length = struct.unpack_from("<QQ", header, 8)
            if seq == 0 or length == 0 or length > SLOT_HALF - SECTOR:
                continue
            if zlib.crc32(header[:56]) & 0xFFFFFFFF != struct.unpack_from("<I", header, 56)[0]:
                continue
            padded = (length + SECTOR - 1) // SECTOR * SECTOR
            payload_area = stream.read(padded)
            if len(payload_area) != padded:
                continue
            payload = payload_area[:length]
            expected = hashlib.sha256(payload).digest()
            if expected != header[24:56]:
                continue
            valid.append(offset)
            sequences.append(seq)
    if not valid:
        if blank == 2:
            fail("prepacked reader.slots is blank")
        fail("prepacked reader.slots has no valid committed slot")
    if len(sequences) == 2 and sequences[0] == sequences[1]:
        fail("prepacked reader.slots has ambiguous equal generations")
    return sequences


def relay_rows(path: Path) -> list[tuple[str, int]]:
    path = regular_file(path, "Tor relay allowlist")
    if path.stat().st_mode & 0o022:
        fail("Tor relay allowlist must not be group or world writable")
    result: list[tuple[str, int]] = []
    seen: set[tuple[str, int]] = set()
    for line in path.read_text(encoding="ascii").splitlines():
        row = line.split("#", 1)[0].strip()
        if not row:
            continue
        parts = row.split()
        if len(parts) != 2:
            fail("relay rows must contain exactly an IPv4 address and TCP port")
        address, port_text = parts
        try:
            ip = ipaddress.IPv4Address(address)
        except ipaddress.AddressValueError:
            fail("relay rows must contain numeric IPv4 addresses")
        if not ip.is_global:
            fail("Tor relay address is not globally routable")
        if not re.fullmatch(r"[0-9]{1,5}", port_text):
            fail("relay port is invalid")
        port = int(port_text)
        if not 1 <= port <= 65535:
            fail("relay port is outside the TCP port range")
        pair = (str(ip), port)
        if pair not in seen:
            seen.add(pair)
            result.append(pair)
        if len(result) > 16384:
            fail("relay allowlist exceeds the nftables set limit")
    if not result:
        fail("Tor relay allowlist is empty")
    return sorted(result)


def validate_reader_config(path: Path) -> dict:
    config = read_json(path, "broker config")
    if config.get("sync_bind") != SYNC_BIND or config.get("sync_hub") != SYNC_HUB:
        fail("broker sync config must match the pinned Asterinas one-NIC profile")
    return config


def run_quiet(argv: list[str], *, cwd: Path | None = None) -> str:
    executable = Path(argv[0])
    if not executable.is_absolute():
        fail("external command path must be absolute")
    if executable.name in E2TOOLS:
        expected = E2TOOLS[executable.name]
        if executable != expected:
            fail("unexpected e2fsprogs executable path")
        try:
            metadata = executable.stat()
        except OSError:
            fail(f"required command unavailable: {executable.name}")
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != 0 or metadata.st_mode & 0o022 or not metadata.st_mode & 0o111:
            fail(f"untrusted system command: {executable.name}")
    try:
        result = subprocess.run(
            argv, cwd=cwd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, check=False,
        )
    except OSError:
        fail(f"required command unavailable: {Path(argv[0]).name}")
    if result.returncode != 0:
        fail(f"{Path(argv[0]).name} failed")
    return result.stdout.strip()


def normalize_extracted_tree(reader: Path) -> None:
    if not reader.is_dir() or reader.is_symlink():
        fail("unpack-raw did not create a reader directory")
    for base, directories, files in os.walk(reader, topdown=True, followlinks=False):
        base_path = Path(base)
        os.chmod(base_path, 0o700)
        for name in directories:
            path = base_path / name
            if path.is_symlink() or not path.is_dir():
                fail("raw snapshot contains a non-directory entry")
            if any(ord(char) < 32 or ord(char) == 127 or char == "\\" for char in name):
                fail("raw snapshot contains an unsafe path")
            os.chmod(path, 0o700)
        for name in files:
            path = base_path / name
            metadata = path.lstat()
            if not stat.S_ISREG(metadata.st_mode):
                fail("raw snapshot contains a non-regular file")
            if any(ord(char) < 32 or ord(char) == 127 or char == "\\" for char in name):
                fail("raw snapshot contains an unsafe path")
            os.chmod(path, 0o600)


def unpack_and_check(broker: Path, slots: Path, target: Path) -> dict:
    if target.exists() or target.is_symlink():
        fail("unpack-raw destination must not already exist")
    run_quiet([str(broker), "unpack-raw", str(slots), str(target)])
    reader = target / "reader"
    normalize_extracted_tree(reader)
    config = validate_reader_config(reader / "config.json")
    run_quiet([str(broker), "check", str(reader)])
    return config


def debugfs_bmap(state: Path, index: int) -> int:
    result = run_quiet([str(E2TOOLS["debugfs"]), "-R", f"bmap /reader.slots {index}", str(state.resolve(strict=True))])
    try:
        return int(result)
    except ValueError:
        fail("debugfs returned an invalid allocation map")


def create_ext2_state(slots: Path, output: Path, work: Path, *, hub_keys: Path | None = None) -> None:
    """Build the ext2 state layout used by PuzzleFS guests.

    By default this retains the broker-only layout. Single-guest bundles may
    supply a private hub key tree, which is copied to /hub-keys in the image.
    """
    seed = work / "seed"
    seed.mkdir(mode=0o700)
    slot_copy = seed / "reader.slots"
    shutil.copyfile(slots, slot_copy)
    os.chmod(slot_copy, 0o600)
    if hub_keys is not None:
        source = private_dir(hub_keys, "hub key tree")
        for base, directories, files in os.walk(source, topdown=True, followlinks=False):
            base_path = Path(base)
            metadata = base_path.lstat()
            if not stat.S_ISDIR(metadata.st_mode) or metadata.st_mode & 0o077:
                fail("hub key tree directories must be private")
            for name in directories:
                child = base_path / name
                child_metadata = child.lstat()
                if not stat.S_ISDIR(child_metadata.st_mode) or child_metadata.st_mode & 0o077:
                    fail("hub key tree contains an unsafe directory")
            for name in files:
                private_file(base_path / name, "hub key tree member")
        shutil.copytree(source, seed / "hub-keys", symlinks=True)
        for base, directories, files in os.walk(seed / "hub-keys", topdown=True, followlinks=False):
            base_path = Path(base)
            if not stat.S_ISDIR(base_path.lstat().st_mode):
                fail("copied hub key tree contains an unsafe directory")
            for name in directories:
                child = base_path / name
                metadata = child.lstat()
                if not stat.S_ISDIR(metadata.st_mode) or metadata.st_mode & 0o077:
                    fail("copied hub key tree contains an unsafe directory")
            for name in files:
                private_file(base_path / name, "copied hub key tree member")
    with output.open("xb") as image:
        image.truncate(STATE_IMAGE_SIZE)
        image.flush()
        os.fsync(image.fileno())
    run_quiet([
        str(E2TOOLS["mke2fs"]), "-q", "-t", "ext2", "-m", "0", "-b", "4096", "-I", "256",
        "-O", "none,filetype,sparse_super,large_file", "-E", "lazy_itable_init=0",
        "-e", "continue", "-d", str(seed), str(output),
    ])
    run_quiet([str(E2TOOLS["debugfs"]), "-w", "-R", "fallocate /reader.slots 0 16383", str(output.resolve(strict=True))])
    if any(debugfs_bmap(output, index) <= 0 for index in (0, 8192, 16383)):
        fail("ext2 state snapshot is not fully allocated")
    run_quiet([str(E2TOOLS["e2fsck"]), "-fn", str(output.resolve(strict=True))])
    os.chmod(output, 0o600)
    with output.open("rb") as image:
        os.fsync(image.fileno())


def nft_policy(instance: int, relays: list[tuple[str, int]], tap: str, uplink: str,
               guest_mac: str) -> str:
    table = f"reader_{instance}"
    relay_list = ",\n        ".join(f"{address} . {port}" for address, port in relays)
    return f'''# Rendered for one guest. Review and apply only inside its private netns.
table inet {table} {{
    set tor_relays {{
        type ipv4_addr . inet_service
        size 16384
        elements = {{ {relay_list} }}
    }}
    set nonglobal {{
        type ipv4_addr
        flags interval
        elements = {{ 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8,
            169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.0.2.0/24,
            192.168.0.0/16, 198.18.0.0/15, 198.51.100.0/24,
            203.0.113.0/24, 224.0.0.0/3 }}
    }}
    chain input {{
        type filter hook input priority filter; policy drop;
        iifname "lo" accept
        iifname "{tap}" ether saddr {guest_mac} ip saddr {GUEST_IP} ip daddr {GATEWAY_IP} udp sport 9000 udp dport 51820 counter accept
    }}
    chain forward {{
        type filter hook forward priority filter; policy drop;
        iifname "{uplink}" oifname "{tap}" ip saddr . tcp sport @tor_relays ether daddr {guest_mac} ip daddr {GUEST_IP} ct state established,related counter accept
        iifname "{tap}" ip daddr @nonglobal counter drop
        iifname "{tap}" oifname "{uplink}" ether saddr {guest_mac} ip saddr {GUEST_IP} ip daddr . tcp dport @tor_relays counter accept
    }}
    chain output {{
        type filter hook output priority filter; policy drop;
        oifname "lo" accept
        oifname "{tap}" ether daddr {guest_mac} ip daddr {GUEST_IP} udp sport 51820 udp dport 9000 counter accept
    }}
    chain postrouting {{
        type nat hook postrouting priority srcnat; policy accept;
        oifname "{uplink}" ip saddr {GUEST_IP} ip daddr . tcp dport @tor_relays masquerade
    }}
}}
'''


def validate_names(instance: int, tap: str, uplink: str, namespace: str) -> None:
    if not 1 <= instance <= 254:
        fail("instance ID must be 1..254")
    for label, value in (("TAP interface", tap), ("uplink interface", uplink), ("network namespace", namespace)):
        if not IFNAME_RE.fullmatch(value):
            fail(f"{label} is invalid")
    if tap == uplink:
        fail("TAP and uplink interface names must differ")


def firecracker_config(root: Path, kernel: Path, state: Path, pin: str,
                       tap: str, instance: int) -> dict:
    mac = f"06:00:ac:10:{(instance >> 8) & 255:02x}:{instance & 255:02x}"
    boot_args = (
        "console=ttyS0 earlycon panic=-1 loglevel=error i8042.exist "
        "root=/dev/vda rootfstype=puzzlefs ro init=/init "
        f"puzzlefs_sha256={pin} hsm.raw=1 hsm.state=/dev/reader-slots hsm.smoke=0 "
        f"hsm.iface=eth0 hsm.ip={GUEST_IP} hsm.netmask=255.255.255.0 hsm.gateway={GATEWAY_IP}"
    )
    return {
        "boot-source": {"kernel_image_path": "vmlinux", "boot_args": boot_args},
        # The pinned Asterinas kernel presents the second MMIO disk as vda.
        # Keep writable state first and the read-only PuzzleFS root second.
        "drives": [
            {"drive_id": "state", "path_on_host": "state.ext2", "is_root_device": False,
             "is_read_only": False, "cache_type": "Writeback"},
            {"drive_id": "root", "path_on_host": "rootfs.pzfs", "is_root_device": False,
             "is_read_only": True},
        ],
        "machine-config": {"vcpu_count": 2, "mem_size_mib": 1024},
        "network-interfaces": [
            {"iface_id": "eth0", "host_dev_name": tap, "guest_mac": mac},
        ],
    }


def write_json(path: Path, value: dict, mode: int = 0o600) -> None:
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    os.chmod(path, mode)


def copy_pinned_binary(source: Path, destination: Path, expected_sha256: str) -> None:
    source = regular_file(source, "pinned runtime executable", executable=True)
    shutil.copyfile(source, destination)
    os.chmod(destination, 0o555)
    if sha256(destination) != expected_sha256:
        fail("runtime executable changed while preparing the bundle")


def runtime_command(bundle: Path, instance: int, namespace: str) -> list[str]:
    uid = 60000 + instance
    jailer = bundle / "bin/jailer"
    firecracker = bundle / "bin/firecracker"
    return [
        str(jailer), "--id", f"reader-{instance}",
        "--exec-file", str(firecracker),
        "--chroot-base-dir", str(bundle / "jailer-base"),
        "--netns", f"/run/netns/{namespace}", "--uid", str(uid), "--gid", str(uid),
        "--cgroup-version", "2", "--parent-cgroup", "private-reader",
        "--cgroup", "memory.max=1610612736", "--cgroup", "pids.max=64",
        "--cgroup", "cpu.max=200000 100000", "--resource-limit", "no-file=512",
        "--resource-limit", f"fsize={STATE_IMAGE_SIZE}", "--", "--no-api",
        "--config-file", "reader.json",
    ]


def launch_script(bundle: Path, instance: int, namespace: str) -> str:
    command = runtime_command(bundle, instance, namespace)
    uid = 60000 + instance
    prelude = [
        "#!/bin/sh",
        "set -eu",
        'if [ "$(id -u)" -ne 0 ]; then echo "run as root" >&2; exit 1; fi',
        f"if getent passwd {uid} >/dev/null || getent group {uid} >/dev/null; then echo 'reserved jailer uid/gid already exists' >&2; exit 1; fi",
        "test -d /sys/fs/cgroup/private-reader || { echo 'private-reader cgroup parent is required' >&2; exit 1; }",
        f"test -r /run/netns/{namespace} || {{ echo 'prepared network namespace is missing' >&2; exit 1; }}",
        "/usr/bin/flock -n " + shlex.quote(str(bundle / "state.lock")) + " -- " + shlex.join(command),
    ]
    return "\n".join(prelude) + "\n"


def verify_input_set(args, reference: Path = REFERENCE) -> tuple[Path, dict, Path, dict[str, str], Path, list[tuple[str, int]], list[int]]:
    pins = parse_pins(args.pins)
    runtime, report, runtime_hashes = verify_candidate(args.candidate, pins, reference)
    broker = regular_file(args.broker_cli or (runtime / "bin/headscale_mini"), "broker checker", executable=True)
    if sha256(broker) != pins["broker_sha256"] or runtime_hashes["bin/headscale_mini"] != pins["broker_sha256"]:
        fail("broker checker hash does not match the image and trusted pin")
    slots = private_file(args.slots, "prepacked reader.slots")
    sequences = inspect_slots(slots)
    relays = relay_rows(args.relay_allowlist)
    validate_names(args.instance_id, args.tap, args.uplink, args.namespace)
    return runtime, report, broker, runtime_hashes, slots, relays, sequences


def prepare_bundle(args, *, preflight: bool = False, reference: Path = REFERENCE) -> Path:
    if not preflight and os.geteuid() != 0:
        fail("production prepare requires root; use preflight for unprivileged checks")
    parent, destination = output_path(args.output, "bundle output")
    runtime, report, broker, runtime_hashes, slots, relays, sequences = verify_input_set(args, reference)
    if not preflight and slots.stat().st_uid != 0:
        fail("production reader.slots must be root-owned")
    lock_path = parent / ("." + destination.name + ".prepare.lock")
    try:
        lockfd = os.open(lock_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    except OSError:
        fail("bundle preparation lock exists")
    os.close(lockfd)
    stage = Path(tempfile.mkdtemp(prefix="." + destination.name + ".stage-", dir=parent))
    os.chmod(stage, 0o700)
    try:
        work = stage / "work"
        work.mkdir(mode=0o700)
        checker = work / "headscale_mini"
        copy_pinned_binary(broker, checker, runtime_hashes["bin/headscale_mini"])
        config = unpack_and_check(checker, slots, work / "unpack")
        if config.get("sync_bind") != SYNC_BIND or config.get("sync_hub") != SYNC_HUB:
            fail("broker sync config changed after validation")
        state = stage / "state.ext2"
        create_ext2_state(slots, state, work)
        os.chmod(state, 0o600)
        kernel = runtime / "vmlinux"
        rootfs = Path(args.candidate).resolve(strict=True) / "release-test/rootfs.pzfs"
        fc = firecracker_config(rootfs, kernel, state,
                                report["manifest_sha256"], args.tap, args.instance_id)
        write_json(stage / "firecracker.json", fc)
        guest_mac = fc["network-interfaces"][0]["guest_mac"]
        (stage / "policy.nft").write_text(
            nft_policy(args.instance_id, relays, args.tap, args.uplink, guest_mac), encoding="ascii")
        os.chmod(stage / "policy.nft", 0o600)
        (stage / "state.lock").touch(mode=0o600, exist_ok=False)
        metadata = {
            "schema": 1, "preflight_only": preflight, "instance_id": args.instance_id,
            "network_namespace": args.namespace, "tap": args.tap, "uplink": args.uplink,
            "guest_ip": GUEST_IP, "sync_bind": config["sync_bind"], "sync_hub": config["sync_hub"],
            "kernel_sha256": sha256(kernel),
            "rootfs_sha256": sha256(rootfs),
            "manifest_sha256": report["manifest_sha256"],
            "broker_sha256": runtime_hashes["bin/headscale_mini"],
            "state_ext2_sha256": sha256(state), "relay_allowlist_sha256": sha256(args.relay_allowlist),
            "slot_generations": sequences,
        }
        write_json(stage / "bundle.json", metadata)
        if not preflight:
            binaries = stage / "bin"
            binaries.mkdir(mode=0o700)
            copy_pinned_binary(runtime / "bin/jailer", binaries / "jailer", runtime_hashes["bin/jailer"])
            copy_pinned_binary(runtime / "bin/firecracker", binaries / "firecracker", runtime_hashes["bin/firecracker"])
            root = stage / "jailer-base/firecracker" / f"reader-{args.instance_id}" / "root"
            root.mkdir(mode=0o755, parents=True)
            for name, source in (("vmlinux", kernel), ("rootfs.pzfs", rootfs)):
                shutil.copyfile(source, root / name)
                os.chmod(root / name, 0o444)
                expected = runtime_hashes["vmlinux"] if name == "vmlinux" else report["root_sha256"]
                if sha256(root / name) != expected:
                    fail(f"{name} changed while preparing the jailer root")
            # Keep a single inode for offline backup and the jailed guest.
            os.link(state, root / "state.ext2")
            os.chown(state, 60000 + args.instance_id, 60000 + args.instance_id)
            os.chmod(state, 0o600)
            shutil.copyfile(stage / "firecracker.json", root / "reader.json")
            os.chmod(root / "reader.json", 0o444)
            (stage / "jailer-command.json").write_text(
                json.dumps(runtime_command(destination, args.instance_id, args.namespace), indent=2) + "\n",
                encoding="utf-8")
            os.chmod(stage / "jailer-command.json", 0o600)
            (stage / "launch.sh").write_text(
                launch_script(destination, args.instance_id, args.namespace), encoding="utf-8")
            os.chmod(stage / "launch.sh", 0o700)
        shutil.rmtree(work)
        os.chmod(stage / "state.ext2", 0o600)
        os.chmod(stage / "state.lock", 0o600)
        os.rename(stage, destination)
        return destination
    except Exception:
        shutil.rmtree(stage, ignore_errors=True)
        raise
    finally:
        try:
            lock_path.unlink()
        except FileNotFoundError:
            pass


def bundle_info(bundle: Path, *, require_launchable: bool = True) -> tuple[Path, dict]:
    bundle = private_dir(bundle, "prepared bundle")
    info = read_json(bundle / "bundle.json", "bundle metadata")
    if info.get("schema") != 1 or info.get("preflight_only") is not False:
        fail("bundle is preflight-only or unsupported")
    if require_launchable and not (bundle / "launch.sh").is_file():
        fail("bundle does not contain a launcher")
    state = private_file(bundle / "state.ext2", "state.ext2")
    if state.stat().st_size != STATE_IMAGE_SIZE:
        fail("state.ext2 has an unexpected size")
    lock = private_file(bundle / "state.lock", "state lock")
    if lock.stat().st_uid != bundle.stat().st_uid:
        fail("state lock and bundle owners differ")
    return state, info


def acquire_stopped_lock(path: Path) -> int:
    fd = os.open(path, os.O_RDWR | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(fd)
        fail("state is locked by a running launcher")
    return fd


def extract_stopped(bundle: Path, output: Path, broker_path: Path, *, backup: bool,
                    stopped: bool) -> Path:
    if not stopped:
        fail("pass --stopped only after the foreground launcher has exited")
    bundle = private_dir(bundle, "prepared bundle")
    state, info = bundle_info(bundle)
    broker = regular_file(broker_path, "broker checker", executable=True)
    if sha256(broker) != info.get("broker_sha256"):
        fail("broker checker hash does not match prepared bundle")
    parent, destination = output_path(output, "offline output")
    lockfd = acquire_stopped_lock(bundle / "state.lock")
    stage = Path(tempfile.mkdtemp(prefix="." + destination.name + ".offline-", dir=parent))
    os.chmod(stage, 0o700)
    try:
        run_quiet([str(E2TOOLS["e2fsck"]), "-fn", str(state)])
        if backup:
            shutil.copyfile(state, stage / "state.ext2")
            os.chmod(stage / "state.ext2", 0o600)
            run_quiet([str(E2TOOLS["e2fsck"]), "-fn", str((stage / "state.ext2").resolve(strict=True))])
        run_quiet([str(E2TOOLS["debugfs"]), "-R", "dump /reader.slots reader.slots", str(state.resolve(strict=True))], cwd=stage)
        slots = stage / "reader.slots"
        if not slots.is_file() or slots.is_symlink() or slots.stat().st_size != SLOT_SIZE:
            fail("offline ext2 image has no complete reader.slots file")
        os.chmod(slots, 0o600)
        inspect_slots(slots)
        checker = stage / ".broker-check"
        copy_pinned_binary(broker, checker, info["broker_sha256"])
        decoded = stage / "decoded"
        config = unpack_and_check(checker, slots, decoded)
        if config.get("sync_bind") != info.get("sync_bind") or config.get("sync_hub") != info.get("sync_hub"):
            fail("stopped state network config differs from prepared bundle")
        os.rename(decoded / "reader", stage / "reader")
        shutil.rmtree(decoded)
        checker.unlink()
        hashes = {"reader.slots": sha256(slots)}
        if backup:
            hashes["state.ext2"] = sha256(stage / "state.ext2")
        for base, dirs, files in os.walk(stage / "reader", followlinks=False):
            for name in dirs:
                if (Path(base) / name).is_symlink():
                    fail("offline state contains a symlink")
            for name in files:
                file = Path(base) / name
                if not stat.S_ISREG(file.lstat().st_mode):
                    fail("offline state contains a non-regular file")
                rel = file.relative_to(stage).as_posix()
                hashes[rel] = sha256(file)
        with (stage / "SHA256SUMS").open("x", encoding="ascii") as manifest:
            for name, digest in sorted(hashes.items()):
                manifest.write(f"{digest}  {name}\n")
        os.chmod(stage / "SHA256SUMS", 0o600)
        os.rename(stage, destination)
        return destination
    except Exception:
        shutil.rmtree(stage, ignore_errors=True)
        raise
    finally:
        fcntl.flock(lockfd, fcntl.LOCK_UN)
        os.close(lockfd)


def add_input_args(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--candidate", type=Path, required=True,
                        help="Asterinas candidate with image/ and release-test/ gate output")
    parser.add_argument("--pins", type=Path, required=True, help="private, independently trusted SHA-256 pins JSON")
    parser.add_argument("--broker-cli", type=Path,
                        help="host CLI matching the embedded candidate broker (defaults to image/bin/headscale_mini)")
    parser.add_argument("--slots", type=Path, required=True, help="private prepacked 64 MiB reader.slots")
    parser.add_argument("--relay-allowlist", type=Path, required=True,
                        help="numeric IPv4/TCP tuples from a trusted current Tor consensus")
    parser.add_argument("--output", type=Path, required=True, help="new private output directory")
    parser.add_argument("--instance-id", type=int, required=True, help="1..254; reserve UID/GID 60000+ID")
    parser.add_argument("--namespace", required=True, help="pre-created private netns name (not created here)")
    parser.add_argument("--tap", default="guest", help="pre-created TAP name inside that netns")
    parser.add_argument("--uplink", default="uplink", help="pre-created uplink name inside that netns")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    prepare_parser = sub.add_parser("prepare", help="build a root-only runnable jailer bundle")
    add_input_args(prepare_parser)
    preflight_parser = sub.add_parser("preflight", help="unprivileged validation; no launcher is emitted")
    add_input_args(preflight_parser)
    for name in ("extract", "backup"):
        item = sub.add_parser(name, help="inspect a stopped prepared disk privately")
        item.add_argument("--bundle", type=Path, required=True)
        item.add_argument("--broker-cli", type=Path, required=True)
        item.add_argument("--output", type=Path, required=True, help="new private output directory")
        item.add_argument("--stopped", action="store_true", help="confirm launcher exited")
    args = parser.parse_args(argv)
    try:
        if args.command in ("prepare", "preflight"):
            bundle = prepare_bundle(args, preflight=args.command == "preflight")
            print("preflight passed; no launcher emitted" if args.command == "preflight"
                  else "Asterinas bundle prepared")
        else:
            path = extract_stopped(args.bundle, args.output, args.broker_cli,
                                   backup=args.command == "backup", stopped=args.stopped)
            print("offline backup verified" if args.command == "backup" else "offline state extracted")
        return 0
    except (DeployError, OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"asterinas prepare: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
