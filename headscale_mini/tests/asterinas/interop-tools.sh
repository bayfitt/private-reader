#!/usr/bin/env bash
# An independent, stock test peer. Neither this peer nor the fixture seeder
# belongs in the broker image, the hub or any installation bundle.
set -euo pipefail
umask 077
[[ $# == 2 ]] || { echo 'usage: interop-tools.sh FRESH_DIRECTORY wireguard-go_0.0.20231211-1+b9_amd64.deb' >&2; exit 2; }
out=$(realpath -m "$1")
pkg=$(realpath "$2")
test "$(sha256sum <"$pkg" | cut -d' ' -f1)" = cce54ea802611a45d07d1053ff285ea9f1a8f15499f3b86ccd8edd2b81ed7f7e
mkdir "$out"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
dpkg-deb --extract "$pkg" "$scratch"
install -m500 "$scratch/usr/bin/wireguard-go" "$out/wireguard-go"
cd "$(dirname "$(realpath "$0")")/../.."
cargo test --offline --locked -p headscale_mini --features asterinas --no-run --message-format=json >"$scratch/build.jsonl"
seed=$(python3 -B - "$scratch/build.jsonl" <<'PY'
import json, sys
bins = [r['executable'] for line in open(sys.argv[1]) if (r:=json.loads(line)).get("executable")
        and r["target"]["name"]=="headscale_mini" and r["profile"]["test"]]
assert len(bins) == 1
print(bins[0])
PY
)
install -m500 "$seed" "$out/seed"
"$out/seed" --list | grep -q '^lab::seed_empty_lab: test'
(cd "$out" && sha256sum wireguard-go seed > SHA256SUMS)
