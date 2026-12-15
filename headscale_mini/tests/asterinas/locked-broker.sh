#!/usr/bin/env bash
# Build the compact, release broker and an instrumented provisioning/test CLI.
# No Tor or host network access. Always use a fresh private output directory.
set -euo pipefail
umask 077
cd "$(dirname "$(realpath "$0")")/../.."
out=$(realpath -m "${1:?fresh output directory}")
mkdir "$out"
export CARGO_TARGET_DIR=$(realpath -m "${CARGO_TARGET_DIR:-target}")
export CARGO_NET_OFFLINE=true CARGO_PROFILE_RELEASE_STRIP=none
export LC_ALL=C
target=x86_64-unknown-linux-musl
# Wait until after the trace and symbol checks before stripping.
cat > "$out/trace-link" <<'LINK'
#!/usr/bin/env bash
set -eu
if ! cc "$@" > "$TRACE_PATH" 2>&1; then
  tail -c 5000 "$TRACE_PATH" >&2
  exit 1
fi
LINK
chmod 700 "$out/trace-link"
rustc -vV > "$out/rustc.txt"
sha256sum Cargo.lock tools/puzzle-init/Cargo.lock > "$out/locks.sha256"
for name in init asterinas arti-probe; do
    flags=(--locked --target "$target")
    exe=headscale_mini
    if [[ $name == init ]]; then
        flags+=(--manifest-path tools/puzzle-init/Cargo.toml)
        exe=reader-puzzle-init
    else
        flags+=(-p headscale_mini --features "$name")
    fi
    cargo tree "${flags[@]}" -e normal,build --prefix none > "$out/$name.tree"
    if grep -E '^((iroh|nostr|pkarr|mainline|quinn|noq|tailscale|derp)(-[^ ]*)?|rusqlite|libsqlite3-sys|zstd(-sys)?|lzma-sys|liblzma(-sys)?|rustls-rustcrypto|eyra|aws-lc-(rs|sys)|openssl(-sys)?) ' "$out/$name.tree"; then
        echo "unexpected dependency in $name" >&2
        exit 1
    fi
    if [[ $name != init ]]; then
        for entry in 'ring v0.17.14' 'rustls v0.23.49' 'redb v2.6.3' 'miniz_oxide v0.9.1' \
            'flate2 v1.1.11' 'x-wing v0.1.1' 'ml-kem v0.3.8' "tor-dirmgr v0.49.0 ($PWD/vendor/tor-dirmgr)" 'arti-client v0.49.0'; do
            grep -Fxq "$entry" "$out/$name.tree" || { echo "missing $entry" >&2; exit 1; }
        done
        cargo tree "${flags[@]}" -e normal,build --depth 1 -i cc --prefix none > "$out/$name.cc"
        grep -Fxq 'ring v0.17.14' "$out/$name.cc"
        if grep -Ev '^(cc v[^ ]+|ring v0\.17\.14|\[build-dependencies\])$' "$out/$name.cc"; then
            echo "unexpected direct consumer of cc" >&2; exit 1
        fi
    fi
    export TRACE_PATH="$out/$name.trace"
    cargo rustc --release "${flags[@]}" --bin "$exe" -- -C "linker=$out/trace-link" \
        -C link-arg=-Wl,--trace -C "link-arg=-Wl,-Map=$out/$name.map"
    bin="$CARGO_TARGET_DIR/$target/release/$exe"
    test -s "$TRACE_PATH"
    python3 -B tests/asterinas/linked-inputs.py "$out" "$name" > "$out/$name.native.json"
    nm -C "$bin" > "$out/$name.nm"
    readelf -lWd "$bin" > "$out/$name.elf"
    readelf -sW "$bin" > "$out/$name.symbols"
    test -s "$out/$name.nm"
    if grep -Eq 'INTERP|NEEDED' "$out/$name.elf" ||
       grep -Eiq 'sqlite3_|(^|[[:blank:]_])ZSTD_|lzma_(code|stream|end)|lib(zstd|lzma|sqlite3|rustls_rustcrypto|aws_lc)|aws_lc_[0-9]' "$out/$name."{trace,nm,symbols}; then
        echo "unexpected linked input in $name" >&2; exit 1
    fi
    if [[ $name != init ]]; then
        grep -Fq 'libring-' "$TRACE_PATH"
        grep -Fq 'ring_core_0_17_14' "$out/$name.nm"
    fi
    strip -o "$out/$name" "$bin"
    chmod 500 "$out/$name"
    stat -c '%n %s' "$out/$name"
done
(cd "$out" && sha256sum init asterinas arti-probe > SHA256SUMS)
