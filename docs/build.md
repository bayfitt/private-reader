# Build Private Reader

Use Debian as the build host. The full-network Hermit guest is built through the repository's pinned Nix flake; Android, snapshot and host test commands use the installed Debian toolchains. Keep the build on this computer and do not copy a second toolchain to Windows for this workflow. The applications share source crates and have separate lockfiles so Android, the guest and the host can select different dependencies. Keep SDKs, test captures, credentials, state disks, private library inputs and signing material outside the checkout.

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

Use the unsigned mode locally on Debian. Pass the two public pins and keep signing directories and signing files outside the checkout.

```sh
export GPU_READER_ABI=x86_64
export GPU_READER_TARGET_DIR=/path/to/local/cargo/private-reader-apk
export GPU_READER_OUT_DIR=/path/to/local/reader-lab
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

`--lab-sign` checks the input filename, manifest package and exact version, and 16 KiB alignment; it rejects an already-signed input, signs with the lab key, verifies the resulting signature and manifest, and writes the signed APK with mode `0600` plus a SHA-256 file under `out/lab/`. Use this mode for the local Debian lab artifact. `--lab-debug` remains available when a local source rebuild is specifically wanted.

Before publishing an update, compare its package ID and signing certificate with the previous APK. Use a higher version code than the public release and any test APK that readers already installed. Verify an in-place upgrade with existing app data before moving the GitHub latest release link.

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

Use the pinned full-network build and isolated smoke workflow in the [Hermit backend guide](../reader-hermit-pilot/deploy/hermit/reader-backend.md). The `reader-hermit-http` package is an HTTP-only compatibility build; the default package is the full-network guest. The older split content hub and [Cargo fallback](../reader-hermit-pilot/deploy/hermit/reader-hub.md) describe compatibility artifacts. The Asterinas operator release packaging remains separate; check its [release file list](../headscale_mini/operator/src/package.rs) when staging that host.

Use [reader-snapshot](../reader-hermit-pilot/reader-snapshot/) for read-only snapshot access. The Debian exporter opens a local Turso database read-only and streams records into immutable snapshots. The operator console uses a separate embedded Turso database on Debian. Arti's Hermit directory cache uses in-memory redb; its onion identity stays in the guest's durable state. See [reader-sizes](../headscale_mini/tools/reader-sizes/README.md) for the Android length index. Only hashes and byte counts enter this index.

As of 2026-12-31, the exporter and operator pin Turso `0.9.0-pre.10`. Upstream has published the newer `v0.9.0-pre.13` prerelease. Keep the current exact pin until the operator database has a verified private backup and a restore/compatibility check against the proposed version; do not move either manifest or lockfile independently. See the [upstream release list](https://github.com/tursodatabase/turso/releases).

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
