#!/bin/bash
set -euo pipefail
here=$(dirname "$(realpath "$0")")
fork=${1:-"$here/../../../asterinas-reader"}
src="$fork/kernel/core/src/syscall/seccomp/filter.rs"
if [[ $# -gt 0 ]]; then shift; fi
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
kani --version
chain="$(dirname "$src")/mod.rs"
sha256sum "$src" "$chain"
# Include the unmodified production chain as well as its filter engine.
# Missing anchors fail closed if upstream reorganizes this module.
sed -n '/^const KILL_PROCESS:/,/^pub(crate) fn inherit(/{ /^pub(crate) fn inherit(/!p; }' "$chain" >"$tmp/chain.rs"
grep -q '^impl Chain {' "$tmp/chain.rs"
grep -q '^    fn evaluate(' "$tmp/chain.rs"
# Differential test the bounded ancestry predicate against the exact Arc-based
# implementation before doing the symbolic install and verdict proofs.
{
    cat "$src"
    echo 'extern crate alloc;'
    cat "$tmp/chain.rs" "$here/tsync-proofs.rs"
} >"$tmp/chain_check.rs"
# This native comparison only calls the ancestry predicate. The verifier
# checks the other filter entry points separately below.
rustc --edition=2024 --test -A dead_code "$tmp/chain_check.rs" -o "$tmp/chain_check"
"$tmp/chain_check"
cat "$src" "$here/filter-proofs.rs" "$tmp/chain.rs" "$here/tsync-proofs.rs" >"$tmp/filter.rs"
cd "$tmp"
printf '[package]\nname="aster-filter-proofs"\nversion="0.0.0"\nedition="2024"\n[lib]\npath="filter.rs"\n[workspace]\n' > Cargo.toml
cargo kani --output-format terse -j "${KANI_JOBS:-4}" "$@"
