#!/usr/bin/env python3
"""Run each real kernel case through OSDK's VMM hook with no NIC or disk."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

CASES = (
    "accepts_seccompiler_masked_eq_and_long_jump_output",
    "supports_seccompiler_unsigned_order_comparisons",
    "rejects_malformed_or_unsupported_programs",
    "returns_only_actions_used_by_the_syscall_handler",
    "accepts_bpf_long_jump_offsets",
)


def vmm(case):
    kernel = Path(sys.argv[sys.argv.index("-kernel") + 1]).resolve(strict=True)
    image = Path(os.environ["KTEST_IMAGE"])
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        config = {"boot-source": {
            "kernel_image_path": str(kernel),
            "initrd_path": str(image / "initramfs.cpio.gz"),
            "boot_args": "console=ttyS0 earlycon loglevel=error i8042.exist"},
            "machine-config": {"vcpu_count": 2, "mem_size_mib": 1024},
            "drives": [], "network-interfaces": []}
        (tmp / "guest.json").write_text(json.dumps(config))
        serial = tmp / "serial"
        with serial.open("wb") as log:
            proc = subprocess.Popen([image / "bin/firecracker", "--no-api",
                                     "--config-file", "guest.json"], cwd=tmp,
                                    stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
            try:
                deadline = time.monotonic() + 45
                while time.monotonic() < deadline and proc.poll() is None:
                    raw = serial.read_bytes()
                    if b"All crates tested." in raw or b"FAILED" in raw:
                        break
                    time.sleep(.1)
            finally:
                # The OSDK runner expects QEMU's isa-debug-exit on port 0xf4.
                proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
        text = re.sub(r"\x1b\[[0-9;]*m", "", serial.read_text(errors="replace"))
        if (f"::seccomp::filter::tests::{case} ... ok" not in text or
                "test result: ok. 1 passed; 0 failed;" not in text or
                "[ktest runner] All crates tested." not in text or
                any(word in text for word in ("FAILED", "[caught panic]", "panicked at"))):
            sys.exit(text[-1800:])
        with open(os.environ["KTEST_EVIDENCE"], "a") as log:
            for line in text.splitlines():
                if line.startswith(("test aster_core::", "test result:", "[ktest runner] All crates")):
                    print(line, file=log)


def main():
    if "KTEST_IMAGE" in os.environ:
        vmm(os.environ["KTEST_CASE"])
        return
    if len(sys.argv) != 4:
        sys.exit("ktests.py PATCHED_REPO IMAGE NEW_EVIDENCE_DIR")
    repo, image, out = (Path(s).resolve() for s in sys.argv[1:])
    out.mkdir()
    for case in CASES:
        env = dict(os.environ, KTEST_IMAGE=str(image), KTEST_CASE=case,
                   KTEST_EVIDENCE=str(out / "ktests.log"), OVMF="off",
                   BOOT_METHOD="vmm-direct", BOOT_PROTOCOL="pvh", SMP="2",
                   MEM="2G", NETDEV="none", QEMU_DISPLAY="none")
        with (out / f"{case}.log").open("wb") as log:
            subprocess.run(["cargo", "osdk", "test", case, "--boot-method=vmm-direct",
                            "--features=pvh_boot", f"--initramfs={image}/initramfs.cpio.gz",
                            f"--qemu-exe={Path(__file__).resolve()}"], cwd=repo / "kernel/core",
                           env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
        if f"::{case} ... ok" not in (out / "ktests.log").read_text():
            sys.exit(f"Missing result for {case}")
        print(f"{case} passed", flush=True)


if __name__ == "__main__":
    main()
