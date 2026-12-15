#!/usr/bin/env python3
"""Compare the release hub's actual response metadata and body digests offline."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys

binary, snapshot, pin, reference = sys.argv[1:]
expected = json.loads(Path(reference).read_text())
rows = expected["results"]
if len(rows) != 13 or expected["platform"] != "released-linux-server":
    raise SystemExit("expected the 13-route released Linux golden set")
cmd = [binary, "verify", snapshot, pin, *(r["target"] for r in rows)]
got = subprocess.check_output(cmd, text=True).splitlines()
if len(got) != len(rows):
    raise SystemExit("missing responses")
results = []
for row, raw in zip(rows, got):
    status, mime, size, digest = raw.split("\t")
    result = {"id": row["id"], "code": int(status), "content_type": mime, "bytes": int(size),
              "sha256": digest}
    result["pass"] = (result["code"], mime, result["bytes"], digest) == (
        row["status"], row["content_type"], row["body_bytes"], row["body_sha256"])
    results.append(result)
print(json.dumps({"binary_sha256": hashlib.file_digest(open(binary, "rb"), "sha256").hexdigest(),
                  "manifest_sha256": pin,
                  "reference_sha256": hashlib.sha256(Path(reference).read_bytes()).hexdigest(),
                  "routes": results, "matches": sum(row["pass"] for row in results)}, indent=2))
sys.exit(0 if all(row["pass"] for row in results) else 1)
