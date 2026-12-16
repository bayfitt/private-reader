# Build Private Reader

The root Cargo package builds the Reader library. The root flake describes the **Hermit content hub**. The separate [broker flake](../headscale_mini/flake.nix) describes the **Asterinas broker**. The applications share source crates and have separate lockfiles so Android, the guest and the host can select different dependencies. Keep SDKs, test captures, credentials, state disks, private library inputs and signing material outside the checkout.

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

The root [flake](../flake.nix) pins the Hermit toolchain, kernel and Uhyve. From the repository root, use `iets build --json .#hermit-hub` and `iets build --json .#uhyve-vmm` with a compatible configured builder. The [Cargo fallback](../reader-hermit-pilot/deploy/hermit/reader-hub.md) expects the same pinned compiler and kernel source archive in a separate build cache. The host relay between Hermit and UDP is built by the `reader-hermit-link` binary in `headscale_mini/reader-hub`. The pinned hub package also links a host PDF worker and an operator runtime. Check the [release file list](../headscale_mini/operator/src/package.rs) when staging a host.

Use [reader-snapshot](../reader-hermit-pilot/reader-snapshot/) for read-only snapshot access. The exporter’s SQLite input adapter is a separate offline import tool. The broker directory cache uses redb. See [reader-sizes](../headscale_mini/tools/reader-sizes/README.md) for the Android length index. Only hashes and byte counts enter this index.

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
