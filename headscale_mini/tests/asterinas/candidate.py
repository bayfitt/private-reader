#!/usr/bin/env python3
"""Pack a fresh Snix candidate and run both guest suites without altering the baseline."""
import argparse
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
P = runpy.run_path(str(HERE / "puzzle-boot.py"))
run, require, sha = P["run"], P["require"], P["sha"]


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("base", "build", "out"):
        parser.add_argument(key, type=lambda s: Path(s).resolve(strict=True))
    parser.add_argument("--source", nargs=3, metavar=("KERNEL_DIR", "KERNEL_HASH", "PACKER_HASH"))
    args = parser.parse_args()
    image = args.out / "image"
    kernel = image / "vmlinux"
    trusted_kernels = {
        "736adeeb34c6eeb1c0624f1c19764dc391176823f3f1fbb07546741fe24f5906",  # redb413
        "9baa368b9d545b5c83c323993060d5c4aaf88e4e78f7a4121f6d2d0c00ecb4c1",  # bounded ICMP quote
    }
    trusted_pack = "5e8fdf4a1d5c2a5cc764612f2f3f16cbef67edfdd30f03c81776777bb9eaa7b5"
    if args.source:
        kernel_dir, kernel_pin, trusted_pack = args.source
        trusted_kernels = {kernel_pin}
        pack = Path(kernel_dir) / "puzzlefs-pack"
        vm = args.base
    else:
        pack = args.base / "puzzle/puzzlefs-pack"
        vm = args.base / "release/image"
    require(sha(pack) == trusted_pack, "unexpected PuzzleFS packer")
    require(sha(kernel) in trusted_kernels, "unexpected Asterinas kernel")
    require(sha(image / "bin/headscale_mini") == sha(args.build / "asterinas"), "broker mismatch")
    require(sha(image / "bin/firecracker") == sha(vm / "bin/firecracker"),
            "Firecracker mismatch")
    run("sha256sum", "-c", "SHA256SUMS", cwd=image)
    for suite in ["release-test", "probe"]:
        out = args.out / suite
        out.mkdir()
        with tempfile.TemporaryDirectory(prefix="guest-", dir=out) as tmp:
            work = Path(tmp)
            first, second = work / "closure-a.pzfs", work / "closure-b.pzfs"
            if suite == "release-test":
                run(pack, image, first)
                run(pack, image, second)
                run("cmp", first, second)
                closure = sha(first)
                (out / "determinism.log").write_text(
                    run("sha256sum", first.name, second.name, cwd=work) + "\n")
            else:
                closure = None
            root, pin, _ = P["pack_root"](image, args.out / "init", pack, out, work, closure,
                                          args.build / "arti-probe" if suite == "probe" else None)
            print(suite, "root", sha(root), "manifest", pin, flush=True)
            if suite == "release-test":
                P["test_disks"](image, kernel, pack, out, work, root, pin, closure)
            else:
                subprocess.run([sys.executable, "-B", HERE / "offline-boot.py",
                                image, kernel, root, out / "boots"], check=True)


if __name__ == "__main__":
    main()
