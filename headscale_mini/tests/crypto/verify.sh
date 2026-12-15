#!/usr/bin/env bash
# The two upstream JSON sets are pinned independently of the program. All
# tests run offline. Pass --fetch once to fill a new local vector cache.
set -euo pipefail
umask 077
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
export READER_KATS=$(realpath -m "${1:?vector cache directory}")
manifest="$root/tests/crypto/vectors.sha256"
wy=cb2308fa39a7451e03405ef4796d62dc9924d82d
acvp=65370b861b96efd30dfe0daae607bde26a78a5c8
if [[ ${2:-} == --fetch ]]; then
    mkdir -p "$READER_KATS"
    while read -r digest name; do
        dest="$READER_KATS/$name"
        if [[ -e $dest ]]; then continue; fi
        tmp=$(mktemp "$READER_KATS/.input.XXXXXXXX")
        case "$name" in
        xwing.json)
            source=("${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/x-wing-0.1.1/tests/test-vectors.json)
            cp "${source[0]}" "$tmp";;
        keyGen.json|encapDecap.json)
            curl --proto '=https' --retry 2 --max-time 45 -fsSL \
              "https://raw.githubusercontent.com/usnistgov/ACVP-Server/$acvp/gen-val/json-files/ML-KEM-${name%.json}-FIPS203/internalProjection.json" -o "$tmp";;
        *test.json)
            curl --proto '=https' --retry 2 --max-time 45 -fsSL \
              "https://raw.githubusercontent.com/C2SP/wycheproof/$wy/testvectors_v1/$name" -o "$tmp";;
        *) exit 2;;
        esac
        [[ "$(sha256sum < "$tmp" | cut -d' ' -f1)" == "$digest" ]]
        mv -n "$tmp" "$dest"
    done < "$manifest"
fi
(cd "$READER_KATS" && sha256sum -c "$manifest")
exec cargo test --offline --locked --release --target x86_64-unknown-linux-musl \
    -p reader-kem --test vectors -- --ignored --nocapture --test-threads=1
