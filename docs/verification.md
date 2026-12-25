# Private Reader 0.7.9 verification

These are observations from the December 15, 2026 release checks. All invitations used for enrollment, replay, revocation and fault injection belonged to a disposable site. State volumes, keys, raw traces, user names, library snapshots and site configuration are excluded. Use your own test site. See [build instructions](build.md), [operator notes](operator.md) and [guest reproduction](../reader-control-hardening/README.md).

## Android artifacts

| Check | Result |
| --- | --- |
| Shared APK | Version 0.7.9 (42), arm64-v8a, minimum API 26, 35,350,649 bytes |
| APK SHA-256 | `f0fd966119a14996ab1829d45a9948e072c0a41a5ef87069d3f848033739f6ad` |
| Android signing certificate SHA-256 | `bffb1accd0904855bce91d7ae524a9756a413b87e22365e101b5bfe7ecc51ec4`, matches 0.7.8 |
| Package checks | v2 and v3 signature verification and 16 KiB native library alignment passed. Inspected contents for credentials, a bundled pass, onion addresses and legacy transport markers. |
| Runtime coverage | Android 15 (API 35) x86-64 emulator on KVM, hardware graphics, separate test-site pins. The signed ARM64 package was built and inspected. This run did not install it on a physical phone. |

The APK carries public trust anchors. Installing the app alone does not grant a library account. Verify the release files with `sha256sum -c SHA256SUMS` and the signing certificate with `apksigner verify --verbose --print-certs Private-Reader.apk`. A digest published beside an APK checks download integrity. For signer continuity, compare the certificate against a trusted previous installation.

## End-to-end observations

| Exercise | Observed result |
| --- | --- |
| First launch | Pasted a single signed invitation. The emulator enrolled through restricted Tor, showed the serial under Access, dismissed first-run setup, opened a live catalog of 6,620 works and read Genesis 1. |
| Second installation | Reused the same test APK and spent code in a fresh Android profile. Registration was refused. The first profile subsequently read Genesis 11. |
| Broker unavailability | Paused the broker, stopped and reopened the app, then opened previously unread Genesis 9 over cached WireGuard credentials. The separate content hub stayed up. |
| Client-side symmetric NAT | Observed distinct mapped source ports toward two destinations. Direct UDP worked with the reachable hub. This case does not cover two simultaneous restrictive NATs. |
| UDP blocked | The emulator read Genesis 8 over the restricted Tor fallback with ten dropped UDP packets. The exercise took about 45 seconds including restart and navigation. After UDP returned, reopening Genesis 7 used the direct path. |
| Idle reader | One 92-second interval with no peer UDP, STUN or growth in sampled app CPU ticks. This is a single sample. |
| Live administration | While one test device kept reading, issued or revoked separate passes on the running site. A native client completed 22 of 22 verified passage requests during the revocation and broker failure exercise. |
| Forced broker failure | Terminated the disposable Firecracker broker. Only the guest process needed replacement. A signed response returned in about 25 seconds. Verified persistence and continued reading with an existing lease. |

A separate native client took about 74 seconds from first use of a newly issued pass to initial connectivity. A forced-UDP-loss trial reached Tor fallback in about 22 seconds. Discovery publication, Tor conditions, NAT and radio changes make these timings variable. An operator must wait for hub confirmation on revocation. Cached credentials cannot help if the content hub is down, and a valid Tor circuit is needed to recover through the relay.

## Host tests

| Suite | Observations |
| --- | --- |
| Rust Reader | 111 passed, including seven optional tests with external packet fixtures |
| Android shell | 11 JVM suites passed with [the host runner](../tests/host-java.sh) |
| Native Android transport / Reader client | 22 / 19 passed |
| Operator / hub | 20 / 21 passed |
| Guest | 12 library and 25 executable tests passed, one ignored |
| Emulator harness / network lab | 28 / 10 passed |
| Snapshot / vowel policy / byte sizes | 3 / 3 / 3 passed, one additional vowel test ignored |
| Transliteration / mirrored marks | 21 / 1 passed |

Use the locked Cargo manifests and [build guide](build.md). Suite counts describe the tested revisions and fixture choices. Private library tests cannot run from the public data alone.

## Pinned guests and upstream patches

The [Asterinas patch series](../reader-control-hardening/README.md) applied in order to commit `44ea402b8c98b9845f7ff6250aed00d5ab7a3565`. Compared the patched files against the integrated source tree. The release run used an existing pinned kernel and packer with the rebuilt broker. Repeated Snix export and PuzzleFS packaging with the [public candidate runner](../headscale_mini/tests/asterinas/candidate.sh) produced a byte-identical root image. The runner rejected a deliberately wrong kernel digest.

| Input or artifact | SHA-256 |
| --- | --- |
| Asterinas ELF | `9baa368b9d545b5c83c323993060d5c4aaf88e4e78f7a4121f6d2d0c00ecb4c1` |
| PuzzleFS packer | `5e8fdf4a1d5c2a5cc764612f2f3f16cbef67edfdd30f03c81776777bb9eaa7b5` |
| Root image | `0dd2210754aefbfc0ba269d0b77ca469974245ba57917b9498ee657aa6fa5a99` |
| Manifest passed as `puzzlefs_sha256` | `2f365f3e7dace4013a3720d79ef2b017da0874ce6bdf81a2b2f33c781829b5db` |

Seven offline Firecracker boots exercised the pinned root, replacement and manifest tampering, seccomp enforcement and state recovery. Snapshot preservation and the ext2 filesystem check passed. Two further offline Arti boots retained the restricted service identity and reopened the redb cache.

The [Hermit and Uhyve flake](../flake.nix) and [broker flake](../headscale_mini/flake.nix) were parsed and their descriptions evaluated with iets. No fresh full flake or kernel rebuild is claimed. Six bounded PuzzleFS Kani checks passed in an earlier run. They were not repeated during this release. These results apply to this integrated stack. Any patches rebased onto upstream main need their own build and test results.

## Post-release Hermit hub check

The 0.7.9 APK and tag are unchanged. In the original 22-read fault test, two new sessions waited about two seconds before the first successful handshake. The Reader waits that long before retrying. On the hub, packet admission and BoringTun’s tunnel decoder charged the same counter twice. The fix gives admission sole ownership of the ten-handshake budget. Both layers still verify the packet MAC. Unknown peers cannot create a session.

To reproduce the boundary without network access or a corpus, run these commands from `headscale_mini` with dependencies cached.

```sh
cargo test --offline --locked -p wg-link
cargo test --offline --locked -p wg-link --test handshake_burst -- --ignored
```

The ordinary suite exercises a one-slot budget, invalid MACs, endpoint stability and a successful cookie retry. The [11-reader test](../headscale_mini/wg-link/tests/handshake_burst.rs) uses the real one-second window. Run it on an idle host. Use separate Cargo target directories for comparisons across checkouts.

A separate KVM test booted each Hermit ELF under Uhyve on an isolated TAP with a read-only snapshot and disposable keys. A native test client sent signed peer updates and simulated IPv4 and IPv6 source addresses over the private adapter. It used the Reader’s TCP module and answered cookies immediately. Each trial used 11 fresh identities.

| Measurement | Release hub | Updated hub |
| --- | --- | --- |
| Challenged readers in each of three trials | 6 through 11 | 11 |
| Time for all 11 handshakes per trial | 171, 171, 172 ms | 124, 119, 122 ms |
| Passages matching both the expected SHA-256 and the 13,210-byte length | 33 of 33 | 33 of 33 |
| Post-revocation trials with a silent revoked peer and a successful retained peer | 3 of 3 | 3 of 3 |

The revocation check waited 520 ms for the revoked reader after a signed acknowledgment. The other reader retrieved the same passage. These timings describe a local adapter test with immediate cookie retries. Phone retry timing, carrier NAT, enrollment and Tor availability are outside this comparison.

## Post-release cached reconnect checks

These changes are in the source after 0.7.9. The published APK retains its original bytes.

A separate physical Android check verified an in-place upgrade from 0.7.8 to the signed 0.7.9 release. Enrollment survived and the phone opened the verified live catalog. The saved lease was valid, but the first UDP attempts received no response. After a Tor lease renewal, direct IPv6 WireGuard succeeded. The app reported zero relayed reading bytes. This check covered the catalog. The passage checks above ran in the emulator.

On that Wi-Fi path, a separate two-way UDP experiment found that the phone could reopen the same local port after 3, 35 and 104 seconds and reach the host on both IP families. After 135 seconds, the host had to send first. A new phone port also needed the host to send first. This observation is specific to that path.

Reader now uses the signed offer nonce to choose one preferred local UDP port per address family for the life of the lease. The mapping is a hint. WireGuard still authenticates every session. A port conflict lets the OS pick a free port. There is no additional idle timer, permanent device identifier or change to the signed format. The console describes the lease renewal without making a claim about which route carries the next passage.

### What passed

- On the previous code, discarding the client and restoring the same lease changed the UDP source port. With the fix, 20 of 20 isolated host runs matched the port used for STUN and exchanged encrypted data before and after reopening, on both IP families.
- The Android 15 x86-64 KVM guest ran the [native replay](../headscale_mini/reader-client/examples/cached_reopen.rs) three times. Each family used four fresh processes to check a preloaded lease, reuse, an occupied port and recovery. All 24 exchanged authenticated data on loopback with no Tor. This tests the native client separately from Android UI, routing and carrier NAT.
- Both ARM64 and x86-64 Android transport libraries built with 16 KiB load segment alignment. The two-ISP test ran with disposable keys in Linux network namespaces.
- The host suites passed 22 Reader client tests including the opt-in loopback case, 18 WireGuard and key exchange tests, 21 operator tests and 22 Android transport tests. These counts exclude separate live, timed and external-vector tests.

### Two simulated ISPs

All 12 cases matched expectations in each of three runs. The fixture drives the actual cached client and a userspace WireGuard hub. It seeds a signed test lease and learns a port from a reachable test hub. A single hub datagram to that known port models the server side of a coordinated punch. Changing the conntrack zone models a lost mapping. The test stops at the request for a Tor refresh. It does not contact Tor.

| Case | Observed result |
| --- | --- |
| Reachable hub, then both routers using endpoint-independent mapping after one punch | Encrypted echo on both connections |
| Fresh process with a live mapping and no new punch | Encrypted echo in 46–65 ms |
| Local port occupied, then released | Requested refresh, then encrypted echo in 40–63 ms after release |
| Mapping lost, then a new server punch | Requested refresh, then encrypted echo in 47–63 ms |
| Both routers strict symmetric, or strict client with filtered hub | Requested refresh |
| Strict symmetric client with reachable hub | Encrypted echo in 50–53 ms |
| Peer UDP blocked, then permitted | Requested refresh, then encrypted echo |

Timings include process launch and local scheduling. Across the three rounds, 21 connections returned an encrypted echo and 15 requested a refresh after 3.030–3.063 s. The strict profiles deliberately translate to disjoint port ranges. The real mapping and filtering policies on other networks may differ.

### Reproduce

From `headscale_mini`, build the example and tests before entering an isolated network. The commands below assume Linux with unprivileged user namespaces and an offline Cargo cache for the test run.

```sh
cargo build --locked -p reader-client --example cached_reopen
cargo test --locked -p reader-client --lib --no-run
export replay="$(realpath "${CARGO_TARGET_DIR:-target}/debug/examples/cached_reopen")"
unshare --user --map-root-user --net -- sh -eu -c '
    ip link set dev lo up
    cargo test --offline --locked -p reader-client --lib -- --include-ignored --test-threads=1
    "$replay"
'
```

For the router matrix, use the [two-ISP lab](../tools/reader-lab/isp/README.md) and a fresh lab home. The following runs without an AVD or live Tor uplink. It requires the current `reader-lab`, `reader-isp`, `jq` and `nsenter` on PATH and the dedicated lab SDK. The controller installs rules only in the lab namespaces.

```sh
(
    set -eu
    sdk="$HOME/.local/share/private-reader-android-emulator/sdk"
    test -x "$sdk/platform-tools/adb"
    export READER_LAB_ROOT="$(mktemp -d)"
    lab="$READER_LAB_ROOT"
    mkdir -p "$lab/lab"
    chmod 700 "$lab/lab"
    ln -s "$sdk" "$lab/sdk"
    reader-lab start wifi --network-only
    trap 'reader-lab stop' EXIT
    reader-isp start
    trap 'reader-isp stop || true
        reader-lab stop' EXIT
    wifi=$(jq -er .pid "$lab/lab/active.json")
    server=$(reader-isp status | jq -er '"/proc/\(.pid)/task/\(.test_srv)/ns/net"')
    nsenter --preserve-credentials --user="/proc/$wifi/ns/user" --net="$server" \
        -- "$replay" --two-isp "$wifi"
)
```

### Reader 0.7.10 idle replay

The same client can keep its authenticated UDP socket open through a real idle interval, refresh transport keys on the next read, and verify an encrypted response. The fixture checks the source port, sends no packets while idle, and aborts if the client requests Tor. Use separate disposable loopback namespaces for parallel runs.

```sh
cd headscale_mini
cargo build --locked -p reader-client --example cached_reopen
export replay="$(realpath "${CARGO_TARGET_DIR:-target}/debug/examples/cached_reopen")"
unshare --user --map-root-user --net -- sh -eu -c '
    ip link set dev lo up
    "$replay" --idle v6 120
'
```

The fixture accepts either `v4` or `v6` and an idle interval from 1 to 1,800 seconds.
