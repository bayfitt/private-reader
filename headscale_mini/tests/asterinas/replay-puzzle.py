#!/usr/bin/env python3
"""Replay the packaged PuzzleFS release in isolated, disposable Firecracker VMs."""
import argparse
from pathlib import Path
import runpy
import tempfile

HERE = Path(__file__).resolve().parent
REPORT = HERE.parents[2] / "reader-control-hardening"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--firecracker", type=Path,
                        default=REPORT / "artifacts/release/image/bin/firecracker")
    args = parser.parse_args()
    fc = args.firecracker.resolve()
    images = REPORT / "artifacts/puzzle"
    suite = runpy.run_path(str(HERE / "puzzle-boot.py"))
    run, sha, require = suite["run"], suite["sha"], suite["require"]
    reference = HERE.parents[1] / "nix/asterinas-reference.sha256"
    hashes = dict(reversed(line.split()) for line in reference.read_text().splitlines())
    require(sha(fc) == hashes["bin/firecracker"], "expected the pinned Firecracker executable")
    print(run("sha256sum", "-c", "SHA256SUMS", cwd=images), flush=True)
    kernel, root = images / "vmlinux", images / "rootfs.pzfs"
    pin = (images / "manifest.sha256").read_text().strip()
    with tempfile.TemporaryDirectory(prefix="reader-puzzle-") as tmp:
        work = Path(tmp)
        state = suite["make_state"](work)
        config = suite["config"](root, state, kernel, pin)
        for stage in ("new", "restored"):
            suite["boot"](stage, fc, config, work, work, stage)
            print((work / (stage + ".log")).read_text(), flush=True)
        run("/usr/sbin/e2fsck", "-fn", state)
        broken = work / "damaged.pzfs"
        run(images / "puzzlefs-pack", "--tamper", root, broken, "/bin/headscale_mini")
        suite["boot"]("damaged", fc, suite["config"](broken, state, kernel, pin),
                      work, work, "tampered")
        print((work / "damaged.log").read_text(), flush=True)
    run("sha256sum", "-c", "SHA256SUMS", cwd=images)


if __name__ == "__main__":
    main()
