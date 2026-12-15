#!/usr/bin/env bash
# Signed instrumentation only. Never include these classes in the Reader.
set -euo pipefail
umask 077
here="$(cd "$(dirname "$0")" && pwd)"
root="$(realpath "$here/../..")"
sdk="$(realpath "${GPU_READER_SDK:-$root/../.private-sdk}")"
bt="$sdk/build-tools/36.0.0"
os="$sdk/platforms/android-36/android.jar"
key="${GPU_READER_SIGNING_DIR:-$HOME/.local/share/sefaria-private-android/signing}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp"/{app,classes,dex,assets}
cp "$1" "$tmp/assets/golden.json"
mapfile -t app < <(find "$root/android" -type f -name '*.java'|sort)
javac --release 8 -Xlint:-options -classpath "$os:$GPU_READER_ZXING_JAR" -d "$tmp/app" "${app[@]}"
javac --release 8 -Xlint:-options -classpath "$os:$tmp/app" -d "$tmp/classes" "$here/ReaderLab.java"
mapfile -t tests < <(find "$tmp/classes" -name '*.class' -type f|sort)
"$bt/d8" --min-api 26 --lib "$os" --classpath "$tmp/app" --output "$tmp/dex" "${tests[@]}"
"$bt/aapt2" link -I "$os" --manifest "$here/AndroidManifest.xml" -A "$tmp/assets" -o "$tmp/unsigned.apk"
(cd "$tmp/dex" && zip -q "$tmp/unsigned.apk" classes*.dex)
"$bt/zipalign" -f 4 "$tmp/unsigned.apk" "$tmp/aligned.apk"
"$bt/apksigner" sign --ks "$key/release.p12" --ks-key-alias sefaria-private-release --ks-pass "file:$key/release.password" --out "$tmp/signed.apk" "$tmp/aligned.apk"
"$bt/apksigner" verify --print-certs "$tmp/signed.apk" | grep 'SHA-256'
install -m600 "$tmp/signed.apk" "$2"
