#!/usr/bin/env python3
"""Time the broker's first PID 1 ready line. Uses KVM and a private temporary disk."""
import argparse
import os
from pathlib import Path
import selectors
import statistics
import subprocess
import tempfile
import time


def boot(directory, release):
    with selectors.DefaultSelector() as events:
        start = time.monotonic_ns()
        vm = subprocess.Popen(
            [release / "bin/firecracker", "--no-api", "--config-file", "config.json"],
            cwd=directory, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        try:
            events.register(vm.stdout, selectors.EVENT_READ)
            lines = bytearray()
            ready = None
            while (time.monotonic_ns() - start) < 30_000_000_000:
                if not events.select(0.25):
                    continue
                data = os.read(vm.stdout.fileno(), 16384)
                if not data:
                    break
                lines.extend(data)
                if ready is None and b"headscale_mini: PID 1 setup complete" in lines:
                    ready = (time.monotonic_ns() - start) / 1_000_000
                if ready is not None and b"headscale_mini: boot verified" in lines:
                    time.sleep(0.4)
                    return ready
                del lines[:-65536]
            raise RuntimeError(lines[-1200:].decode(errors="replace"))
        finally:
            if vm.poll() is None:
                vm.terminate()
                try:
                    vm.wait(3)
                except subprocess.TimeoutExpired:
                    vm.kill()
                    vm.wait()
            vm.stdout.close()


def sample(release, runs):
    with tempfile.TemporaryDirectory(prefix="private-reader-boot-") as tmp:
        root = Path(tmp)
        disk = root / "state.ext4"
        with disk.open("xb") as out:
            out.truncate(64 * 1024 * 1024)
        subprocess.run(["/usr/sbin/mkfs.ext4", "-q", disk], check=True)
        for name in ("vmlinux", "initramfs.cpio.gz"):
            (root / name).symlink_to(release / name)
        render = Path(__file__).resolve().parents[1] / "deploy/firecracker-config.sh"
        config = subprocess.check_output([render, "smoke"])
        (root / "config.json").write_bytes(config)
        samples = [round(boot(root, release), 1) for _ in range(runs)]
        print(f"{release.name}   median {statistics.median(samples):.1f} ms   runs {samples}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("images", nargs="+", type=Path)
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    for image in args.images:
        sample(image.resolve(), args.runs)
