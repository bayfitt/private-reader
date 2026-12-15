#!/usr/bin/env python3
"""Prepare fixed test bodies. No service keys or production invitations here."""
import json
import os
from pathlib import Path
import runpy
import sys

bench = runpy.run_path(str(Path(__file__).resolve().parents[2] / "integration/tor-text-bench/bench.py"))
digest = bench["sha256"]
extract = bench["extract_payloads"]


def prepare(out, pin):
    snapshot, extractor = bench["SNAPSHOT"], bench["EXTRACTOR"]
    if pin != digest((snapshot / "manifest.bin").read_bytes()):
        raise ValueError("manifest pin mismatch")
    golden, reference, _ = bench["load_golden"](bench["GOLDEN"])
    ids = [*bench["WARM_IDS"][:4], bench["CATALOG_ROOT_ID"]]
    targets = [golden[item]["target"] for item in ids]
    bodies = extract(extractor, snapshot, targets)
    for key, target, body in zip(ids, targets, bodies, strict=True):
        bench["check_golden_body"](key, target, body, golden[key])
    pages = bench["parse_catalog_targets"](bodies[-1])
    children = extract(extractor, snapshot, pages)
    for target, page in zip(pages, children, strict=True):
        if not target.endswith("/" + digest(page)[:32] + ".json"):
            raise ValueError("catalog page digest mismatch")
    child = bench["CATALOG_CHILD_ID"]
    index = pages.index(golden[child]["target"])
    bench["check_golden_body"](child, pages[index], children[index], golden[child])
    if sum(map(len, bodies[4:] + children)) > 4_100_000:
        raise ValueError("catalog too large for this benchmark")
    out.mkdir(mode=0o700)
    payloads = []
    for i, data in enumerate(bodies + children):
        (out / f"{i}.bin").write_bytes(data)
        payloads.append(dict(index=i, label=ids[i] if i < len(ids) else f"page-{i-4}",
                             size=len(data), sha256=digest(data)))
    (out / "reference.json").write_text(json.dumps(dict(
        manifest_sha256=pin, golden_sha256=reference, payloads=payloads), indent=2) + "\n")
    print("Verified fixture sizes", [r["size"] for r in payloads])


if __name__ == "__main__":
    os.umask(0o077)
    prepare(Path(sys.argv[1]), sys.argv[2])
