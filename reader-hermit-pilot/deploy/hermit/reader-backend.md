# Private Reader one-image Hermit backend

This is the target architecture and operator procedure for a parallel lab
candidate. The source tree has a `reader-hermit` entry point and the flake has
a `.#reader-hermit` build target for one `x86_64-unknown-hermit` ELF intended
to contain the Reader broker, Arti onion service, WireGuard hub, pinned
library API, and in-process PDF renderer. A successful full guest build and
Uhyve boot have not yet been recorded. Treat the candidate as unverified and
keep the existing Asterinas service live.

## Current evidence

| Area | Current evidence | Status |
| --- | --- | --- |
| Hermit upstream | `default.nix` pins [`700392168741ba982fa159f88c31c9916b71acb8`](https://github.com/hermit-os/kernel/commit/700392168741ba982fa159f88c31c9916b71acb8), verified against upstream `main` on 2026-12-25. Upstream `Cargo.toml` identifies it as `0.14.0`; the latest tagged release remains `v0.13.2`. The local DHCP and connected-UDP patches for merged PRs [#2896](https://github.com/hermit-os/kernel/pull/2896) and [#2895](https://github.com/hermit-os/kernel/pull/2895) were removed. The local UDP queue patch was also removed after confirming upstream already uses 64 receive slots and deliberately keeps four transmit slots. `secure-entropy.patch` remains because PR [#2894](https://github.com/hermit-os/kernel/pull/2894) is still open and proposes different fallback behavior. | Current-main pin and duplicate/stale-patch cleanup verified; later upstream movement requires another check. |
| One-image guest | `headscale_mini/src/bin/reader-hermit.rs` wires broker, onion, Nostr and direct hub entry points; the Nix target selects the Hermit binary. | Source is present; full kernel-plus-guest build and boot remain unverified. |
| Reader routes | Direct WireGuard and signed Nostr/DERP route source exists; Arti/Tor broker code is included in the guest entry path. | No live route-forcing E2E has passed. IPv4/IPv6, Nostr, DERP and Tor must each be tested against a disposable service. |
| PDF rendering | The hub has an authenticated render endpoint and Hermit-side renderer integration. | Source-level path only; guest packaging, bounded-memory behavior and rendered-page parity have not been verified in a booted VM. |
| Arti cache | Hermit selects the bounded in-memory redb directory-cache path; the onion keystore is separate persistent state. | Source and focused tests do not establish restart or descriptor behavior in a real guest. |
| Debian operator database | The operator uses embedded local Turso, with no remote database listener. Its focused Modal library tests passed 6/6 on 2026-12-21. | Focused store tests passed; full operator service and migration behavior still need end-to-end verification. |
| Snapshot exporter | The Rust exporter uses Turso and no longer depends on rusqlite. Its focused Modal tests passed 3/3 on 2026-12-21, including a generation-pinning consistency regression. | Focused tests passed; production export against the private corpus remains unverified. |
| VM, Android and cutover | No complete Hermit/Uhyve acceptance run, Android emulator route run, physical-phone run, benchmark comparison, or production cutover has passed. | Open gates. Asterinas remains the production service. |

These results describe different scopes. Passing source-level or focused
database tests does not establish that the complete VM boots, serves users,
survives faults, or is ready to replace Asterinas.

## Build

```sh
iets build --json .#reader-hermit
```

The guest accepts one public SHA-256 pin for the read-only snapshot manifest.
The Uhyve runner checks the snapshot files are read-only before mapping them
to `/root`, checks the private state directory is mode `0700`, and applies
`host=sync` to file-mapped state writes so completed host writes are flushed.
It holds `state/.uhyve.lock` for the guest's lifetime and rejects a second
runner using the same state directory.

## State layout

The state directory passed as `--state-dir` must contain:

```text
reader.slots                # 64 MiB two-slot recovery image
reader/
  config.json               # broker config; sync_bind is guest-IP:9000
  registry.postcard         # broker device and invite registry
  lease.key, update.key, ...
  arti/keystore/             # persistent restricted onion identity
  hub/
    wireguard.key
    hub-update.key
    hub-update.pub
    psk-root.key
    broker-update.pub
    stun.txt                 # optional comma-separated STUN IP:port values
    derp.url                 # optional HTTPS DERP server URL for the hub adapter
    routes.bin               # optional root-signed relay profile
    bootstrap.bin            # exact root-signed bootstrap bound to routes.bin
    bootstrap-root.pub       # raw 32-byte public pin used by the guest verifier
```

`sync_hub` in `reader/config.json` must be the guest's same private IPv4 on
port `51820`; `endpoint` is the public WireGuard address on port `51820`. The
hub uses `/state/reader/hub` for its identity and trusts signed peer updates
from the local broker. `broker-addr` from an Asterinas hub pairing is ignored
in one-image mode because the guest supplies the local broker address.
An optional `hub/routes.bin` is served only inside the authenticated WireGuard
API at `GET /api/private-reader/routes`. If `derp.url` is present, the hub
connects to that HTTPS relay using the dedicated `derp.key` identity. This key
must be distinct from the WireGuard, route-signing, and invite-root keys. The
hub forwards only opaque WireGuard datagrams for its current signed
membership. The route profile's DERP `peer` must match the public identity
derived from `derp.key`. The
Android client verifies the route
profile against its already pinned bootstrap root and epoch before installing
Nostr and DERP fallback hints. Keep this public profile separate from the
Nostr secret and sign it offline with the same root as the Reader bootstrap.
The reader-route-profile tool writes bootstrap.bin and bootstrap-root.pub
beside routes.bin; the private root seed remains on Debian. The Hermit guest
fails closed if a route profile lacks either verification file.

## Lab rehearsal state

Parallel verification must use disposable state and credentials. Give the
Hermit lab its own broker registry, invite-signing root, WireGuard key,
restricted Arti onion keystore, route-profile signing material, and private
state directory. Use test invitations and test device identities. Do not copy
the production `reader.slots`, `reader/` directory, onion keystore, WireGuard
private key, or invite/revocation registry into a parallel lab run. That would
create two writers for the same service identity and could expose live
credentials to the test network.

The command below imports an existing Asterinas state image. It is for a
controlled production cutover or offline recovery after the source guest has
stopped; it is not a lab bootstrap command.

## Production state transfer (cutover only)

Keep Asterinas serving production during the isolated Hermit rehearsal. Only
after the cutover gates below pass should operators transfer production state.
The transfer requires a single writer: first freeze invitation, revocation,
route-profile, and other registry mutations, then stop the Asterinas guest and
confirm its state disk is no longer mounted by a writer. Copy the last
committed `reader.slots` image into a fresh private destination, unpack it,
and retain the copied image for slot recovery:

```sh
umask 077
mkdir -m 700 /path/to/private-state-parent
headscale_mini unpack-raw /path/to/stopped-asterinas/reader.slots \
  /path/to/private-state-parent/hermit-production-state
install -m 600 /path/to/stopped-asterinas/reader.slots \
  /path/to/private-state-parent/hermit-production-state/reader.slots
chmod 700 /path/to/private-state-parent/hermit-production-state \
  /path/to/private-state-parent/hermit-production-state/reader
```

Verify the copy and directory permissions before boot. The state transfer
preserves the spent-invitation and revocation registry, broker and WireGuard
identities, and Arti onion identity. Do not start the copied state until the
Asterinas guest is confirmed stopped. The snapshot mounted at `/root` is
immutable and contains public catalog shards only. Runtime state and Tor's
keystore are below `/state/reader`; Arti's redb directory cache is in-memory
and is rebuilt after restart.

## Run in parallel

```sh
run-hermit-uhyve /path/to/reader-hermit \
  --storage-dir /path/to/readonly-reader-snapshot \
  --state-dir /path/to/hermit-lab-state \
  --manifest-sha256 "$READER_MANIFEST_SHA256" \
  --tap reader-hermit0 --ip 10.0.5.3 --prefix 24 --gateway 10.0.5.1
```

Use this invocation only with the disposable lab state described above during
parallel verification. Keep its TAP, address, firewall rules, onion identity,
and WireGuard identity separate from production. Expose UDP `51820` only on a
dedicated lab address and firewall rule. Tor and configured Nostr relays need
outbound TLS. Keep the invite console, APK files, Turso operator metadata, and
exporter on Debian. PDF requests authenticated through the Reader hub are
rendered in-process in the Hermit guest from the pinned catalog. Requests and
responses are size-bounded and each render gets a private mode-0700 temporary
workspace. One print worker processes one request at a time, with one additional
20 KiB request slot. The shared result channel holds one completed response; a
second response can be held by the worker while it waits for collection. The
maximum retained request/fetch/PDF payload accounting is therefore:

```text
32 MiB active render fetch budget
+ 2 * 20 KiB (active and queued request bodies)
+ 2 * 12,000,000 bytes (one result and one worker-held PDF)
= 57,595,392 bytes (about 54.9 MiB)
```

This bounds the counted input and response buffers. Parsed verses, shaped page
records, Krilla's page chunks, embedded font subsets, the immutable snapshot
cache, loaded fonts and allocator overhead add memory and must be measured in
the VM. The 32 MiB budget includes every catalog, index and passage response
read while preparing a render, with a 12 MiB maximum for one response. Krilla
checks its serialized chunk-size estimate plus 10 percent slack and 200 bytes
against the 12,000,000-byte PDF ceiling before allocating the final PDF buffer;
the remote renderer also rejects an actual returned vector above that ceiling.
The 90-second cancellation watchdog is cooperative: the renderer checks the
cancellation flag, but a client disconnect does not immediately stop a render.
The deadline starts after font initialization and bounded request parsing.

## Cutover and rollback

The lab rehearsal is not a production cutover. Do not switch public DNS or
disable Asterinas until the candidate has passed all required build and
end-to-end gates: signed snapshot verification; restored registry; stable
onion hostname and descriptor reachability; live enrollment, replay rejection,
and revocation; direct IPv4 and IPv6 WireGuard; Tor access; Nostr-assisted
endpoint recovery; optional DERP recovery; uncached catalog reads; and PDF
metadata and delivery. Reboot with the mapped durable state and verify that
the registry, WireGuard identity, and onion identity survive while the Arti
directory cache is rebuilt. Keep Nostr and DERP disabled for cutover until
their signed route profile and live relay paths have passed these checks.

Use this order for a production cutover:

1. Finish the isolated lab rehearsal with test-only identities and storage.
   Record the exact guest ELF, Uhyve runner, manifest pin, snapshot checksum,
   route profile, and test results. A source build or host unit tests alone do
   not satisfy the runtime gates.
2. Schedule a maintenance window and freeze invitation issuance, revocation,
   identity changes, and route-profile updates. Wait for pending operator
   actions to be resolved and the guest registry to report a confirmed
   checkpoint.
3. Stop the Asterinas guest and verify that its state disk has no remaining
   writer. Take a verified backup of the last committed state. Transfer that
   state with the production-state procedure above; keep the Asterinas VM
   stopped while the Hermit guest uses the production identity.
4. Start Hermit with the final production snapshot and transferred state.
   Verify its manifest pin, spent-invite and revocation records, onion
   hostname, WireGuard public key, and private operator access before routing
   users to it. Change the public endpoint or DNS only after those checks pass.
5. Resume invitation and revocation operations and watch signed hub
   confirmations, Tor publication, direct/relay diagnostics, and PDF results.

For rollback, first freeze new invitations, revocations, and route updates.
Stop the Hermit guest and confirm it has released the production state and
identity before starting Asterinas. Preserve the latest Hermit state and
operator event history. Reconcile every invitation, spent serial, revocation,
device enrollment, and route-profile change made since cutover into the
Asterinas state before reopening enrollment. Never restore an older registry
without that reconciliation: it can make a spent invitation valid again or
restore a revoked device. If the event history cannot be reconciled, keep
enrollment frozen and use a reviewed state-recovery procedure rather than
starting either guest from an unverified backup.

The current repository has not yet recorded a successful one-image guest
build and full Hermit/Uhyve acceptance run. This guide describes the intended
gates and operator sequence; it is not evidence that cutover is ready.
