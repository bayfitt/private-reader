#!/usr/bin/env python3
"""Boot a fresh PuzzleFS release twice and verify its offline Arti probe."""
import argparse
import hashlib
import json
import struct
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent
PUZZLE = runpy.run_path(str(HERE / "puzzle-boot.py"))
ANSI_ESCAPE = PUZZLE["slots"].ANSI_ESCAPE


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def boot(label, firecracker, guest, work, out, timeout):
    config_path = out / f"{label}-guest.json"
    config_path.write_text(json.dumps(guest, indent=2) + "\n")
    config_path.chmod(0o600)
    serial = out / f"{label}.log"
    proc = None
    with serial.open("wb") as log:
        proc = subprocess.Popen(
            [str(firecracker), "--no-api", "--config-file", str(config_path)],
            cwd=work,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
        )
        deadline = time.monotonic() + timeout
        try:
            while proc.poll() is None and time.monotonic() < deadline:
                time.sleep(0.1)
                if re.search(rb"panicked at|Kernel panic|Oops:", serial.read_bytes()):
                    break
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()

    serial.chmod(0o600)
    raw = serial.read_bytes()
    text = ANSI_ESCAPE.sub("", raw.decode(errors="replace"))
    with serial.open("a", encoding="utf-8") as log:
        log.write(f"\nFirecracker status={proc.returncode}\n")
    failure = f"{label} failed; full serial log: {serial}\n{text[-3000:]}"
    require(proc.returncode == 0, failure)
    require(not re.search(r"panicked at|Kernel panic|Oops:", text), failure)
    require("offline Arti verified" in text, failure)
    require("offline fchown SIGSYS verified" in text, failure)
    require("offline AF_PACKET SIGSYS verified" in text, failure)
    previous_boot = 0 if label == "boot1" else 1
    boot_number = previous_boot + 1
    require(
        f"offline redb previous={previous_boot} committed boot={boot_number}" in text,
        failure,
    )
    onions = re.findall(r"offline onion=(\S+)", text)
    require(len(onions) == 1 and re.fullmatch(r"[a-z2-7]{56}\.onion", onions[0]), failure)
    restored = "true" if label == "boot2" else "false"
    require(f"offline onion={onions[0]} restored={restored}" in text, failure)
    print(f"{label}: passed (offline onion={onions[0]})", flush=True)
    return onions[0]


def check_ext2(state, out):
    result = subprocess.run(
        ["/usr/sbin/e2fsck", "-fn", str(state)],
        capture_output=True,
        text=True,
        check=False,
    )
    (out / "e2fsck.log").write_text(result.stdout + result.stderr)
    (out / "e2fsck.log").chmod(0o600)
    require(result.returncode == 0, "e2fsck -fn failed; see e2fsck.log")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ["image", "kernel", "rootfs", "out"]:
        parser.add_argument(name, type=lambda value: Path(value).expanduser().resolve())
    parser.add_argument("--timeout", type=int, default=60,
                        help="seconds to wait for each guest to shut down (default: 60)")
    args = parser.parse_args()
    require(args.timeout > 0, "timeout must be positive")
    require(args.image.is_dir(), f"image directory does not exist: {args.image}")
    for path in (args.kernel, args.rootfs):
        require(path.is_file(), f"boot input does not exist: {path}")

    os.umask(0o077)
    args.out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix="offline-boot-", dir=args.out) as temp:
        work = Path(temp)
        root = args.rootfs
        with root.open("rb") as f:
            magic, ver, flags, off, size, digest = struct.unpack("<8sIIQQ32s", f.read(64))
            require((magic, ver, flags) == (b"PZFS_BLK", 1, 0), "bad PuzzleFS header")
            require(64 <= off <= off + size <= root.stat().st_size, "bad manifest bounds")
            f.seek(off)
            require(hashlib.sha256(f.read(size)).digest() == digest, "bad manifest digest")
        pin = digest.hex()
        (args.out / "manifest.sha256").write_text(pin + "\n")
        root_sha = PUZZLE["sha"](root)
        firecracker = args.image / "bin/firecracker"
        require(firecracker.is_file(), f"missing Firecracker executable: {firecracker}")

        # make_state creates a disposable 80 MiB ext2 volume with the broker's
        # sparse raw-slot backing file. With the pinned drive order it is vdb.
        state = PUZZLE["make_state"](work)
        guest = PUZZLE["config"](root, state, args.kernel, pin)
        boot_args = guest["boot-source"]["boot_args"]
        require(boot_args.count("hsm.smoke=1") == 1, "unexpected PuzzleFS boot arguments")
        guest["boot-source"]["boot_args"] = boot_args.replace(
            "hsm.smoke=1", "hsm.smoke=0 hsm.arti_probe=1"
        )
        require("hsm.smoke=1" not in guest["boot-source"]["boot_args"],
                "smoke mode must be disabled")
        require(guest["network-interfaces"] == [], "offline boot must have no NIC")
        require(guest["drives"][0]["path_on_host"] == str(state),
                "expected disposable ext2 state on /dev/vdb")

        first_onion = boot("boot1", firecracker, guest, work, args.out, args.timeout)
        second_onion = boot("boot2", firecracker, guest, work, args.out, args.timeout)
        require(first_onion == second_onion,
                f"offline onion changed between boots: {first_onion} != {second_onion}")
        require(PUZZLE["sha"](root) == root_sha, "PuzzleFS root changed during boot")
        check_ext2(state, args.out)
        (args.out / "offline-boot.json").write_text(json.dumps({
            "kernel_sha256": PUZZLE["sha"](args.kernel),
            "rootfs_sha256": root_sha,
            "manifest_sha256": pin,
            "offline_onion": first_onion,
            "boots": 2,
            "network_interfaces": 0,
            "ext2_check": True,
        }, indent=2) + "\n")
        (args.out / "offline-boot.json").chmod(0o600)
    print(f"offline probe passed; logs and evidence: {args.out}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        print(f"offline boot failed: {error}", file=sys.stderr)
        sys.exit(1)
