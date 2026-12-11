#!/usr/bin/env python3
"""Write an ordered minimal kernel module set for the appliance's Rust PID 1."""

import gzip
import lzma
import shutil
import subprocess
import sys
from pathlib import Path


REQUIRED = (
    "virtio_pci", "virtio_blk", "virtio_net", "af_packet", "9pnet_virtio", "9p", "squashfs",
    "nf_tables", "nft_ct",
)


def module_name(path):
    return Path(path).name.split(".ko", 1)[0].replace("-", "_")


def main():
    module_dir, root = map(Path, sys.argv[1:])
    depends = {}
    for line in (module_dir / "modules.dep").read_text().splitlines():
        module, deps = line.split(":", 1)
        depends[module] = deps.split()
    entries = {module_name(path): path for path in depends}
    builtin = {
        module_name(line) for line in (module_dir / "modules.builtin").read_text().splitlines()
    }
    to_load = []
    visited = set()

    def visit(path):
        if path in visited:
            return
        visited.add(path)
        for dep in depends[path]:
            visit(dep)
        to_load.append(path)

    for name in REQUIRED:
        if name not in builtin:
            if name not in entries:
                raise SystemExit(f"Required module {name} is missing from {module_dir}")
            visit(entries[name])

    files = []
    for path in to_load:
        source = module_dir / path
        name = module_name(source)
        relative = Path("lib/modules") / f"{name}.ko"
        target = root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("wb") as output:
            if source.suffix == ".zst":
                subprocess.run(["zstd", "-qdc", "--", str(source)], stdout=output, check=True)
            else:
                opener = {".gz": gzip.open, ".xz": lzma.open}.get(source.suffix, open)
                with opener(source, "rb") as stream:
                    shutil.copyfileobj(stream, output)
        target.chmod(0o644)
        files.append(f"/{relative}")
    (root / "etc/reader-modules").write_text("".join(f"{path}\n" for path in files))


if __name__ == "__main__":
    main()
