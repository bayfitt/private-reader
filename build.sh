#!/usr/bin/env bash
set -euo pipefail
umask 077
cd -- "$(dirname -- "$0")"
root="$PWD"
if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo 'Usage: ./build.sh --update | --lab-unsigned | --lab-debug | --lab-sign <unsigned.apk>' >&2
  exit 2
fi
build_mode="$1"
lab_debug=0
lab_unsigned=0
lab_sign=0
lab_unsigned_apk_input=""
case "$build_mode" in
  --update|--lab-debug|--lab-unsigned)
    [[ $# == 1 ]] || { echo "This build mode does not accept extra arguments" >&2; exit 2; }
    ;;
  --lab-sign)
    [[ $# == 2 && -n "$2" ]] || { echo "Usage: ./build.sh --lab-sign <unsigned.apk>" >&2; exit 2; }
    lab_sign=1
    lab_unsigned_apk_input="$2"
    ;;
  *) echo 'Usage: ./build.sh --update | --lab-unsigned | --lab-debug | --lab-sign <unsigned.apk>' >&2; exit 2 ;;
esac
if [[ "$build_mode" == --lab-debug || "$build_mode" == --lab-unsigned || "$build_mode" == --lab-sign ]]; then
  lab_debug=1
fi
if [[ "$build_mode" == --lab-unsigned ]]; then lab_unsigned=1; fi
sdk="$(realpath "${GPU_READER_SDK:?Set GPU_READER_SDK to an Android SDK path}")"
bt="$sdk/build-tools/36.0.0"
ndk="$sdk/ndk/27.1.12297006/toolchains/llvm/prebuilt/linux-x86_64/bin"
if (( lab_debug && ! lab_unsigned )); then
  lab_signing_dir_input="${GPU_READER_LAB_SIGNING_DIR:-}"
  [[ -n "$lab_signing_dir_input" && -d "$lab_signing_dir_input" ]] || {
    echo "Set GPU_READER_LAB_SIGNING_DIR to the dedicated lab signing directory" >&2; exit 2;
  }
  lab_signing_dir="$(realpath -- "$lab_signing_dir_input")"
  if [[ -n "${GPU_READER_SIGNING_DIR:-}" ]]; then
    release_signing_dir="$(realpath -m -- "$GPU_READER_SIGNING_DIR")"
    [[ "$lab_signing_dir" != "$release_signing_dir" ]] || {
      echo "GPU_READER_LAB_SIGNING_DIR must be separate from GPU_READER_SIGNING_DIR" >&2; exit 2;
    }
  fi
  lab_keystore="$lab_signing_dir/lab-debug.p12"
  lab_password_file="$lab_signing_dir/lab-debug.password"
  lab_key_alias="${GPU_READER_LAB_SIGNING_ALIAS:-reader-lab-debug}"
  [[ -n "$lab_key_alias" ]] || { echo "GPU_READER_LAB_SIGNING_ALIAS must not be empty" >&2; exit 2; }
  [[ -f "$lab_keystore" && -r "$lab_keystore" && -f "$lab_password_file" && -r "$lab_password_file" ]] || {
    echo "Lab signing directory must contain readable lab-debug.p12 and lab-debug.password files" >&2; exit 2;
  }
elif (( ! lab_unsigned )); then
  key="$(realpath "${GPU_READER_SIGNING_DIR:?Set GPU_READER_SIGNING_DIR to an external signing directory}")"
fi
abi="${GPU_READER_ABI:-arm64-v8a}"
version="$(sed -n 's/.*android:versionName="\([^"]*\)".*/\1/p' AndroidManifest.xml)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
version_code="$(sed -n 's/.*android:versionCode="\([0-9]*\)".*/\1/p' AndroidManifest.xml)"
[[ "$version_code" =~ ^[0-9]+$ ]]
package_name="$(sed -n 's/.*package="\([^"]*\)".*/\1/p' AndroidManifest.xml)"
[[ -n "$package_name" ]]
if (( ! lab_sign )); then
  wire="$(realpath "${GPU_READER_WIRE_DIR:-$root/headscale_mini/reader-android}")"
  [[ -f "$wire/Cargo.toml" ]] || { echo "Set GPU_READER_WIRE_DIR to the reader-android crate" >&2; exit 2; }
  if [[ ! ${READER_AUTHORITY_PIN:-} =~ ^[[:xdigit:]]{64}$ || ! ${READER_HUB_PIN:-} =~ ^[[:xdigit:]]{64}$ ]]; then
    echo "Set READER_AUTHORITY_PIN and READER_HUB_PIN to the two trusted public keys in hex" >&2
    exit 2
  fi
fi
reader_features=()
wire_features=(--features nostr,derp)
case "$abi" in
  arm64-v8a)
    target=aarch64-linux-android
    if (( lab_unsigned )); then artifact_name="Private-Reader-LAB-$version-unsigned.apk"
    elif (( lab_debug )); then artifact_name="Private-Reader-LAB-$version-signed-debug.apk"
    else artifact_name="Private-Reader-$version.apk"
    fi
    ;;
  x86_64)
    target=x86_64-linux-android
    if (( lab_unsigned )); then artifact_name="Private-Reader-LAB-$version-Emulator-unsigned.apk"
    elif (( lab_debug )); then artifact_name="Private-Reader-LAB-$version-Emulator-signed-debug.apk"
    else artifact_name="Private-Reader-Emulator-$version.apk"
    fi
    reader_features=(--features emulator-gles)
    ;;
  *) echo "Unsupported Reader ABI: $abi" >&2; exit 2 ;;
esac
if (( lab_debug )); then
  artifact_out="$(realpath -m -- "${GPU_READER_OUT_DIR:-$root/out/lab}")"
  lab_repo_dir="$(realpath -m -- "$root/out/lab")"
  case "$artifact_out" in
    "$lab_repo_dir"|"$lab_repo_dir"/*|/vol/artifacts/reader-lab|/vol/artifacts/reader-lab/*) ;;
    *) echo "Lab APK output must be under out/lab/ or /vol/artifacts/reader-lab/" >&2; exit 2 ;;
  esac
else
  artifact_out="${GPU_READER_OUT_DIR:-$root/out/wire-$version-$abi}"
fi
[[ ! -e "$artifact_out/$artifact_name" ]] || {
  echo "An APK already exists at the requested output path" >&2; exit 2;
}
mkdir -p "$artifact_out"
artifact_out="$(realpath "$artifact_out")"
if (( lab_sign )); then
  unsigned_artifact_name="${artifact_name%-signed-debug.apk}-unsigned.apk"
  unsigned_apk="$(realpath -- "$lab_unsigned_apk_input")"
  [[ -f "$unsigned_apk" && -r "$unsigned_apk" ]] || {
    echo "The Modal lab APK must be a readable file" >&2; exit 2;
  }
  [[ "$(basename -- "$unsigned_apk")" == "$unsigned_artifact_name" ]] || {
    echo "Expected unsigned lab artifact named $unsigned_artifact_name" >&2; exit 2;
  }
  sign_tmp="$(mktemp -d "$artifact_out/.reader-lab-sign.XXXXXX")"
  trap 'rm -rf "$sign_tmp"' EXIT
  if "$bt/apksigner" verify "$unsigned_apk" >/dev/null 2>&1; then
    echo "The input must be the unsigned Modal lab APK" >&2; exit 1;
  fi
  "$bt/zipalign" -c -P 16 -v 4 "$unsigned_apk" > "$sign_tmp/alignment.txt"
  "$bt/aapt" dump badging "$unsigned_apk" > "$sign_tmp/badging.txt"
  grep -Eq "^package: name='$package_name' versionCode='$version_code' versionName='$version'([[:space:]]|$)" "$sign_tmp/badging.txt" || {
    echo "Unsigned APK manifest package/version does not match AndroidManifest.xml" >&2; exit 1;
  }
  "$bt/apksigner" sign --ks "$lab_keystore" --ks-key-alias "$lab_key_alias" \
    --ks-pass "file:$lab_password_file" --out "$sign_tmp/signed.apk" "$unsigned_apk"
  "$bt/apksigner" verify --verbose --print-certs "$sign_tmp/signed.apk" > "$sign_tmp/signature.txt"
  "$bt/zipalign" -c -P 16 -v 4 "$sign_tmp/signed.apk" > "$sign_tmp/signed-alignment.txt"
  "$bt/aapt" dump badging "$sign_tmp/signed.apk" > "$sign_tmp/signed-badging.txt"
  grep -Eq "^package: name='$package_name' versionCode='$version_code' versionName='$version'([[:space:]]|$)" "$sign_tmp/signed-badging.txt" || {
    echo "Signed APK manifest package/version changed" >&2; exit 1;
  }
  chmod 600 "$sign_tmp/signed.apk"
  ln -- "$sign_tmp/signed.apk" "$artifact_out/$artifact_name" || {
    echo "An APK already exists at the requested output path" >&2; exit 2;
  }
  signed_apk_sha256="$(sha256sum "$sign_tmp/signed.apk" | cut -d ' ' -f1)"
  published_apk_sha256="$(sha256sum "$artifact_out/$artifact_name" | cut -d ' ' -f1)"
  [[ "$signed_apk_sha256" == "$published_apk_sha256" ]] || {
    echo "Published APK hash differs from the signed build output" >&2; exit 1;
  }
  install -m 600 "$sign_tmp/signature.txt" "$artifact_out/${artifact_name%.apk}.signature.txt"
  install -m 600 "$sign_tmp/signed-alignment.txt" "$artifact_out/${artifact_name%.apk}.alignment.txt"
  install -m 600 "$sign_tmp/signed-badging.txt" "$artifact_out/${artifact_name%.apk}.badging.txt"
  sha256sum "$artifact_out/$artifact_name" > "$artifact_out/${artifact_name}.sha256"
  cat "$artifact_out/${artifact_name}.sha256"
  exit 0
fi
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
cargo build --manifest-path "$wire/Cargo.toml" "${opts[@]}" "${wire_features[@]}"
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
route_config_expected=0
if [[ -n "${READER_ROUTES_BIN:-}" ]]; then
  route_config="$(realpath -- "$READER_ROUTES_BIN")"
  [[ -f "$route_config" ]] || { echo "READER_ROUTES_BIN must be a signed route config file" >&2; exit 2; }
  route_config_bytes="$(stat -c '%s' -- "$route_config")"
  ((route_config_bytes >= 69 && route_config_bytes <= 2048)) || {
    echo "Signed route config must be between 69 and 2048 bytes" >&2
    exit 2
  }
  cp -- "$route_config" "$build_tmp/assets/reader-routes.bin"
  route_config_expected=1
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
if (( lab_unsigned )); then
  artifact_source="$build_tmp/aligned.apk"
  artifact_stage="java_resources_packaging_align"
else
  if (( lab_debug )); then
    "$bt/apksigner" sign --ks "$lab_keystore" --ks-key-alias "$lab_key_alias" --ks-pass "file:$lab_password_file" --out "$build_tmp/signed.apk" "$build_tmp/aligned.apk"
  else
    "$bt/apksigner" sign --ks "$key/release.p12" --ks-key-alias sefaria-private-release --ks-pass "file:$key/release.password" --out "$build_tmp/signed.apk" "$build_tmp/aligned.apk"
  fi
  artifact_source="$build_tmp/signed.apk"
  artifact_stage="java_resources_packaging_sign_verify"
  "$bt/apksigner" verify --verbose --print-certs "$artifact_source" > "$artifact_out"/apk-signature.txt
fi
"$bt/zipalign" -c -P 16 -v 4 "$artifact_source" > "$artifact_out"/apk-alignment.txt
"$bt/aapt" dump badging "$artifact_source" > "$artifact_out"/apk-badging.txt
grep -Eq "^package: name='$package_name' versionCode='$version_code' versionName='$version'([[:space:]]|$)" "$artifact_out/apk-badging.txt" || {
  echo "APK manifest package/version does not match AndroidManifest.xml" >&2; exit 1;
}
if [[ -f assets/text-sizes.bin ]]; then
  cmp assets/text-sizes.bin <(unzip -p "$artifact_source" assets/text-sizes.bin)
fi
if ((route_config_expected)); then
  cmp -- "$route_config" <(unzip -p "$artifact_source" assets/reader-routes.bin)
fi
python3 - "$artifact_source" "$abi" "$route_config_expected" <<'PYCHECK'
import re,sys,zipfile
with zipfile.ZipFile(sys.argv[1]) as apk:
    names = apk.namelist()
    if len(names) != len(set(names)) or len([n for n in names if n.endswith(".dex")]) != 1:
        raise SystemExit("Unexpected APK entries")
    if ("assets/reader-routes.bin" in names) != bool(int(sys.argv[3])):
        raise SystemExit("Signed route configuration is missing or unexpected")
    if "assets/reader-routes.bin" in names:
        route_bytes = apk.read("assets/reader-routes.bin")
        if not 69 <= len(route_bytes) <= 2048:
            raise SystemExit("Invalid signed route configuration size")
    if any("bootstrap" in name.lower() for name in names):
        raise SystemExit("A public update must not contain a bootstrap")
    for name in names:
        if name.endswith((".dex", ".so", ".xml", ".txt")):
            data = apk.read(name).lower()
            for marker in (b"libiroh", b"iroh::", b"iroh_", b"iroh-", b"iroh.", b"iroh/", b"pkarr",
                           b"mainline dht", b"mainline::", b"tailscaled", b"android/net/vpnservice",
                           b"com/tailscale", b"nostr_sdk", b"derpmap"):
                if marker in data:
                    raise SystemExit(f"Forbidden legacy transport in {name}")
            if re.search(rb"wss://[^\s/?#\x00]+(?=[/?#\x00])", data):
                raise SystemExit(f"Embedded Nostr relay endpoint in {name}")
    assert sorted(s for s in apk.namelist() if s.endswith('.so'))==[f"lib/{sys.argv[2]}/libreader_{n}.so" for n in ('gpu','wire')]
    assert not any('iroh' in s.lower() or 'pairing.txt' in s or s.endswith(('.key','.p12','.uri','.password')) for s in apk.namelist())
PYCHECK
source_apk_sha256="$(sha256sum "$artifact_source" | cut -d ' ' -f1)"
install -m 600 "$artifact_source" "$artifact_out/$artifact_name"
published_apk_sha256="$(sha256sum "$artifact_out/$artifact_name" | cut -d ' ' -f1)"
[[ "$source_apk_sha256" == "$published_apk_sha256" ]] || {
  echo "Published APK hash differs from the signed build output" >&2; exit 1;
}
"$ndk/llvm-readelf" -h -l -d "$build_tmp/lib/$abi/libreader_gpu.so" > "$artifact_out"/reader-elf.txt
"$ndk/llvm-readelf" --dyn-syms "$build_tmp/lib/$abi/libreader_gpu.so" > "$artifact_out"/native-symbols.txt
if [[ "$abi" == arm64-v8a ]]; then
  "$ndk/llvm-objdump" -d "$build_tmp/lib/$abi/libreader_gpu.so" | grep -E 'bl.*(glDrawArrays|glBufferData|glTexSubImage2D|eglSwapBuffers|eglCreateWindowSurface)' > "$artifact_out"/gpu-call-sites.txt
fi
"$ndk/llvm-readelf" -h -l -d "$build_tmp/lib/$abi/libreader_wire.so" > "$artifact_out"/wire-elf.txt
sha256sum "$artifact_out/$artifact_name" > "$artifact_out"/APK.sha256
record_stage "$artifact_stage" "$package_started"
record_stage total_build "$build_started"
cat "$artifact_out"/APK.sha256
