#!/usr/bin/env bash
# Run the Android shell tests without connecting to a phone or emulator.
set -euo pipefail
umask 077
cd -- "$(dirname -- "$0")/.."
sdk="${GPU_READER_SDK:?Point GPU_READER_SDK to the Android SDK}"
json="${ANDROID_JSON_JAR:-/usr/share/java/com.android.json.jar}"
[[ -f "$json" && -f "$sdk/platforms/android-36/android.jar" ]] || {
    echo "Install libandroid-json-java and Android API 36, or set ANDROID_JSON_JAR" >&2
    exit 2
}
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
cargo build --locked --lib --features print-jni-proof --target-dir "$target"
classes=$(mktemp -d)
trap 'rm -rf -- "$classes"' EXIT
cp="$json:$sdk/platforms/android-36/android.jar"
mapfile -t java_sources < <(find android -name '*.java' -type f | sort)
javac --release 8 -Xlint:-options -classpath "$cp" -d "$classes" \
    "${java_sources[@]}" tests/jvm/android/os/SystemClock.java tests/*Test.java
for source in tests/*Test.java; do
    class=$(basename "$source" .java)
    args=()
    case "$class" in
        CachedLibraryTest) args=("$target/debug/libreader_gpu.so") ;;
        PrintPresetTest) args=("$classes/preset.json") ;;
        ServerOptionsTest)
            file=tests/fixtures/genesis-1.json
            args=("$file" "$(sha256sum "$file" | cut -d' ' -f1)") ;;
    esac
    java -Djava.io.tmpdir="$classes" -cp "$classes:$cp" \
        "com.bayfitt.reader.gpu.$class" "${args[@]}"
    echo "Passed $class"
done
