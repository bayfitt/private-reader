# Two-sided UDP rendezvous

The Reader uses a restricted onion to get a signed lease and coordinate two real BoringTun endpoints. The signed APK contains an enrollment invite for one device. Subsequent rendezvous uses the device's persistent signing identity. There is no DERP client, Tailscale daemon, Android VPN, IP relay or phone-to-phone route.

## What happens when someone opens a book

1. Android can render verified local content while offline. When Android has no default network, the live refresh stops before it can start Arti.
2. The Rust client tries an unexpired sealed lease first. Coordinated profiles allow three seconds for this step. Older signed profiles keep their original behavior. A healthy cached connection starts no Tor client.
3. When registration or refresh is necessary, the phone connects to the restricted onion first. It then gathers at most one address per family and keeps those UDP sockets alive. STUN transactions are bounded to 900 ms total per family, in parallel. With a suitable IPv6 route the phone can also use its native source address.
4. The client signs a short-lived claim tied to the fresh X-Wing offer. The broker verifies the registration, device signature, nonce and expiry before asking the active hub to initiate WireGuard. The private ticket binds the hub's current boot challenge, table generation, node key and claim. The hub checks current membership, limits repeated requests, and sends at most one WireGuard initiation per address family. The hub learns a peer's usable endpoint only from authenticated WireGuard traffic.
5. The hub signs a receipt with its observed addresses. The broker matches the outstanding ticket, then binds the returned routes to the signed lease. A missing receipt still allows an attempt using previously provisioned direct addresses. The client drops its Tor runtime before sending WireGuard traffic. No text or catalog data travels on this control stream.
6. Each family uses the socket that obtained its mapping for the first signed candidate of that family. IPv6 leads the race. Further candidates start after up to 400 ms each. The client retries a lost initiation and has eight seconds overall for the fresh direct handshake. It replaces the sealed lease only after WireGuard succeeds. Failure on one network preserves the previous lease. Opening a new session can require a new rendezvous if either firewall's state expired.

The optional `RVP1` envelope carries two bounded signed frames. A claim has a 20-second lifetime with up to 15 seconds of forward clock tolerance. The broker and hub use separate signing keys, and a claim alone cannot enroll a reader. The hub's address is visible to an enrolled reader. A reflector sees the UDP source IP and port. A matching STUN response supplies an address hint, never device authorization.

## Configuration

Use `READER_STUN_SERVERS` with a comma-separated list of numeric UDP addresses. Provision at most one IPv4 and one bracketed IPv6 address, each with an explicit port of at least 1024. Use a reflector that the operator has chosen for this purpose. Pass the setting to the minting script and separately to the hub when starting it. The broker does not probe on behalf of either peer.

- The operator signs the phone's reflector configuration into the APK. Changing it requires a new signed configuration.
- The hub refreshes its own mapping on its data sockets about every 15 seconds and expires stale observations after 35 seconds. It advertises an explicitly bound global IPv6 address if available.
- Leaving the variable unset makes no external STUN requests. Native IPv6 and provisioned reachable endpoints can still work. An IPv4 client behind NAT generally needs reflection for a two-sided exchange.
- No UPnP, PCP, port forwarding or firewall changes are made by these components. A successful Tor registration cannot guarantee the subsequent UDP path. The phone needs a usable address family in common with the hub.

## Reproduce the Android test

Run from the workspace root with an existing pinned kernel export and local Android SDK. Use a fresh private directory per run, a disposable test credential set and the existing Reader signing workflow. Never distribute the generated lab APKs. The scripts require KVM, an unprivileged user namespace, Bubblewrap, nftables, slirp4netns, a local Android API 30 x86_64 system image, native toolchains and the signing environment used by the Android build.

```bash
set -eu
umask 077
export CARGO_NET_OFFLINE=true
work=$(mktemp -d)
tests/asterinas/locked-broker.sh "$work/build"
tests/asterinas/locked-hub.sh "$work/hub"
tests/asterinas/candidate.sh "$ARTIFACTS" "$work/build" "$work/candidate"
export GPU_READER_WIRE_DIR="$PWD/reader-android"
export GPU_READER_TARGET_DIR="$work/target"
export GPU_READER_MINT="$GPU_READER_TARGET_DIR/release/mint"
CARGO_TARGET_DIR="$GPU_READER_TARGET_DIR" cargo build --locked --release \
  --manifest-path reader-android/Cargo.toml --bin mint --bin reader-proof
python3 -B integration/wifi-nat.py --self-check
for mode in wifi routed6; do
  python3 -B tests/asterinas/wifi_kit.py "$work/kit-$mode" "$work/build" \
    "$GPU_READER_MINT" "$GOLDEN_JSON" "$READER_PROJECT/mint-reader-apk.sh"
  tests/asterinas/live-net.sh "$work/candidate" "$work/build" \
    "$work/hub/reader-hub" "$work/run-$mode" --android-lab \
    "$SNAPSHOT" "$MANIFEST_SHA256" "$work/kit-$mode" "$EMULATOR_SDK" "$mode"
done
```

`ARTIFACTS` is the existing hardening artifact root. `READER_PROJECT` is the native Rust GPU Reader Android project. `GOLDEN_JSON` is the 13-response reference from the released Reader API. `SNAPSHOT` is the matching read-only corpus directory. Supply its independently pinned `MANIFEST_SHA256`. `EMULATOR_SDK` contains the emulator, system image and platform tools. Keep the signing key and SDK outside the disposable directory.

See [Wi-Fi and NAT model](wifi-nat.md) for the firewall controls. The lab uses real Tor and a signed APK on a fresh emulator with Wi-Fi as its default network and cellular disabled. It boots the pinned Asterinas broker in Firecracker. The separate Rust hub runs on Linux using the pinned Reader snapshot. It is a test of the application protocol and network behavior. It does not boot the Hermit kernel or send the simulated UDP flows through a residential gateway.

The result files show positive and negative cases. The negative cases pass only if the signed rendezvous succeeds, no data is forwarded, the direct handshake times out, and the sealed lease remains byte-identical. Successful reconnects must make four fresh requests through JNI. Cache-only reads are checked separately after stopping both servers and taking the emulator offline. The routed IPv6 test additionally requires a dropped first packet and traffic in each direction in the namespace's own firewall counters.

## Compare reading over WireGuard and a restricted onion

The Wi-Fi run includes a timed IPv4 case with a 30 ms delay on each leg of the emulated link. It uses the signed app's uncached JNI reads, HTTP over WireGuard and a live read-only hub. The separate `arti-text` run uses a fresh emulator and an Android Arti executable with the same pinned Arti libraries. Its disposable Linux service accepts a single restricted onion stream, with only ten fixed responses extracted from the pinned snapshot. This measures actual Tor transfer time independent of hub processing. It does not add an onion data path to the APK.

Run these commands after the Wi-Fi test, from the same shell. Set `ANDROID_NDK_HOME` and ensure the fixture extractor can access the pinned snapshot and API reference as described in [the text benchmark](tor-text-bench/README.md).

```bash
tests/asterinas/arti-kit.sh "$work/kit-text" "$MANIFEST_SHA256"
tests/asterinas/live-net.sh "$work/candidate" "$work/build" \
  "$work/hub/reader-hub" "$work/run-text" --android-lab \
  "$SNAPSHOT" "$MANIFEST_SHA256" "$work/kit-text" "$EMULATOR_SDK" arti-text
python3 -B tests/asterinas/compare_transports.py "$work/run-wifi" "$work/run-text"
```

Both runs fetch four responses for warmup, eight more sets of four for measurement, then the catalog root and five pages. The comparison checks the snapshot, order, sizes and SHA-256 digests of all 42 responses. Tor timings use one persistent, length-framed stream. WireGuard timings include the actual app's per-request work. These are observations from different test conditions. Neither run measures a real cellular UDP path. The lab requires a final byte-count receipt over the same Tor stream and checks the full private transcript before reporting success. Keep all lab outputs private and destroy disposable APKs, state disks and credentials after extracting aggregate results.
