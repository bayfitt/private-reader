#!/usr/bin/env bash
# The data server runs separately from the control guest.
set -euo pipefail
umask 077
out=$(realpath -m "${1:?fresh output directory}")
mkdir "$out"
cd "$(dirname "$(realpath "$0")")/../../reader-hub"
export CARGO_TARGET_DIR=$(realpath -m "${CARGO_TARGET_DIR:-target}")
export CARGO_NET_OFFLINE=true CARGO_PROFILE_RELEASE_STRIP=none LC_ALL=C
target=x86_64-unknown-linux-musl
rustc -vV > "$out/rustc.txt"
# BoringTun 0.7 uses x25519-dalek 2. Only allow a stable toolchain with
# stock release flags. RUSTSEC-2026-0620 covers a nightly-only 4.1.3 backend.
if ! grep -Eq '^release: [0-9]+\.[0-9]+\.[0-9]+$' "$out/rustc.txt" ||
    [[ -n ${RUSTFLAGS:-} || -n ${CARGO_ENCODED_RUSTFLAGS:-} ]]; then
    echo "Use stable Rust without custom target flags for this build" >&2
    exit 1
fi
cargo tree --locked --offline --target "$target" -e normal,build --prefix none > "$out/reader-hub.tree"
if grep -Eq '^((iroh|nostr|pkarr|mainline|quinn|noq|tailscale|derp)(-[^ ]*)?|arti-client|tailscale|rusqlite|libsqlite3-sys|zstd(-sys)?|liblzma(-sys)?|openssl(-sys)?|rustls-rustcrypto) ' "$out/reader-hub.tree"; then
    echo "unexpected hub dependency" >&2
    exit 1
fi
for entry in 'boringtun v0.7.1' 'ring v0.17.14' 'smoltcp v0.14.0' 'heapless v0.9.4'; do
    grep -Fxq "$entry" "$out/reader-hub.tree" || { echo "missing $entry" >&2; exit 1; }
done
cat >"$out/trace-link" <<'LINK'
#!/usr/bin/env bash
set -eu
if ! cc "$@" > "$TRACE_PATH" 2>&1; then
    tail -c 4000 "$TRACE_PATH" >&2; exit 1
fi
LINK
chmod 700 "$out/trace-link"
export TRACE_PATH="$out/reader-hub.trace"
cargo rustc --locked --target "$target" --release --bin reader-hub -- \
    -C "linker=$out/trace-link" -C link-arg=-Wl,--trace -C "link-arg=-Wl,-Map=$out/reader-hub.map"
bin="$CARGO_TARGET_DIR/$target/release/reader-hub"
nm -C "$bin" > "$out/reader-hub.nm"
readelf -lWd "$bin" > "$out/reader-hub.elf"
readelf -sW "$bin" > "$out/reader-hub.symbols"
if grep -Eq 'INTERP|NEEDED' "$out/reader-hub.elf" ||
    grep -Eiq 'sqlite3_|(^|[[:blank:]_])ZSTD_|lzma_(code|stream|end)|iroh::|avx512ifma' "$out/reader-hub.nm"; then
    echo "unexpected hub linkage" >&2
    exit 1
fi
python3 -B ../tests/asterinas/linked-inputs.py "$out" reader-hub > "$out/reader-hub.native.json"
strip -o "$out/reader-hub" "$bin"
chmod 500 "$out/reader-hub"
(cd "$out" && sha256sum reader-hub >SHA256SUMS && stat -c '%n %s' reader-hub)
