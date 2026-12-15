#!/usr/bin/env python3
"""Run a standalone init under Firecracker with no host network or persistent state."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path, help="Nix .#image or .#release")
    parser.add_argument("kernel", type=Path, help="PVH ELF or reference Linux vmlinux")
    parser.add_argument("probe", type=Path, help="statically linked test init")
    parser.add_argument("--marker", default="reader-probe: PASS")
    parser.add_argument("--memory", type=int, default=512)
    parser.add_argument("--timeout", type=int, default=35)
    parser.add_argument("--require-exit", action="store_true")
    args = parser.parse_args()
    basedir = Path(__file__).resolve().parents[2]
    with tempfile.TemporaryDirectory(prefix="reader-pvh-") as tmp:
        root = Path(tmp)
        init = root/"root"
        for sub in ["dev", "proc", "tmp", "sys", "state", "run", "etc"]:
            (init/sub).mkdir(parents=True)
        (init/"init").write_bytes(args.probe.read_bytes())
        (init/"init").chmod(0o755)
        subprocess.run([sys.executable, basedir/"deploy/mknewc.py", init, root/"initrd", "--epoch","1700000000"], check=True)
        spec = {
          "boot-source":{"kernel_image_path":str(args.kernel.resolve()),
                         "initrd_path":"initrd", "boot_args":"console=ttyS0 earlycon rdinit=/init panic=-1 i8042.exist"},
          "drives":[], "network-interfaces":[],
          "machine-config":{"vcpu_count":2,"mem_size_mib":args.memory},
        }
        (root/"guest.json").write_text(json.dumps(spec))
        log = root/"serial.log"
        with log.open("wb") as out:
            child = subprocess.Popen([args.image.resolve()/"bin/firecracker","--no-api","--config-file","guest.json"],
                                     cwd=root, stdin=subprocess.DEVNULL,stdout=out,stderr=subprocess.STDOUT)
            try:
                deadline = time.monotonic()+args.timeout
                while time.monotonic()<deadline and child.poll() is None:
                    data = log.read_bytes()
                    if (not args.require_exit and args.marker.encode() in data) or b"panicked at" in data or b"Kernel panic" in data:
                        break
                    time.sleep(.1)
            finally:
                child.terminate()
                try:
                    child.wait(3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
        data=log.read_bytes().decode(errors="replace")
        if args.marker not in data or (args.require_exit and child.returncode != 0) or "panicked at" in data or "Kernel panic" in data:
            sys.stderr.write(data[-4000:])
            return 1
        for line in data.splitlines():
            if "reader-probe:" in line or args.marker in line:
                print(line)
        if args.require_exit:
            print("Firecracker exited cleanly (status=0)")
        return 0

if __name__ == "__main__":
    sys.exit(main())
