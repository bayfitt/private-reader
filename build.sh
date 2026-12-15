#!/usr/bin/env bash
set -euo pipefail
umask 077
cd -- "$(dirname -- "$0")"
root="$PWD"
sdk="$(realpath "${GPU_READER_SDK:?Set GPU_READER_SDK to an Android SDK path}")"
bt="$sdk/build-tools/36.0.0"
ndk="$sdk/ndk/27.1.12297006/toolchains/llvm/prebuilt/linux-x86_64/bin"
key="$(realpath "${GPU_READER_SIGNING_DIR:?Set GPU_READER_SIGNING_DIR to an external signing directory}")"
abi="${GPU_READER_ABI:-arm64-v8a}"
version="$(sed -n 's/.*android:versionName="\([^"]*\)".*/\1/p' AndroidManifest.xml)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
wire="$(realpath "${GPU_READER_WIRE_DIR:-$root/headscale_mini/reader-android}")"
[[ -f "$wire/Cargo.toml" ]] || { echo "Set GPU_READER_WIRE_DIR to the reader-android crate" >&2; exit 2; }
if [[ $# != 1 || ${1:-} != --update ]]; then
  echo 'Usage: ./build.sh --update' >&2
  exit 2
fi
if [[ ! ${READER_AUTHORITY_PIN:-} =~ ^[[:xdigit:]]{64}$ || ! ${READER_HUB_PIN:-} =~ ^[[:xdigit:]]{64}$ ]]; then
  echo "Set READER_AUTHORITY_PIN and READER_HUB_PIN to the two trusted public keys in hex" >&2
  exit 2
fi
reader_features=()
case "$abi" in
  arm64-v8a) target=aarch64-linux-android; artifact_name="Private-Reader-$version.apk" ;;
  x86_64) target=x86_64-linux-android; artifact_name="Private-Reader-Emulator-$version.apk"; reader_features=(--features emulator-gles) ;;
  *) echo "Unsupported Reader ABI: $abi" >&2; exit 2 ;;
esac
[[ ! -e "${GPU_READER_OUT_DIR:-$root/out/wire-$version-$abi}/$artifact_name" ]] || {
  echo "A signed APK already exists at the requested output path" >&2; exit 2;
}
export CARGO_TARGET_DIR="${GPU_READER_TARGET_DIR:-$HOME/.cache/reader-wire}"
export CC_aarch64_linux_android="$ndk/aarch64-linux-android26-clang" CC_x86_64_linux_android="$ndk/x86_64-linux-android26-clang"
export AR_aarch64_linux_android="$ndk/llvm-ar" AR_x86_64_linux_android="$ndk/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$CC_x86_64_linux_android"
export ANDROID_NDK_HOME="$sdk/ndk/27.1.12297006"
# Keep the checkout, SDK and dependency paths out of panic locations.
flags=(
  -C link-arg=-Wl,-z,max-page-size=16384
  -C link-arg=-Wl,-z,common-page-size=16384
  "--remap-path-prefix=$HOME=/build/home"
  "--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
  "--remap-path-prefix=$root=/reader"
  "--remap-path-prefix=$wire=/reader/headscale_mini/reader-android"
  "--remap-path-prefix=$CARGO_TARGET_DIR=/build/target"
  "--remap-path-prefix=$sdk=/android-sdk"
)
printf -v CARGO_ENCODED_RUSTFLAGS '%s\x1f' "${flags[@]}"
export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS%$'\x1f'}"
artifact_out="${GPU_READER_OUT_DIR:-$root/out/wire-$version-$abi}"
mkdir -p "$artifact_out"
artifact_out="$(realpath "$artifact_out")"
timing="${GPU_READER_TIMING_FILE:-$artifact_out/build-timing.txt}"
monotonic(){ python3 -c 'import time; print(time.monotonic())'; }
record_stage(){ python3 - "$timing" "$1" "$2" <<'PYTIME'
import sys,time
with open(sys.argv[1],"a") as f:f.write(f"{sys.argv[2]}_seconds={time.monotonic()-float(sys.argv[3]):.6f}\n")
PYTIME
}
build_started="$(monotonic)"
printf 'clock=Python time.monotonic\n' > "$timing"
rust_started="$(monotonic)"
opts=(--target "$target" --locked --release --lib --jobs "${GPU_READER_BUILD_JOBS:-3}")
cargo build "${opts[@]}" "${reader_features[@]}"
record_stage rust_reader_release "$rust_started"
transport_started="$(monotonic)"
cargo build --manifest-path "$wire/Cargo.toml" "${opts[@]}"
record_stage rust_wire_release "$transport_started"
package_started="$(monotonic)"
build_tmp="$(mktemp -d "${GPU_READER_PACKAGE_DIR:-/tmp}/native-rust-gpu-package.XXXXXX")"
trap 'rm -rf "$build_tmp"' EXIT
mkdir -p "$build_tmp/classes" "$build_tmp/dex" "$build_tmp/lib/$abi" "$build_tmp/assets"
mapfile -t java_sources < <(find android -name '*.java' -type f | sort)
javac --release 8 -Xlint:-options -classpath "$sdk/platforms/android-36/android.jar" -d "$build_tmp/classes" "${java_sources[@]}"
mapfile -t classes < <(find "$build_tmp/classes" -name '*.class' -type f | sort)
"$bt/d8" --min-api 26 --lib "$sdk/platforms/android-36/android.jar" --output "$build_tmp/dex" "${classes[@]}"
cp LICENSE "$build_tmp/assets/LICENSE.txt"
cp NOTICES.txt "$build_tmp/assets/NOTICES.txt"
cp FONT-LICENSES.txt "$build_tmp/assets/FONT-LICENSES.txt"
python3 scripts/wire-notices.py "$wire" "$target" "$build_tmp/assets/THIRD-PARTY-LICENSES.txt"
cp assets/fonts.json "$build_tmp/assets/font-digests.json"
if [[ -f assets/text-sizes.bin ]]; then
  cp assets/text-sizes.bin "$build_tmp/assets/text-sizes.bin"
fi
mkdir -p "$build_tmp/assets/preview-fonts"
for preview_font in hebrew hebrew-serif ezra-sil-sr trope-sans trope-serif regular latin-serif; do
  cp "assets/fonts/$preview_font.ttf" "$build_tmp/assets/preview-fonts/"
done
"$bt/aapt2" compile --dir res -o "$build_tmp/resources.zip"
"$bt/aapt2" link "$build_tmp/resources.zip" -I "$sdk/platforms/android-36/android.jar" --manifest AndroidManifest.xml -A "$build_tmp/assets" -o "$build_tmp/unsigned.apk"
cp "$CARGO_TARGET_DIR/$target/release/"{libreader_gpu,libreader_wire}.so "$build_tmp/lib/$abi/"
(cd "$build_tmp/dex" && zip -q "$build_tmp/unsigned.apk" classes*.dex)
(cd "$build_tmp" && zip -q -0 unsigned.apk "lib/$abi/"*.so)
"$bt/zipalign" -P 16 -f 4 "$build_tmp/unsigned.apk" "$build_tmp/aligned.apk"
"$bt/apksigner" sign --ks "$key/release.p12" --ks-key-alias sefaria-private-release --ks-pass "file:$key/release.password" --out "$build_tmp/signed.apk" "$build_tmp/aligned.apk"
"$bt/apksigner" verify --verbose --print-certs "$build_tmp/signed.apk" > "$artifact_out"/apk-signature.txt
"$bt/zipalign" -c -P 16 -v 4 "$build_tmp/signed.apk" > "$artifact_out"/apk-alignment.txt
"$bt/aapt" dump badging "$build_tmp/signed.apk" > "$artifact_out"/apk-badging.txt
if [[ -f assets/text-sizes.bin ]]; then
  cmp assets/text-sizes.bin <(unzip -p "$build_tmp/signed.apk" assets/text-sizes.bin)
fi
python3 - "$build_tmp/signed.apk" "$abi" <<'PYCHECK'
import sys,zipfile
with zipfile.ZipFile(sys.argv[1]) as apk:
    names = apk.namelist()
    if len(names) != len(set(names)) or len([n for n in names if n.endswith(".dex")]) != 1:
        raise SystemExit("Unexpected APK entries")
    if any("bootstrap" in name.lower() for name in names):
        raise SystemExit("A public update must not contain a bootstrap")
    for name in names:
        if name.endswith((".dex", ".so", ".xml", ".txt")):
            data = apk.read(name).lower()
            for marker in (b"libiroh", b"iroh::", b"iroh_", b"iroh-", b"iroh.", b"iroh/", b"pkarr",
                           b"mainline dht", b"mainline::", b"tailscaled", b"android/net/vpnservice",
                           b"wss://", b"com/tailscale", b"nostr_sdk", b"derpmap"):
                if marker in data:
                    raise SystemExit(f"Forbidden legacy transport in {name}")
    assert sorted(s for s in apk.namelist() if s.endswith('.so'))==[f"lib/{sys.argv[2]}/libreader_{n}.so" for n in ('gpu','wire')]
    assert not any('iroh' in s.lower() or 'pairing.txt' in s or s.endswith(('.key','.p12','.uri','.password')) for s in apk.namelist())
PYCHECK
install -m 600 "$build_tmp/signed.apk" "$artifact_out/$artifact_name"
"$ndk/llvm-readelf" -h -l -d "$build_tmp/lib/$abi/libreader_gpu.so" > "$artifact_out"/reader-elf.txt
"$ndk/llvm-readelf" --dyn-syms "$build_tmp/lib/$abi/libreader_gpu.so" > "$artifact_out"/native-symbols.txt
if [[ "$abi" == arm64-v8a ]]; then
  "$ndk/llvm-objdump" -d "$build_tmp/lib/$abi/libreader_gpu.so" | grep -E 'bl.*(glDrawArrays|glBufferData|glTexSubImage2D|eglSwapBuffers|eglCreateWindowSurface)' > "$artifact_out"/gpu-call-sites.txt
fi
"$ndk/llvm-readelf" -h -l -d "$build_tmp/lib/$abi/libreader_wire.so" > "$artifact_out"/wire-elf.txt
sha256sum "$artifact_out/$artifact_name" > "$artifact_out"/APK.sha256
record_stage java_resources_packaging_sign_verify "$package_started"
record_stage total_build "$build_started"
cat "$artifact_out"/APK.sha256
