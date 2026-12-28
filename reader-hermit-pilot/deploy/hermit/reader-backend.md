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

When only the browser shell changes and the pinned library data should stay
exactly as-is, use the shell-only refresh mode instead. It replaces the
allowlisted `/reader/*` files, verifies that all other snapshot objects and
maps are preserved, and does not need the private assets directory:

```sh
export PRIVATE_READER_WEB_ROOT="$PWD/web/private-reader"
cargo run --locked \
  --manifest-path reader-hermit-pilot/reader-snapshot/exporter/Cargo.toml \
  -- --refresh-pwa-shell-snapshot \
  /srv/reader/snapshots/reader-current \
  /srv/reader/snapshots/reader-shell-candidate
unset PRIVATE_READER_WEB_ROOT
sha256sum /srv/reader/snapshots/reader-shell-candidate/manifest.bin
```

Use a new output directory; the refresh never overwrites its source. When a
shell release changes `sw.js`, increment its cache name so installed browsers
download the refreshed static assets.

For the separate systemd canary, keep the existing snapshot and manifest hash
as the rollback pair. Update only `READER_HERMIT_PILOT_SNAPSHOT_DIR` and
`READER_HERMIT_PILOT_MANIFEST_SHA256` in the host-only
`/etc/reader-hermit-pilot/reader-hermit-pilot.env` file, then restart
`reader-hermit-pilot-guest.service`. Do not change the Tailscale Serve mapping
or the v9 root and `:28443` routes. If the canary `:29443` route returns 502
after the guest restart, restart only `reader-hermit-pilot-proxy.service` so
its Unix socket is recreated. Verify `/reader/` is 200, the served `app.js`
and `sw.js` hashes match the checkout, and unauthenticated session and print
requests return 401. To roll back, restore the saved pilot environment file
and restart the guest; restart the proxy only if the canary route returns 502.
Keep the previous snapshot until the canary check is complete.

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

On 2026-12-28, the pinned v12 guest and snapshot were exercised under the
published systemd pilot units with root-owned disposable `/tmp` state. The
guest ran in an isolated namespace with no default route; the systemd proxy
served the PWA through tailnet-only HTTPS. `/reader/` returned 200, anonymous
print rendering returned 401, and after a systemd guest restart the HTTPS route
returned 200 again. The existing v9 root and `:28443` routes remained on v9 and
returned 200. This verifies the unit and route behavior for a guest-process
restart with disposable state only. It does not prove host-reboot durability,
restore from backup, production state transfer, an authenticated PDF response,
real browser print output, or Android phone behavior. A separate earlier manual
HTTPS/API session-restart check is recorded in private working notes but has no
structured receipt and is not accepted as a release gate. Private host names
and addresses are intentionally omitted.

On 2026-12-29, a shell-only refresh of the isolated v12 pilot snapshot replaced
the PWA shell while preserving every other snapshot object and map. The guest
loaded the new manifest pin. After restarting the proxy to recreate its Unix
socket, `:29443/reader/` returned 200 and the served `app.js` and `sw.js` hashes
matched this checkout. Anonymous session and PDF requests returned 401. The
v9 root and `:28443` routes remained available and returned 200. This canary
still does not verify an authenticated reader session, real print preview or
PDF output, phone installation, host reboot, or production state migration.

Tailscale Serve supplies the current tailnet HTTPS front end outside the guest.
Moving TLS termination into Hermit would need a separate implementation and
guest certificate/key lifecycle; that behavior is not supplied by this image.

No production cutover procedure is currently provided. Keep Asterinas serving
production and do not change the tailnet route until the following artifacts
exist, are reviewed, and have been exercised in a disposable rehearsal:

| Required before a route change | Evidence the operator must provide | Current status |
| --- | --- | --- |
| Full acceptance results | Results for every gate listed above, tied to the exact guest hash and snapshot manifest hash, including real-browser secure-cookie behavior, Android enrollment and revocation, restart durability, IPv4/IPv6 WireGuard, Nostr/DERP/Tor recovery, PDF layout parity, fault recovery, and performance. | The v12 systemd pilot returned `/reader/` 200 before and after a guest restart and rejected anonymous PDF requests with 401. Authenticated server-side PDF output, real browser print output, phone installation, host reboot, production state transfer, transport failover, fault recovery, and performance remain unverified. |
| Host and HTTPS topology | Reviewed host addresses and ports, TAP/gateway/firewall setup, the guest HTTP upstream, and the exact Tailscale Serve mapping and health check. | The systemd pilot units ran v12 behind a Unix-socket proxy on a tailnet-only test route. The source repository has no host environment file or production route mapping; a reviewed production route switch and rollback are still missing. |
| State and identity migration | An inventory of durable broker state, Arti identity, operator database and vault, pending operations, and snapshot inputs; a write-freeze procedure; a hashed backup; and a successful restore/import rehearsal with one writer. | No Hermit production state-transfer procedure or verified restore evidence is supplied. Do not share live state or service identities between guests. |
| Host lifecycle and recovery | Reviewed service supervision, permissions, resource limits, restart and health policy, logs, disk capacity, backup cadence, and an operator-tested recovery path. | The current systemd units ran the v12 guest and proxy and served `/reader/` after a guest restart using disposable `/tmp` state. They are not enabled at boot. No host-reboot, durable-volume restore, or production supervisor recovery has been completed. |
| Rollback and credential reconciliation | A rehearsed route rollback and a process for reconciling every invitation, spent serial, revocation, enrollment, and route update accepted after the backup point. | No rollback sequence is documented. Restoring stale registry state can revive spent credentials; see [operator recovery guidance](../../../docs/operator.md#operations-and-recovery). |

This table is a list of blockers, not an executable migration procedure. Do not
infer missing host addresses, keys, state paths, ports, commands, or firewall
rules from the lab defaults. Record the target-specific values and prove the
single-writer and rollback behavior before proposing a production route change.
