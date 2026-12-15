# Private Reader single-hub transport

This workspace builds the registration broker, the Rust transport for Android, the WireGuard hub, and the private PDF renderer. The Android shell accepts a signed, one-use invitation at first launch. The same signed APK updates existing devices and enrolls new ones. See [printing and library verification](integration/READER-PRINT.md).

## Connection design

1. The reader pins an offline signing root and a single WireGuard hub public key. The invitation supplies the restricted-discovery credential. Each installation generates its own signing and WireGuard keys in an app-private directory.
2. The reader verifies an operator-signed bootstrap record and any unexpired broker-signed lease for that hub. It first tries the cached endpoint over UDP. A successful handshake avoids Tor entirely.
3. On a miss, the reader starts Arti for a restricted v3 onion exchange. It sends a signed registration request, including a single-use invitation on first enrollment. The broker returns an Ed25519-signed, nonce-bound lease with the assigned device address, the single hub key and a numeric endpoint on UDP 51820. The lease lasts at most one day. A standby broker must serve the same pinned hub.
4. The phone verifies the signed lease and establishes a WireGuard session with the hub at `100.64.0.1`. Direct UDP allows the phone to shut down Arti. If that path fails, the Reader can carry encrypted WireGuard packets over the restricted Tor service. The broker does not render pages or hold the library.
5. The controller contacts the hub on UDP 51820. Both ends verify pinned Ed25519 signatures. The hub returns a boot challenge and its current sequence. The controller sends the complete active table in signed, bounded pages when the generation changes. The hub verifies freshness, ordering and completeness before installation. The signed management traffic contains public peer information in cleartext on a private link.

**Direct connectivity.** Newly minted profiles support [two-sided UDP rendezvous](integration/UDP-RENDEZVOUS.md). The phone can send a short-lived signed address claim over the restricted onion. The hub initiates WireGuard from the actual listening socket and returns its own candidates through the broker. The client tries IPv6 first, with an IPv4 fallback. Set `READER_STUN_SERVERS` at mint time and hub startup for same-socket mapping discovery. There is no public STUN default. Directly routed IPv6 can work without STUN.

**Connectivity limits.** Direct UDP requires a usable common address family and a working return path. When UDP fails, the Tor relay requires both a usable Tor connection and a reachable restricted service. Previously saved passages remain available offline. The Reader uses no DERP, OS VPN, or phone-to-phone routing. Devices and the hub can see each other’s IP addresses on a direct connection. Protect unused codes and device keys. Enrollment authenticates the invitation and does not attest the APK.

## Components

| Location | Responsibility |
| --- | --- |
| `src` | Rust PID 1, embedded Arti, restricted stream handler, device records and management synchronization |
| `control-proto` | `no_std` plus alloc, signed postcard requests, endpoint leases and bootstrap rotation |
| `peer-wire` | `no_std` plus alloc, bounded sync packets and table receiver for up to 253 devices |
| `wg-link` | Userspace BoringTun packet processing and per-device source and destination restrictions |
| `reader-client` | Persistent identities, cached path, primary and standby control addresses, and direct session |
| `reader-android` | Signed single-use profile, JNI, Android transport diagnostics and read cache |
| `reader-hub` | Dual-stack BoringTun endpoint and read-only Reader API for a pinned snapshot |
| `tools/reader-print` | Rust layout and PDF worker with a private connection to the authenticated hub |
| `tools/reader-vowels` | Upstream catalog order, cached vowel checks, and annotated editions |
| `operator` | Guest and worker lifecycle, device invitations, activity and revocation |
| `nix`, `deploy` | Pinned kernel, static broker, initramfs, Firecracker, jailer and networking |

The default binary uses the compact signed protocol. The separate `ts2021` feature retains the earlier minimal Noise and HTTP/2 compatibility experiment. Its nonstreaming map updates the endpoint and its streaming response supplies the single hub. The default binary neither runs upstream Headscale nor depends on a Go daemon. The registry is an atomically replaced `registry.postcard` file. Arti 0.49 uses a local fork of tor-dirmgr with an exclusive redb cache (dir.redb). Give each running process its own cache directory. Existing SQLite cache files are ignored. The onion keystore and registry remain separate. The static program includes native dependencies. Only the two wire-format crates are checked for bare-metal Rust here.

## Deployment and evidence

- [Build the Reader and hub](../docs/build.md) with site-specific public keys.
- [Build and exercise the Asterinas broker](../reader-control-hardening/README.md) on a disposable state disk.
- [Manage invitations and recovery](../docs/operator.md) without taking the content hub down for routine changes.
- See [the release checks and limitations](../docs/verification.md) and [the earlier crypto audit](CRYPTO_AUDIT.md) for the distinction between integration tests, historical proofs and upstream patches.
