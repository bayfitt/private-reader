# Build Private Reader

The root Cargo package builds the Reader library. The root flake exports the **one-image Hermit Reader backend** as `.#reader-hermit`, the older split content hub as `.#hermit-hub`, and the Uhyve runtime packages. The separate [broker flake](../headscale_mini/flake.nix) describes the **Asterinas broker**. The applications share source crates and have separate lockfiles so Android, the guest and the host can select different dependencies. Keep SDKs, test captures, credentials, state disks, private library inputs and signing material outside the checkout.

## Android

The release uses an x86-64 Linux build host, Rust with the Android target, JDK 17, Android SDK platform 36, build tools 36.0.0, NDK 27.1.12297006, Bash, Python 3, zip, unzip and coreutils. The test APK uses `x86_64-linux-android`. The shared device APK uses `aarch64-linux-android`.

Supply two real **public** keys for a single operator. The authority pin is the public Ed25519 verification key of the invite issuer. The hub pin is the public WireGuard key of the content hub. Both use 64 hexadecimal characters. The site’s private keys and onion discovery information have no place in the APK.

```sh
export GPU_READER_SDK=/path/to/android-sdk
export GPU_READER_SIGNING_DIR=/path/to/private/signing-directory
export GPU_READER_ABI=arm64-v8a
export GPU_READER_OUT_DIR=/path/to/new/output
export READER_AUTHORITY_PIN="$(cat /path/to/authority-public.hex)"
export READER_HUB_PIN="$(cat /path/to/hub-public.hex)"
./build.sh --update
```

The signing directory contains your own `release.p12` and `release.password` files. The existing build script expects the alias `sefaria-private-release`. Protect them and back them up offline. Your signature produces a separate app distribution. A different key cannot update the official APK in place.

The build links the native libraries with 16 KiB maximum page alignment and uses Android’s command-line tools for dexing, alignment, signing and verification. It checks that the APK has no bootstrap, rejects known legacy transport markers and writes a checksum and verification logs to the output directory. It refuses to overwrite an existing signed file.

### Lab APK: build unsigned, sign locally

Use the unsigned mode on Modal. Pass the two public pins and use the shared cache volume; do not pass either signing directory or any signing file to Modal.

```sh
export GPU_READER_ABI=x86_64
export GPU_READER_TARGET_DIR=/vol/cargo/private-reader-apk
export GPU_READER_OUT_DIR=/vol/artifacts/reader-lab
export READER_AUTHORITY_PIN='<64 hex characters>'
export READER_HUB_PIN='<64 hex characters>'
./build.sh --lab-unsigned
```

The unsigned APK name includes the version from `AndroidManifest.xml`, for example `Private-Reader-LAB-0.7.13-Emulator-unsigned.apk`. Copy that artifact to Debian and check its SHA-256 against the generated `APK.sha256` before signing. The mode does not read `GPU_READER_SIGNING_DIR` or `GPU_READER_LAB_SIGNING_DIR`.

For the local signing step, make a dedicated private lab signing directory containing `lab-debug.p12` and `lab-debug.password` (alias defaults to `reader-lab-debug`). Keep it outside the checkout and distinct from the release signing directory. Then sign the exact unsigned artifact without rebuilding it:

```sh
export GPU_READER_SDK=/path/to/android-sdk
export GPU_READER_ABI=x86_64
export GPU_READER_OUT_DIR="$PWD/out/lab"
export GPU_READER_LAB_SIGNING_DIR=/path/to/private/lab-signing-directory
./build.sh --lab-sign /path/to/Private-Reader-LAB-0.7.13-Emulator-unsigned.apk
```

`--lab-sign` checks the input filename, manifest package and exact version, and 16 KiB alignment; it rejects an already-signed input, signs with the lab key, verifies the resulting signature and manifest, and writes the signed APK with mode `0600` plus a SHA-256 file under `out/lab/`. Use this mode for the Modal artifact. `--lab-debug` remains available when a local source rebuild is specifically wanted.

### Run host checks from the repository root

```sh
cargo test --locked
cargo test --locked --manifest-path reader-sans-cantillation/transliteration/Cargo.toml
cargo test --locked --manifest-path tools/mirror-trope/Cargo.toml
cargo test --locked --manifest-path tools/reader-lab/Cargo.toml
export GPU_READER_WIRE_DIR="$PWD/headscale_mini/reader-android"
cargo test --locked --manifest-path tools/reader-lab/isp/Cargo.toml
cargo test --locked --release --manifest-path headscale_mini/reader-android/Cargo.toml --lib
tests/host-java.sh
```

The Java host tests use the Linux JNI build, an Android API 36 classpath, the Android JSON implementation (`libandroid-json-java`, or set `ANDROID_JSON_JAR`) and a JVM-only monotonic clock shim. No test classes enter the release APK. Seven optional Rust tests use archived packet fixtures. An operator with matching fixtures can run `READER_TEST_PACKETS_DIR=/private/full-library cargo test --locked -- --include-ignored`. Never commit those inputs or test output.

## Content hub and snapshot tools

The root [flake](../flake.nix) pins the Hermit toolchain, kernel and Uhyve. Use `iets build --json .#reader-hermit` for the one-image backend and `iets build --json .#uhyve-runner` for its Debian Uhyve runner. The guest contains the broker, Arti onion service, WireGuard hub, Nostr route recovery, optional DERP, pinned catalog reader, and in-process PDF renderer. The older `.#hermit-hub` package and [Cargo fallback](../reader-hermit-pilot/deploy/hermit/reader-hub.md) describe the split pilot, which uses a host UDP relay and print worker; they are compatibility artifacts, not the one-image deployment. The Asterinas operator release packaging remains separate; check its [release file list](../headscale_mini/operator/src/package.rs) when staging that host.

Use [reader-snapshot](../reader-hermit-pilot/reader-snapshot/) for read-only snapshot access. The Debian exporter opens a local Turso database read-only and streams records into immutable snapshots. The operator console uses a separate embedded Turso database on Debian; it does not share Agent Mail's database. Arti's Hermit directory cache uses in-memory redb; its onion identity stays in the guest's durable state. See [reader-sizes](../headscale_mini/tools/reader-sizes/README.md) for the Android length index. Only hashes and byte counts enter this index.

## Broker, guest and operator

```sh
cd headscale_mini
cargo test --locked --release --workspace
cargo test --locked --release --manifest-path reader-hub/Cargo.toml
cargo test --locked --release --manifest-path operator/Cargo.toml
cargo test --locked --release --manifest-path tools/reader-print/Cargo.toml
cargo build --locked --release --manifest-path operator/Cargo.toml --bins
cargo build --locked --release --manifest-path reader-android/Cargo.toml --bin mint
```

The [guest guide](../reader-control-hardening/README.md) covers the Asterinas patch series, static broker, Snix export, PuzzleFS packing and isolated boot checks. Read the [operator guide](operator.md) before provisioning. The repository does not include credentials, a production disk, a public test account or an active endpoint. Publishing the source does not authorize library access.
