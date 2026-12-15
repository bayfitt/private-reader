#!/bin/bash
# Build a new 64 MiB disk. Never open an existing state disk for formatting.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 077
[[ $# == 3 && $EUID == 0 && $1 =~ ^[1-9][0-9]{0,2}$ ]] && (( $1 <= 254 )) || {
    echo 'usage as root: make-state.sh ID PRIVATE_READER_DIRECTORY NEW_STATE_DIRECTORY' >&2
    exit 2
}
uid=$((60000+$1))
if getent passwd "$uid" >/dev/null || getent group "$uid" >/dev/null; then
    echo 'the requested jail identity is already assigned' >&2
    exit 1
fi
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
src=$(realpath -e -- "$2")
dest=$3
[[ $(stat -c '%u:%a' "$src") == 0:700 && -z $(find "$src" ! -type f ! -type d -print -quit) ]] || {
    echo 'provide a private root-owned directory containing only files and directories' >&2
    exit 1
}
"$here/../bin/headscale_mini" check "$src"
mkdir -m0700 -- "$dest"
staging=$(mktemp -d "$dest/staging.XXXXXXXX")
trap 'rm -rf --one-file-system -- "$staging"' EXIT
mkdir "$staging/root"
cp -a -- "$src" "$staging/root/reader"
truncate -s 64M "$staging/disk"
mkfs.ext4 -q -d "$staging/root" "$staging/disk"
chmod 0600 "$staging/disk"
chown "$uid:$uid" "$staging/disk"
ln -- "$staging/disk" "$dest/state.ext4"
