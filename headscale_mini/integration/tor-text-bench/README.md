# Reader text over a temporary Tor onion service

`bench.py` runs a local, test-only HTTP endpoint through a fresh Tor v3 onion
service and a separate fresh Tor client. Both Tor data directories, the hidden
service key, its hostname, and logs live in a private temporary directory that
is removed when the run ends. The HTTP server is bound to loopback; the client
uses only Tor SOCKS with remote hostname resolution. A fresh 256-bit bearer
token is generated in memory and required before the endpoint serves any
response. No production Tor config, Reader service, route, firewall, or release
artifact is changed.

The benchmark reads selected responses from the existing verified Reader API
snapshot with the adjacent `reader-snapshot` library. It checks the small text
and catalog-root bodies against `linux-golden-v2.json`. It then follows the
five catalog IDs from that root and checks each transferred body against its
locally extracted, manifest-verified response. Only status, target, byte
counts, hashes, timing summaries, and resource measurements are written to
`results.json`; response bodies and temporary onion identifiers are not saved.
The runner caps warm samples at 12 per route, one body at 12 MB, the one-pass
catalog at 4.1 MB, the complete planned HTTP body transfer at 5 MB, and
bootstrap/descriptor waits at 6/4 minutes. It checks available memory and `/tmp`
space before starting Tor. It does not contact any exit node.

The first request measures a new onion connection after cold Tor bootstrap.
Small text, related-text, and word-pair routes then receive repeated requests
over that same HTTP connection for warm p50/p95. After those samples, the root
catalog and its five page chunks are fetched sequentially exactly once over the
reused connection. Payload sizes count HTTP response bodies, not Tor cell or
link-layer overhead. This is a transport probe, not an end-to-end Android app
or DERP comparison.

Build the body extractor into the existing target cache, without changing the
main project manifests or lockfiles:

```sh
CARGO_TARGET_DIR="$PWD/reader-hermit-pilot/target/hermit-reader-integration/cargo" \
  cargo build --offline --manifest-path headscale_mini/integration/tor-text-bench/Cargo.toml
python3 headscale_mini/integration/tor-text-bench/bench.py
```

## Android Arti comparison

Run the second benchmark with the same `live-net.sh` namespace used for the
[APK gate](../UDP-RENDEZVOUS.md). The service example and the Android native
example use the pinned Arti crates. The service generates one ephemeral
restricted-discovery key. The runner transfers it to the disposable emulator
over the isolated ADB server. Permission checks stay enabled. The service
accepts a single connection carrying a fixed sequence of 42 single-byte
requests. Each reply contains a four-byte big-endian length and one exact
Reader response body. After saving all 42 bodies, the client sends a final
`0xff` acknowledgement. The service returns the total framed byte count as
a big-endian u64. The Android side compares it to the saved transcript size.
The runner keeps the service alive through that exchange and verifies the
server's count again before checking each saved byte. This tests the
transport without installing an HTTP
proxy, changing the shipping APK, or giving the production broker a data route.

Set `ANDROID_NDK_HOME` to the NDK root and optionally set `BROKER_TARGET_DIR`
and `GPU_READER_TARGET_DIR` to existing local Cargo build caches. Use a new
private directory for the fixtures and a different new one for the output.

```bash
tests/asterinas/arti-kit.sh "$work/arti-kit" "$MANIFEST_SHA256"
tests/asterinas/live-net.sh "$work/candidate" "$work/build" \
  "$work/hub/reader-hub" "$work/arti-run" --android-lab \
  "$SNAPSHOT" "$MANIFEST_SHA256" "$work/arti-kit" "$EMULATOR_SDK" arti-text
```

The common wrapper requires the three existing build paths for isolation.
In this mode it starts only the fresh Wi-Fi emulator and a separate test
onion service. The service runs on Linux. The Asterinas control-plane VM
and WireGuard hub participate in the separate `wifi` and `routed6` runs.

The Android program reports cumulative times for bootstrap, connection and
first read. Per-request measurement starts immediately before writing the
request and ends on receipt of the complete body. After four warm-ups, the
runner times eight rounds of four passage and commentary requests, followed
by one sequential catalog download. The runner checks all 42 bodies byte
for byte against the fixture, including all five catalog page hashes. The
service and emulator use temporary identities and the guest transcript is
discarded. Only timings, counts, hashes and sanitized events remain. Live
Tor results vary by circuit and time. Use fresh private directories to repeat.
