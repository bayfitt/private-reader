#!/usr/bin/env bash
# Build the standalone read-only WireGuard hub from this workspace.
set -euo pipefail
if (( $# != 1 )); then
    echo 'usage: stage-reader-hub.sh NEW_OUTPUT_DIRECTORY' >&2
    exit 2
fi
exec "$(dirname "$(realpath "$0")")/../tests/asterinas/locked-hub.sh" "$1"
