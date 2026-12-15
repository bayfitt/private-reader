#!/usr/bin/env python3
"""Exercise raw two-slot persistence through disposable Firecracker boots."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import time
import zlib

SECTOR = 4096
HALF = 32 * 1024 * 1024
DISK_SIZE = 2 * HALF
MAGIC = b"PRSTATE1"
BOOT_MARKER = re.compile(r"headscale_mini: boot verified \(state=(new|restored), generation=([0-9]+)\)")
SAFE_LOG = re.compile(
    r"headscale_mini: (?:PID 1 setup complete;|AF_PACKET blocked with SIGSYS|boot verified|startup or service failure:)"
    r"|Kernel panic|panicked at|Oops:"
)
ANSI_ESCAPE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
LONG_HEX = re.compile(r"\b[0-9a-fA-F]{32,}\b")


class BootFailure(RuntimeError):
    pass


def resolve_image(path: Path) -> Path:
    path = path.expanduser()
    if path.is_dir():
        return path.resolve()
    if not path.is_file():
        raise BootFailure(f"image path does not exist: {path}")
    contents = path.read_text(errors="replace").strip()
    for line in reversed(contents.splitlines()):
        candidate = Path(line.strip())
        if candidate.is_dir():
            return candidate.resolve()
    raise BootFailure(f"image reference is not ready or has no output path: {path}")


def make_disk(path: Path) -> None:
    with path.open("xb") as disk:
        disk.truncate(DISK_SIZE)
        disk.flush()
        os.fsync(disk.fileno())


def sync_disk(path: Path) -> None:
    fd = os.open(path, os.O_RDWR)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def slot_header(path: Path, offset: int):
    with path.open("rb") as disk:
        disk.seek(offset)
        header = disk.read(SECTOR)
        if len(header) != SECTOR:
            raise BootFailure("short raw slot header")
        if header == bytes(SECTOR):
            return None
        if header[:8] != MAGIC:
            raise BootFailure("raw slot header magic changed")

        seq, length = struct.unpack_from("<QQ", header, 8)
        if seq == 0 or length == 0 or length > HALF - SECTOR:
            raise BootFailure("raw slot header fields are invalid")
        crc = struct.unpack_from("<I", header, 56)[0]
        if zlib.crc32(header[:56]) & 0xFFFFFFFF != crc:
            return {"corrupt": True, "seq": seq}

        padded = ((length + SECTOR - 1) // SECTOR) * SECTOR
        payload_area = disk.read(padded)
        if len(payload_area) != padded:
            raise BootFailure("short raw slot payload")
        payload = payload_area[:length]
        expected = bytearray(SECTOR)
        expected[:8] = MAGIC
        struct.pack_into("<QQ", expected, 8, seq, length)
        expected[24:56] = hashlib.sha256(payload).digest()
        struct.pack_into("<I", expected, 56, zlib.crc32(expected[:56]) & 0xFFFFFFFF)
        if bytes(expected) != header or hashlib.sha256(payload).digest() != header[24:56]:
            raise BootFailure("raw slot commit does not match its payload")
        return {"seq": seq, "length": length}


def filtered_lines(serial: Path):
    lines = serial.read_text(errors="replace").splitlines()
    return [
        LONG_HEX.sub("<redacted-hex>", ANSI_ESCAPE.sub("", line)).strip()
        for line in lines
        if SAFE_LOG.search(line)
    ]


def append_private_diagnostics(path: Path | None, label: str, serial: Path) -> None:
    if path is None:
        return
    text = serial.read_text(errors="replace")
    text = ANSI_ESCAPE.sub("", text)
    text = LONG_HEX.sub("<redacted-hex>", text)
    text = text[-2 * 1024 * 1024 :]
    with path.open("a", encoding="utf-8") as stream:
        stream.write(f"===== {label} =====\n")
        stream.write(text)
        if text and not text.endswith("\n"):
            stream.write("\n")
    path.chmod(0o600)


def run_boot(
    firecracker: Path,
    kernel: Path,
    initrd: Path,
    disk: Path,
    work: Path,
    expected_state: str,
    label: str,
    result_log: Path,
    kernel_name: str,
    cpus: int,
    private_log: Path | None,
):
    log_level = " loglevel=error i8042.exist" if kernel_name == "main" else ""
    spec = {
        "boot-source": {
            "kernel_image_path": str(kernel.resolve()),
            "initrd_path": str(initrd.resolve()),
            "boot_args": (
                "console=ttyS0 earlycon rdinit=/init panic=-1 "
                f"hsm.state=/dev/vda hsm.smoke=1 hsm.raw=1{log_level}"
            ),
        },
        "drives": [
            {
                "drive_id": "raw-state",
                "path_on_host": str(disk.resolve()),
                "is_root_device": False,
                "is_read_only": False,
                "cache_type": "Writeback",
            }
        ],
        "network-interfaces": [],
        "machine-config": {"vcpu_count": 1, "mem_size_mib": 1024},
    }
    # Deliberately omit rng-devices: this checks boot without a virtio RNG.
    spec["machine-config"]["vcpu_count"] = cpus
    config = work / "guest.json"
    config.write_text(json.dumps(spec))
    serial = work / f"{label}.serial"
    child = None
    timeout_seconds = 60
    failure_reason = None
    timed_out = False
    with serial.open("wb") as output:
        child = subprocess.Popen(
            [str(firecracker), "--no-api", "--config-file", str(config)],
            cwd=work,
            stdin=subprocess.DEVNULL,
            stdout=output,
            stderr=subprocess.STDOUT,
        )
        deadline = time.monotonic() + timeout_seconds
        text = ""
        try:
            while time.monotonic() < deadline:
                if child.poll() is not None:
                    failure_reason = f"Firecracker exited with status {child.returncode}"
                    break
                output.flush()
                data = serial.read_bytes()[-1024 * 1024 :]
                text = data.decode(errors="replace")
                if kernel_name == "main":
                    # Firecracker exits when Asterinas resets via i8042.
                    # Require that exit in addition to the serial marker.
                    time.sleep(0.05)
                    continue
                if "headscale_mini: boot verified" in text:
                    break
                if "Kernel panic" in text:
                    failure_reason = "guest logged a kernel panic"
                    break
                if "panicked at" in text:
                    failure_reason = "guest logged a panic"
                    break
                if "headscale_mini: startup or service failure:" in text:
                    failure_reason = "guest reported startup or service failure"
                    break
                time.sleep(0.1)
            else:
                timed_out = True
        finally:
            if child.poll() is None:
                # The smoke init syncs the raw snapshot before powering off.
                child.terminate()
                try:
                    child.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()

    safe = filtered_lines(serial)
    append_private_diagnostics(private_log, label, serial)
    if kernel_name == "main":
        if timed_out or child.returncode != 0:
            raise BootFailure(f"{label}: guest did not shut down cleanly (status={child.returncode})")
        if any(re.search(r"Kernel panic|panicked at|Oops:", line) for line in safe):
            raise BootFailure(f"{label}: panic during shutdown")
        safe.append("Firecracker exited cleanly (status=0)")
    append_safe_log(result_log, kernel_name, label, safe)
    marker = next((BOOT_MARKER.search(line) for line in safe if BOOT_MARKER.search(line)), None)
    if expected_state == "corrupt":
        if marker is not None or not any("unrecognized or corrupt disk" in line for line in safe):
            raise BootFailure(f"{label}: missing explicit rejection of corrupt disk")
        return safe
    if marker is None:
        detail = f"timed out after {timeout_seconds}s" if timed_out else failure_reason
        if detail is None:
            status = child.returncode if child is not None else "not started"
            detail = f"guest exited/status={status}"
        raise BootFailure(
            f"{label}: {detail} without successful smoke restore; see private log"
        )
    if marker.group(1) != expected_state:
        raise BootFailure(
            f"{label}: expected state={expected_state}, got state={marker.group(1)}"
        )
    if not any("AF_PACKET blocked with SIGSYS" in line for line in safe):
        raise BootFailure(f"{label}: AF_PACKET SIGSYS self-test marker was missing")
    return safe


def append_safe_log(output: Path, name: str, label: str, lines: list[str]) -> None:
    with output.open("a", encoding="utf-8") as stream:
        stream.write(f"[{name} {label}]\n")
        for line in lines:
            stream.write(line + "\n")
    output.chmod(0o600)


def test_kernel(
    name: str,
    image: Path,
    kernel: Path,
    output: Path,
    cpus: int,
    private_log: Path | None,
) -> None:
    firecracker = image / "bin/firecracker"
    initrd = image / "initramfs.cpio.gz"
    for required in [firecracker, initrd, kernel]:
        if not required.is_file():
            raise BootFailure(f"missing boot artifact: {required}")

    with tempfile.TemporaryDirectory(prefix=f"raw-{name}-") as temp:
        work = Path(temp)
        disk = work / "state.raw"
        make_disk(disk)

        for index, expected in [(1, "new"), (2, "restored")]:
            run_boot(
                firecracker,
                kernel,
                initrd,
                disk,
                work,
                expected,
                f"boot{index}",
                output,
                name,
                cpus,
                private_log,
            )
            sync_disk(disk)
            first = slot_header(disk, 0)
            second = slot_header(disk, HALF)
            if index == 1 and not (
                first and first["seq"] == 3 and second and second["seq"] == 2
            ):
                raise BootFailure(f"{name}: first durable commits are not generations 2 and 3")
            if index == 2 and not (
                first and first["seq"] == 3 and second and second["seq"] == 4
            ):
                raise BootFailure(f"{name}: second durable commits are not generations 3 and 4")

        with disk.open("r+b") as raw:
            raw.seek(HALF + 56)
            old = raw.read(1)
            if len(old) != 1:
                raise BootFailure(f"{name}: could not read newest commit CRC")
            raw.seek(HALF + 56)
            raw.write(bytes([old[0] ^ 1]))
            raw.flush()
            os.fsync(raw.fileno())

        older = slot_header(disk, 0)
        newer = slot_header(disk, HALF)
        if not (older and older["seq"] == 3 and newer and newer.get("corrupt")):
            raise BootFailure(f"{name}: bit flip did not invalidate only the newest commit")

        run_boot(
            firecracker,
            kernel,
            initrd,
            disk,
            work,
            "restored",
            "boot3-fallback",
            output,
            name,
            cpus,
            private_log,
        )
        sync_disk(disk)
        first = slot_header(disk, 0)
        second = slot_header(disk, HALF)
        if not (first and first["seq"] == 3 and second and second["seq"] == 4):
            raise BootFailure(f"{name}: fallback boot did not preserve and rewrite both headers")
        if name == "main":
            # Damage both payloads, preserving valid header CRCs. The broker
            # must reject them and leave the disk untouched for recovery.
            with disk.open("r+b") as raw:
                for offset in (SECTOR, HALF + SECTOR):
                    raw.seek(offset)
                    old = raw.read(1)
                    raw.seek(offset)
                    raw.write(bytes([old[0] ^ 1]))
                raw.flush()
                os.fsync(raw.fileno())
            with disk.open("rb") as raw:
                before = hashlib.file_digest(raw, "sha256").digest()
            run_boot(firecracker, kernel, initrd, disk, work, "corrupt",
                     "boot4-both-corrupt", output, name, cpus, private_log)
            with disk.open("rb") as raw:
                if hashlib.file_digest(raw, "sha256").digest() != before:
                    raise BootFailure("rejected disk was modified")
            append_safe_log(output, name, "disk-check", ["Corrupt disk unchanged"])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path, help="Nix #image output directory or path file")
    parser.add_argument("main_kernel", type=Path, help="Asterinas PVH ELF")
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=Path.cwd(),
        help="directory for filtered raw-linux and raw-main logs",
    )
    parser.add_argument(
        "--target",
        choices=["linux", "main", "all"],
        default="all",
        help="which kernel sequence to run",
    )
    parser.add_argument(
        "--asterinas-only",
        action="store_true",
        help="run only the Asterinas kernel sequence",
    )
    parser.add_argument(
        "--main-cpus",
        type=int,
        default=1,
        help="vCPU count for the main Asterinas kernel",
    )
    parser.add_argument(
        "--private-main-log",
        type=Path,
        help="optional sanitized serial diagnostics for main-kernel boots",
    )
    args = parser.parse_args()
    if args.asterinas_only:
        args.target = "main"

    image = resolve_image(args.image)
    main_kernel = args.main_kernel.expanduser().resolve()
    linux_kernel = image / "vmlinux"
    args.output_dir.mkdir(parents=True, exist_ok=True)
    linux_log = args.output_dir / "raw-linux"
    main_log = args.output_dir / "raw-main"
    if args.target in ("linux", "all"):
        linux_log.write_text("")
        linux_log.chmod(0o600)
    if args.target in ("main", "all"):
        main_log.write_text("")
        main_log.chmod(0o600)
    if args.private_main_log is not None:
        args.private_main_log.parent.mkdir(parents=True, exist_ok=True)
        args.private_main_log.write_text("")
        args.private_main_log.chmod(0o600)

    try:
        targets = [
            ("linux", linux_kernel, linux_log),
            ("main", main_kernel, main_log),
        ]
        for name, kernel, logfile in targets:
            if args.target not in (name, "all"):
                continue
            cpus = args.main_cpus if name == "main" else 1
            private_log = args.private_main_log if name == "main" else None
            test_kernel(name, image, kernel, logfile, cpus, private_log)
            print(f"{name}: raw persistence, fallback recovery, and AF_PACKET SIGSYS passed")
    except (BootFailure, OSError, subprocess.SubprocessError) as error:
        print(f"raw boot test failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
