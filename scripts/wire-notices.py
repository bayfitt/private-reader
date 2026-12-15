"""Collect the Android runtime graph only, without any local path disclosure."""
from pathlib import Path
import subprocess
import sys
import json

wire, target, dest = sys.argv[1:]
sources = {}
receipts = {}
for path in [Path.cwd(), Path(wire)]:
    def cargo(*args):
        return subprocess.check_output(["cargo", *args, "--locked", "--offline"], cwd=path, text=True)
    metadata = json.loads(cargo("metadata","--format-version=1","--filter-platform",target))
    for pkg in metadata["packages"]:
        sources[(pkg["name"],pkg["version"])] = Path(pkg["manifest_path"]).parent
    for row in cargo("tree", "--target", target, "--edges", "normal,no-proc-macro",
                     "--prefix", "none", "--format", "{p}|{l}").splitlines():
        package, license_name = row.split("|",1)
        name, version = package.split()[:2]
        receipts[(name, version[1:])] = license_name.removesuffix(" (*)")

texts = {}
lines = ["Private Reader. Android native runtime dependencies and license notices.",
         "The Tor directory cache uses a modified tor-dirmgr with a redb backend."]
for (name, version), label in sorted(receipts.items()):
    if name.split("-")[0] in {"iroh","pkarr","mainline","noq","quinn","nostr","derp","tailscale"} or name in ("rusqlite","libsqlite3-sys"):
        raise SystemExit("retired native dependency: "+name)
    if "GPL" in label and " OR " not in label:
        raise SystemExit("review copyleft dependency "+name+" "+label)
    base = sources[(name, version)]
    refs = []
    for file in sorted(base.iterdir()):
        if not (file.is_file() and file.name.upper().startswith(("LICENSE","NOTICE","COPYING","COPYRIGHT"))):
            continue
        text = file.read_text(errors="replace").strip()
        if text:
            index = texts.setdefault(text,len(texts)+1)
            refs.append(f"{file.name} [{index}]")
    lines.append(f"{name} {version}  {label}  " + " ".join(refs))
for text, index in texts.items():
    lines.append(f"\n[{index}]\n{text}")
Path(dest).write_text("\n".join(lines)+"\n")
print(f"Packaged notices for {len(receipts)} runtime packages")
