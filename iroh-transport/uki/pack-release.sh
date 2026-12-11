#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 3 && $# != 4 ]] || [[ ${4:-} != "" && ${4:-} != --paused ]]; then
  echo 'usage: pack-release.sh APK BUILD_TOOLS_DIR OUTPUT_SQFS [--paused]' >&2
  exit 2
fi
apk=$(realpath -- "$1")
tools=$(realpath -- "$2")
output=$(realpath -m -- "$3")
staging=$(mktemp -d)
image=$(mktemp "${output}.XXXXXX")
trap 'rm -rf -- "$staging"; rm -f -- "$image"' EXIT
install -m 0444 "$apk" "$staging/reader.apk"
"$tools/apksigner" verify "$staging/reader.apk"
"$tools/aapt" dump badging "$staging/reader.apk" > "$staging/badging"
python3 - "$staging" "${4:-}" <<'PY'
import hashlib
import json
from pathlib import Path
import re
import sys

staging = Path(sys.argv[1])
badging = staging / "badging"
match = re.search(
    r"^package: name='com\.bayfitt\.reader\.gpu' versionCode='([1-9][0-9]*)' versionName='([0-9.]{1,32})'",
    badging.read_text(),
    re.MULTILINE,
)
if not match:
    raise SystemExit("Unexpected Reader package or version")
apk = staging / "reader.apk"
with apk.open("rb") as handle:
    digest = hashlib.file_digest(handle, "sha256").hexdigest()
size = apk.stat().st_size
version = int(match[1])
if not 0 < size <= 256 * 1024 * 1024 or not 0 < version < 2**31:
    raise SystemExit("Unsupported Reader APK size or version")
manifest = dict(version_code=version, version_name=match[2], size=size,
                sha256=digest, paused=sys.argv[2] == "--paused")
(staging / "release.json").write_text(json.dumps(manifest) + "\n")
badging.unlink()
PY
chmod 0755 "$staging"
chmod 0444 "$staging/release.json"
mksquashfs "$staging" "$image" -noappend -all-root -comp zstd -processors 2 -quiet
chmod 0444 "$image"
mv -T -- "$image" "$output"
