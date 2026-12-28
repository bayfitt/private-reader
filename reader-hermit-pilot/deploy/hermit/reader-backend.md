# Hermit Reader backend

The default `reader-hermit-full` package builds one x86-64 Hermit guest with
the `headscale_mini` broker, browser HTTP service, in-process PDF renderer,
direct WireGuard, Arti, Nostr and optional DERP code. `reader-hermit-http` is
the HTTP-only compatibility binary. Both are built on Debian with the
repository's locked Nix inputs, pinned Rust nightly, and pinned Hermit kernel.
Browser HTTPS currently comes
from Tailscale Serve on Debian; the guest's browser listener is HTTP. This
guide builds an artifact; it does not deploy it or cut traffic over from
Asterinas.

## Build on Debian

From the repository root, build the full-network image. `--no-link` avoids
creating a `result` symlink inside the checkout; Nix prints the immutable
artifact path on success.

```sh
nix build --no-link --print-out-paths path:.#reader-hermit-full
```

To build the compatibility image instead:

```sh
nix build --no-link --print-out-paths path:.#reader-hermit-http
```

The image source is assembled from the checked-in source fileset and lockfiles.
The Hermit kernel revision and Rust toolchain archive hashes are pinned in
`default.nix` and `toolchain.nix`. The full build compiles Arti with in-memory
redb storage; the snapshot exporter and operator database run on Debian with
Turso. Keep site keys, user library data, state disks and signing files outside
the checkout.

## Package the browser reader into a snapshot

The PWA source lives in `web/private-reader`. It is served from the immutable
Reader snapshot, so building the Hermit ELF alone does not update the browser
app. On Debian, run the snapshot exporter with a private, operator-managed
asset directory containing `library-pins.json` and `library/` metadata. Do not
use a public source checkout as that private data directory. The exporter opens
the local Turso SQLite database read-only and writes a new snapshot directory.

```sh
export PRIVATE_READER_ASSETS_ROOT=/srv/reader/private/assets
export PRIVATE_READER_WEB_ROOT="$PWD/web/private-reader"
cargo run --locked \
  --manifest-path reader-hermit-pilot/reader-snapshot/exporter/Cargo.toml \
  -- /srv/reader/private/reader.db /srv/reader/snapshots/reader-candidate
unset PRIVATE_READER_ASSETS_ROOT PRIVATE_READER_WEB_ROOT
```

Use paths for your deployment and a new output directory. Treat the exported
snapshot as private Reader data: it contains the library pin manifest and
metadata as well as the PWA shell. Mount that snapshot read-only for the
isolated guest smoke. The source assets supplied to the exporter are not copied
into the Hermit ELF.

## Smoke scope and remaining gates

The disposable test harness is at `headscale_mini/tests/hermit_e2e/run.py`.
Run its harness safety tests from the test directory:

```sh
cd headscale_mini/tests/hermit_e2e
python3 -B -m unittest -v test_run.py
```

The isolated guest smoke requires a pinned read-only Reader snapshot, fresh
throwaway lab identities, the built full-network guest, a host admin binary
with `arti-probe`, a mint binary, and Uhyve. It runs in a private network
namespace without a default route. It refuses to overwrite an existing result
directory. Review the flags first:

```sh
python3 run.py --help
```

Set these variables to the exact disposable test inputs, then run from the
test directory. `RESULT_DIR` must be new and outside the repository.

```sh
: "${GUEST:?set to the built reader-hermit-full ELF}"
: "${ADMIN:?set to the host headscale_mini binary with arti-probe}"
: "${MINT:?set to the host reader-android mint binary}"
: "${UHYVE:?set to the Uhyve executable}"
: "${SNAPSHOT:?set to a read-only pinned Reader snapshot}"
: "${MANIFEST_SHA256:?set to the pinned snapshot manifest SHA-256}"
: "${RESULT_DIR:?set to a new private result directory outside the checkout}"
python3 run.py \
  --guest "$GUEST" \
  --runner ../../../reader-hermit-pilot/deploy/uhyve/run.sh \
  --admin "$ADMIN" \
  --mint "$MINT" \
  --uhyve "$UHYVE" \
  --snapshot "$SNAPSHOT" \
  --manifest-sha256 "$MANIFEST_SHA256" \
  --result-dir "$RESULT_DIR" \
  --ack-lab I_CONFIRM_DISPOSABLE_ISOLATED_LAB
```

The HTTP smoke exercises guest boot, the PWA shell, session exchange, browser
invite replay rejection, authenticated pinned-library reads and anonymous
print-route rejection. It does not prove secure-cookie behavior in a real
browser, guest seccomp, Android enrollment/invite replay/revocation, restart
durability, WireGuard IPv4/IPv6, Nostr recovery, DERP, Tor, uncached passage
parity, PDF layout parity, fault recovery, Android emulator behavior, physical
ARM64 behavior or performance. A smoke pass is not production acceptance;
record results against the exact guest hash and snapshot manifest hash.

The current PWA print action opens the browser's print dialog. The server-side
`/api/print/v1/render` route is authenticated, but its request does not carry
the PWA's selected commentary. Do not claim the server PDF path preserves
page-bottom commentary until the request and layout contract is versioned and
verified end to end. The browser print layout keeps commentary at the page
bottom and hides controls through print styles.

## Rehearsal and production cutover status

The `asterinas` Cargo feature remains an alias for `full-network` for existing
hosted launch workflows. This package does not change the running Asterinas
service, its database, its relay routes, or its traffic. Keep the existing
endpoint live while the Hermit image is tested in a separate disposable lab.
The isolated smoke above is a lab rehearsal. It does not switch the deployed
service or establish production readiness. The image build by itself is not a
production deployment.

On 2026-12-28, a separate v12 candidate route was exercised over tailnet-only
HTTPS with the exact candidate guest and pinned snapshot. PWA assets returned
200; anonymous print rendering returned 401; an authenticated session read the
pinned catalog and Genesis 1:1. A secure session cookie remained valid
across an explicit Uhyve guest process restart using root-owned disposable
`/tmp` state, and replaying the one-use invite after restart returned 401. This
proves process-restart behavior for that disposable state only. It does not
prove host-reboot durability, restore from backup, production state transfer,
real browser print output, or Android phone behavior. Private host names and
addresses are intentionally omitted.

Tailscale Serve supplies the current tailnet HTTPS front end outside the guest.
Moving TLS termination into Hermit would need a separate implementation and
guest certificate/key lifecycle; that behavior is not supplied by this image.

No production cutover procedure is currently provided. Keep Asterinas serving
production and do not change the tailnet route until the following artifacts
exist, are reviewed, and have been exercised in a disposable rehearsal:

| Required before a route change | Evidence the operator must provide | Current status |
| --- | --- | --- |
| Full acceptance results | Results for every gate listed above, tied to the exact guest hash and snapshot manifest hash, including real-browser secure-cookie behavior, Android enrollment and revocation, restart durability, IPv4/IPv6 WireGuard, Nostr/DERP/Tor recovery, PDF layout parity, fault recovery, and performance. | The v12 HTTPS lab checked authenticated session recovery across a guest process restart. Real-browser PDF output, phone installation, host reboot, production state transfer, transport failover, fault recovery, and performance remain unverified. |
| Host and HTTPS topology | Reviewed host addresses and ports, TAP/gateway/firewall setup, the guest HTTP upstream, and the exact Tailscale Serve mapping and health check. | The repository contains uninstalled isolated systemd unit candidates, and a separate v12 tailnet-only HTTPS lab route has been exercised. No target-host environment, production route mapping, or reviewed route-switch/rollback command is included. |
| State and identity migration | An inventory of durable broker state, Arti identity, operator database and vault, pending operations, and snapshot inputs; a write-freeze procedure; a hashed backup; and a successful restore/import rehearsal with one writer. | No Hermit production state-transfer procedure or verified restore evidence is supplied. Do not share live state or service identities between guests. |
| Host lifecycle and recovery | Reviewed service supervision, permissions, resource limits, restart and health policy, logs, disk capacity, backup cadence, and an operator-tested recovery path. | `deploy/uhyve/run.sh` is a foreground launcher that requires an existing TAP and KVM. An earlier systemd candidate was rehearsed with v11; the current units pass static verification and the setup helper passes an isolated no-default-route check. The v12 session restart check used a transient unit and disposable state, not these current units. No v12 host-reboot, durable-volume restore, or production supervisor rehearsal has been completed. |
| Rollback and credential reconciliation | A rehearsed route rollback and a process for reconciling every invitation, spent serial, revocation, enrollment, and route update accepted after the backup point. | No rollback sequence is documented. Restoring stale registry state can revive spent credentials; see [operator recovery guidance](../../../docs/operator.md#operations-and-recovery). |

This table is a list of blockers, not an executable migration procedure. Do not
infer missing host addresses, keys, state paths, ports, commands, or firewall
rules from the lab defaults. Record the target-specific values and prove the
single-writer and rollback behavior before proposing a production route change.
