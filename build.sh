#!/usr/bin/env bash
set -euo pipefail
umask 077
cd -- "$(dirname -- "$0")"
root="$PWD"
sdk="$(realpath "${GPU_READER_SDK:-../.private-sdk}")"
bt="$sdk/build-tools/36.0.0"
ndk="$sdk/ndk/27.1.12297006/toolchains/llvm/prebuilt/linux-x86_64/bin"
key="${GPU_READER_SIGNING_DIR:-$HOME/.local/share/sefaria-private-android/signing}"
abi="${GPU_READER_ABI:-arm64-v8a}"
version="$(sed -n 's/.*android:versionName="\([^"]*\)".*/\1/p' AndroidManifest.xml)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
reader_features=()
case "$abi" in
  arm64-v8a) target=aarch64-linux-android; artifact_name="Private-Reader-$version.apk" ;;
  x86_64) target=x86_64-linux-android; artifact_name="Private-Reader-Emulator-$version.apk"; reader_features=(--features emulator-gles) ;;
  *) echo "Unsupported Reader ABI: $abi" >&2; exit 2 ;;
esac
export CARGO_TARGET_DIR="${GPU_READER_TARGET_DIR:-/tmp/native-rust-gpu-02-target}"
export ANDROID_NDK_HOME="$sdk/ndk/27.1.12297006"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384"
export CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="$CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS"
artifact_out="${GPU_READER_OUT_DIR:-$root/out/iroh-$version}"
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
cargo ndk --target "$abi" --platform 26 build --locked --release --lib --jobs "${GPU_READER_BUILD_JOBS:-3}" "${reader_features[@]}"
record_stage rust_reader_release "$rust_started"
transport_started="$(monotonic)"
(cd iroh-transport/android-app && cargo ndk --target "$abi" --platform 26 build --locked --release --lib --jobs "${GPU_READER_BUILD_JOBS:-3}")
record_stage rust_iroh_release "$transport_started"
package_started="$(monotonic)"
build_tmp="$(mktemp -d "${GPU_READER_PACKAGE_DIR:-/tmp}/native-rust-gpu-package.XXXXXX")"
trap 'rm -rf "$build_tmp"' EXIT
mkdir -p "$build_tmp/classes" "$build_tmp/dex" "$build_tmp/lib/$abi" "$build_tmp/assets"
zxing="$build_tmp/zxing-core.jar"
if [[ -n ${GPU_READER_ZXING_JAR:-} ]]; then
  cp "$GPU_READER_ZXING_JAR" "$zxing"
else
  curl --fail --silent --show-error --max-time 60 \
    https://repo.maven.apache.org/maven2/com/google/zxing/core/3.5.4/core-3.5.4.jar -o "$zxing"
fi
printf '%s  %s\n' 71de5d89341b5fcf5dd89da7f44e84d825d0e084cdf3ec77c9abe26b0f0ceb13 "$zxing" | sha256sum -c --status
mapfile -t java_sources < <(find android -name '*.java' -type f | sort)
javac --release 8 -Xlint:-options -classpath "$sdk/platforms/android-36/android.jar:$zxing" -d "$build_tmp/classes" "${java_sources[@]}"
mapfile -t classes < <(find "$build_tmp/classes" -name '*.class' -type f | sort)
"$bt/d8" --min-api 26 --lib "$sdk/platforms/android-36/android.jar" --output "$build_tmp/dex" "${classes[@]}" "$zxing"
cp LICENSE "$build_tmp/assets/LICENSE.txt"
cp NOTICES.txt "$build_tmp/assets/NOTICES.txt"
cp FONT-LICENSES.txt "$build_tmp/assets/FONT-LICENSES.txt"
cp THIRD-PARTY-LICENSES.txt "$build_tmp/assets/THIRD-PARTY-LICENSES.txt"
cp assets/fonts.json "$build_tmp/assets/font-digests.json"
mkdir -p "$build_tmp/assets/preview-fonts"
for preview_font in hebrew hebrew-serif ezra-sil-sr trope-sans trope-serif regular latin-serif; do
  cp "assets/fonts/$preview_font.ttf" "$build_tmp/assets/preview-fonts/"
done
"$bt/aapt2" compile --dir res -o "$build_tmp/resources.zip"
"$bt/aapt2" link "$build_tmp/resources.zip" -I "$sdk/platforms/android-36/android.jar" --manifest AndroidManifest.xml -A "$build_tmp/assets" -o "$build_tmp/unsigned.apk"
cp "$CARGO_TARGET_DIR/$target/release/"{libreader_gpu,libreader_iroh}.so "$build_tmp/lib/$abi/"
(cd "$build_tmp/dex" && zip -q "$build_tmp/unsigned.apk" classes*.dex)
(cd "$build_tmp" && zip -q -0 unsigned.apk "lib/$abi/"*.so)
"$bt/zipalign" -P 16 -f 4 "$build_tmp/unsigned.apk" "$build_tmp/aligned.apk"
"$bt/apksigner" sign --ks "$key/release.p12" --ks-key-alias sefaria-private-release --ks-pass "file:$key/release.password" --out "$build_tmp/signed.apk" "$build_tmp/aligned.apk"
"$bt/apksigner" verify --verbose --print-certs "$build_tmp/signed.apk" > "$artifact_out"/apk-signature.txt
"$bt/zipalign" -c -P 16 -v 4 "$build_tmp/signed.apk" > "$artifact_out"/apk-alignment.txt
"$bt/aapt" dump badging "$build_tmp/signed.apk" > "$artifact_out"/apk-badging.txt
install -m 600 "$build_tmp/signed.apk" "$artifact_out/$artifact_name"
"$ndk/llvm-readelf" -h -l -d "$build_tmp/lib/$abi/libreader_gpu.so" > "$artifact_out"/reader-elf.txt
"$ndk/llvm-readelf" --dyn-syms "$build_tmp/lib/$abi/libreader_gpu.so" > "$artifact_out"/native-symbols.txt
if [[ "$abi" == arm64-v8a ]]; then
  "$ndk/llvm-objdump" -d "$build_tmp/lib/$abi/libreader_gpu.so" | grep -E 'bl.*(glDrawArrays|glBufferData|glTexSubImage2D|eglSwapBuffers|eglCreateWindowSurface)' > "$artifact_out"/gpu-call-sites.txt
fi
"$ndk/llvm-readelf" -h -l -d "$build_tmp/lib/$abi/libreader_iroh.so" > "$artifact_out"/iroh-elf.txt
sha256sum "$artifact_out/$artifact_name" > "$artifact_out"/APK.sha256
record_stage java_resources_packaging_sign_verify "$package_started"
record_stage total_build "$build_started"
cat "$artifact_out"/APK.sha256
