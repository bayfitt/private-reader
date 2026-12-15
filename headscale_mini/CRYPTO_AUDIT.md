# Asterinas broker verification, 14 December 2026

> Historical lab report. Raw captures and deployment artifacts are private. The [release checks](../docs/verification.md) identify which tests were repeated for this version.

**Pilot PASS. Production HOLD.** This record covers the locked broker candidate in
build08 and the independent
build09.
It documents checks on this host. A deployment must use the later server readiness decision and exact artifact hashes.

## What runs

The compact broker registers one device for one hub. A one-shot, signed request over
a restricted Arti 0.49.0 onion service commits to a fresh X-Wing encapsulation key.
A signed lease binds device, hub, address, request nonce and validity. The reply uses
X-Wing and XChaCha20-Poly1305 with that lease as associated data to protect the PSK.
The per-node PSK is reproducible from the server root, hub and node by HMAC-SHA256.
An exchange refreshes the wrapping key. A compromised PSK root requires rotation.
WireGuard packet handling runs on the separate hub. The optional ts2021 compatibility
feature is absent from this guest. There is no Go Headscale process.

The broker installs ring 0.17.14 explicitly in rustls 0.23.49. This matches the
redb413 provider. [Rustls marks this provider deprecated for lack of post-quantum
groups](https://docs.rs/rustls/latest/rustls/crypto/ring/fn.default_provider.html).
The hybrid protection covers the PSK exchange. TLS, endpoint authentication,
Tor, and Ed25519 signatures do not gain post-quantum security from it.

The prerelease adapter and alternative libc experiment have been retired.
No adapter-specific timing, zeroization or formal assurance is claimed.
The locked [ML-KEM 0.3.8](https://docs.rs/crate/ml-kem/latest) and
[X-Wing 0.1.1](https://docs.rs/crate/x-wing/latest) READMEs both say that those
implementations have not had an independent audit. The checks below establish
test-vector agreement, not independent review or constant-time execution.

## Build provenance

Rust 1.99.1, LLVM 23.1.1, x86_64-unknown-linux-musl. Cargo used locked offline
dependencies. The Snix store exported the staged closure, and the pinned packer
built the verified root. The Firecracker release and Asterinas kernel were reused
from the verified inputs. This run did not rebuild the entire kernel or Nix toolchain.
The project OSDK reports cargo-osdk 0.19.0 with nightly-2026-11-16.

| Artifact | SHA-256 |
| --- | --- |
| Cargo.lock | `699b8c6af0073622bbb34186f297823a0db6c1f69d38d74d8d7a12cd73a42ee8` |
| Broker | `c8cd65c73eb48544f3444f1f37676a0b65ed222e1f2e86ad3614338121e361cc` |
| Kernel | `736adeeb34c6eeb1c0624f1c19764dc391176823f3f1fbb07546741fe24f5906` |
| PuzzleFS root | `755fe8bfc00f1157544f90feb676a598c6da8dd90c672b95f43092022e657400` |
| PuzzleFS manifest pin | `bbed03c7b15ad975012e72c91a12f8aaad8886254a7eadcea3c52e344a17dcb1` |

The broker is 12,442,696 bytes (11.87 MiB), down 213,216 bytes (1.68%) from the
12,655,912-byte redb413 broker. The init binary, broker, diagnostic build, both
root filesystems, image checksums and Snix store identifier matched byte for byte
across two build directories, one initially empty.

* [locked-broker.sh](tests/asterinas/locked-broker.sh) checks the graph, GNU
  linker input trace and archive selection map, then runs nm and readelf before
  stripping. Neither INTERP nor NEEDED is present. The candidate excludes C SQLite,
  liblzma, native zstd, OpenSSL, AWS-LC, eyra and rustls-rustcrypto. The directory
  cache uses redb 2.6.3. The deflate path uses flate2 1.1.11 and miniz_oxide 0.9.1.
* dirs-sys 0.5.0 has Rust platform calls through libc and no build script.
  inotify-sys 0.1.8 declares libc bindings. Its build script requests an extra
  library on BSD targets only. Neither compiles C on this target. The only
  direct build dependency on cc was ring.
* The selected native members
  include 325 libc members, five unwind members and 27 ring members, plus startup
  objects. These counts precede dead-section elimination. Musl and ring include
  native code. The zero-C and all-assembly-verification claims are unsupported.

## Measured checks

| Check | Result and scope |
| --- | --- |
| Native workspace | 23 passed. Four vector tests ran separately and the separate Linux integration test was skipped. Clippy with warnings denied and rustfmt passed. |
| Optional compatibility | 12 passed, one external interoperability case ignored. |
| Directory manager | 44 passed in a private filesystem namespace with normal path ownership checks. |
| Pinned vectors | 1,156 cases. 60 NIST ACVP ML-KEM-768, 575 Wycheproof ML-KEM-768, 518 Wycheproof X25519 on both Dalek versions and three X-Wing known answers. Noncontributory X-Wing inputs also rejected. |
| Negative handshakes | Three musl tests cover key substitution, cross-session replies, ciphertext, nonce, tag, stale or altered cache and wrong device. |
| PuzzleFS | Six Kani harnesses and all three joint covers. 16,581,375 topology and 28,224 layout comparisons with Manifest::validate. Warm models replay 13.531 s including native tests. Largest child RSS 294,956 KiB. |
| Snapshots and framing | Nine Kani harnesses in 12.690 s. Slot selection, header fixtures, CRC equivalence, registration, encrypted response and cache slicing. |
| Seccomp | Nine Kani harnesses in 18.399 s. Native comparison of 7,225 chain pairs. The three-thread TSYNC model checks append-only success and unchanged state on divergence. The action tests execute the kernel interpreter and chain evaluator. |

The timings are separate warm runs with Kani 0.68 and CaDiCaL. They are not a
combined time. The checks do not cover arbitrary interleavings, the kernel
scheduler, all heap manifests, the crypto internals, every possible disk error
or guest escape. Kani reports unsupported constructs outside the paths checked.
The slow Arc-based symbolic ancestry experiment was stopped for memory use.
The native bounded comparison covers every pair of paths through depth three
over four separately allocated filters.

Re-run the files in [tests/crypto](tests/crypto/verify.sh) against its pinned
vector digests. The two external data sets are [NIST ACVP](https://github.com/usnistgov/ACVP-Server/tree/65370b861b96efd30dfe0daae607bde26a78a5c8/gen-val/json-files)
and [Wycheproof](https://github.com/C2SP/wycheproof/tree/cb2308fa39a7451e03405ef4796d62dc9924d82d/testvectors_v1).
The X-Wing fixtures come from the locked crate itself.

## Firecracker results

* Seven no-NIC boots
  covered first boot, restore, corrupt newest slot fallback, both slots corrupt,
  changed payload returning EIO, a replacement root and altered manifest.
  Pinned-root mismatches stopped startup. Offline ext2 checks passed.
* Two diagnostic boots
  verified restored Arti identity, redb reuse, positional writes and locks, and
  SIGSYS for fchown and AF_PACKET. The release installs the filter before Tokio.
  Its dual 32 MiB snapshot slots persist keys and registry on an 80 MiB ext2 disk.
  The release omits the disposable directory cache from snapshots. Only the
  separate diagnostic guest persists redb itself between these two boots.
* The live pilot
  bootstrapped Arti at 14.311 s, registered and completed a direct WireGuard
  exchange at 30.132 s after one retry, and rejected a second Arti process missing
  descriptor authorization. After Firecracker stopped, a new native Reader instance
  in the same process used its cached lease and completed a fresh handshake.
  Following broker and hub restart with the lease removed, the device renewed
  without an invitation at 58.693 s. Both ext2 checks passed. The guest disk and
  private keys lived on a disposable tmpfs. The test used real Tor and local UDP,
  a native test hub and a fixed test chapter. It does not establish continuity of
  the original tunnel, product catalog reads, public UDP reachability, jailer
  deployment or Android application behavior.

## Reproduction

Use a fresh private output path and the existing local tools. Never point a
fault-injection test at a production disk. The first two commands after setup
perform the offline server checks. The separate live pilot is opt-in.

```bash
umask 077
base=$(realpath ../reader-control-hardening/artifacts)
out=$(mktemp -d "$base/broker-check.XXXXXXXX")
export CARGO_TARGET_DIR="$out/target"
tests/asterinas/locked-broker.sh "$out/build"
tests/asterinas/candidate.sh "$base" "$out/build" "$out/candidate"
```

The [proof instructions](tests/kani/README.md), [seccomp runner](tests/asterinas/prove-filter.sh)
and [patch containing the PuzzleFS runner](../reader-control-hardening/asterinas-puzzlefs.patch)
use the local Kani toolchain. For the separate opt-in Tor pilot, use
[the isolated launcher](tests/asterinas/live-net.sh) without sudo.

```bash
CARGO_PROFILE_RELEASE_STRIP=none cargo build --release --locked --offline \
  --target x86_64-unknown-linux-musl -p reader-client --example live_guest
strip -o "$out/client" "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/examples/live_guest"
chmod 500 "$out/client"
tests/asterinas/live-net.sh "$out/candidate" "$out/build" "$out/client" "$out/live" --restart
```
