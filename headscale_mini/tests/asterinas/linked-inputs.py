#!/usr/bin/env python3
"""Inventory selected native archive members before symbol stripping (GNU ld)."""
import json
from pathlib import Path
import re
import sys


def inventory(folder, name):
    tree = (folder / f"{name}.tree").read_text()
    packages = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    system = sorted(pkg for pkg in packages if pkg[0].endswith("-sys"))
    allowed = {"libc.a", "libunwind.a"}
    if name == "reader-hub":
        if system != [("linux-raw-sys", "v0.12.1")]:
            raise SystemExit(f"reader-hub: review new -sys packages: {system}")
        allowed.add("ring")
    elif name != "init":
        if system != [("dirs-sys", "v0.5.0"), ("inotify-sys", "v0.1.8")]:
            raise SystemExit(f"{name}: review changed -sys packages: {system}")
        allowed.add("ring")
    elif system:
        raise SystemExit(f"{name}: review new -sys packages: {system}")

    # The GNU map starts with members extracted to satisfy references, then
    # discarded sections. Never interpret a stripped symbol table as a proof.
    text = (folder / f"{name}.map").read_text()
    selected, separator, _ = text.partition("Discarded input sections")
    if not separator or "Archive member included" not in selected:
        raise SystemExit("expected a GNU linker map with archive selection details")
    native = {}
    for archive, member in re.findall(r"/([\w.-]+\.(?:rlib|a))\(([^()\n]+\.l?o)\)", selected):
        if ".rcgu." in member:
            continue
        if re.fullmatch(r"libring-[0-9a-f]+\.rlib", archive):
            archive = "ring"
        native.setdefault(archive, set()).add(member)
    if set(native) != allowed:
        raise SystemExit(f"{name}: review native archive set {sorted(native)}")
    inputs = {k: sorted(v) for k, v in sorted(native.items())}
    trace = (folder / f"{name}.trace").read_text()
    startup = sorted({Path(x).name for x in trace.splitlines()
                      if x.endswith(".o") and ".rcgu." not in x})
    if set(startup) - {"symbols.o", "rcrt1.o", "crti.o", "crtn.o", "crtbeginS.o", "crtendS.o"}:
        raise SystemExit(f"{name}: review standalone objects {startup}")
    return {"sys_packages": system, "startup": startup, "archive_members": inputs}


if __name__ == "__main__":
    print(json.dumps(inventory(Path(sys.argv[1]), sys.argv[2]), indent=2))
