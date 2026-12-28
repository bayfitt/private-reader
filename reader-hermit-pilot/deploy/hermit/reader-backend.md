# Hermit Reader backend

The default `reader-hermit-full` package builds one x86-64 Hermit guest with
the `headscale_mini` broker, browser HTTP service, in-process PDF renderer,
direct WireGuard, Arti, Nostr and optional DERP code. `reader-hermit-http` is
the HTTP-only compatibility binary. Both are built on Debian with the
repository's locked Nix inputs, pinned Rust nightly, and pinned Hermit kernel.
Browser HTTPS currently comes
from Tailscale Serve on Debian; the guest's browser listener is HTTP. This
guide builds an artifact; it does not deploy it or change the current
production route.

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

The PWA shell allowlist is compiled into the Hermit guest. A shell snapshot can
only serve paths allowed by that guest. When a release adds an allowlisted
route, such as `/reader/layout-wasm/reader_layout_wasm.wasm`, build a matching
`reader-hermit-full` guest and pair it with the refreshed snapshot. Keep the
previous guest, snapshot, and manifest hash together as the rollback set; do
not deploy the new snapshot by itself.

For the separate systemd canary, keep the existing snapshot and manifest hash
as the rollback pair. Update `READER_HERMIT_PILOT_SNAPSHOT_DIR` and
`READER_HERMIT_PILOT_MANIFEST_SHA256` in the host-only
`/etc/reader-hermit-pilot/reader-hermit-pilot.env` file. When the guest binary
changes, update `READER_HERMIT_PILOT_GUEST` in the same edit. Then restart
`reader-hermit-pilot-guest.service`. Do not change the Tailscale Serve mapping
or the v9 root and `:28443` routes. The Uhyve runner rejects a mapped snapshot
tree with any write permission bits. Before pointing a unit at a new candidate,
make the entire candidate non-writable or use a read-only mount, and verify
`find /path/to/candidate -perm /0222 -print -quit` produces no output. Never
change the retained rollback snapshot in place. If the canary `:29443` route
returns 502 after a guest restart, inspect the guest and proxy unit states and
journal first. The proxy has a `Requires=` dependency on the guest, so
restarting the proxy can also start or restart the guest; it is not an isolated
socket-only recovery. Fix the underlying guest startup error, then restart the
appropriate unit or target. Verify `/reader/` is 200, the served `app.js`
and `sw.js` hashes match the checkout, and unauthenticated session and print
requests return 401. To roll back, restore the saved pilot environment file
and restart the guest. Keep the previous snapshot until the canary check is
complete.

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
invite replay rejection, authenticated pinned-library reads, anonymous
print-route rejection, and a second guest boot with the same disposable state
and browser session. After restart it checks session status and authenticated
catalog, PWA library, and passage reads. Adding `--browser-secure-cookie` runs
an opt-in Chrome probe against synthetic state. The probe checks a secure
browser context, session exchange, an authenticated follow-up request carrying
the cookie, and that JavaScript cannot read the `HttpOnly` cookie. Chrome runs
with a fresh, unprivileged profile; its disposable loopback HTTPS proxy uses a
test certificate accepted only by that profile. This does not verify the live
Tailscale certificate chain or the actual PWA screen's authenticated read and
print flow. Neither mode proves host reboot or volume restore, guest seccomp,
Android enrollment/invite replay/revocation, WireGuard IPv4/IPv6, Nostr
recovery, DERP, Tor, uncached passage parity, PDF layout parity, fault
recovery, physical ARM64 behavior or performance. A smoke pass is not
production acceptance; record results against the exact guest hash and
snapshot manifest hash.

The current PWA print action opens the browser's print dialog. The server-side
`/api/print/v1/render` route is authenticated, but its request does not carry
the PWA's selected commentary. Do not claim the server PDF path preserves
page-bottom commentary until the request and layout contract is versioned and
verified end to end. The browser print layout keeps commentary at the page
bottom and hides controls through print styles.

## Rehearsal and production cutover status

The `asterinas` Cargo feature remains an alias for `full-network` for existing
hosted launch workflows. This package does not change any running Asterinas
service, database, relay route, or traffic. Keep the established production
endpoint live while the Hermit image is tested in a separate disposable lab.
The isolated smoke above is a lab rehearsal. It does not switch the deployed
service or establish production readiness. The image build by itself is not a
production deployment. The gated, Tailscale-only maintenance-window and
rollback sequence is in the [Hermit cutover runbook](../../../docs/hermit-cutover-runbook.md);
it is a review draft, not approval to change the live route.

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

On 2026-12-28, the v13 pilot snapshot was refreshed to v14 with the exact 15
allowlisted PWA shell objects. Export verification preserved every backend map
and row count across 3,782 shards. The v14 manifest SHA-256 is
`bd63f98c0dc1ceda38c9ddd279eb3551a463816fd0e414e074f44a8d48f01259`; the v13
snapshot remains available for rollback. The guest restarted with v14 and
`/reader/` returned 200 over certificate-verified HTTPS. The served HTML and
JavaScript hashes matched the published PWA source, and the service worker
reported `private-reader-shell-v14-hebrew-print-parity`. Anonymous session and
PDF requests returned 401. The existing v9 root and `:28443` route remained
available; `:28443` returned its existing redirect. This still does not verify
an authenticated reader session, real print preview or PDF output, phone
installation, host reboot, or production state migration.

Also on 2026-12-28, the isolated HTTP smoke ran against the v14 snapshot with
synthetic state in a private network namespace with no default route. Three of
the harness's 20 acceptance gates passed: the browser session HTTP contract,
invite replay rejection, and authenticated pinned-library reads. The harness
reported 17 gates still unrun. The guest and Uhyve SHA-256 values were
`e267d269270daf2864e0ff599f21b5485c0cf50f19f174c6735fae44b011e8f5` and
`799b322e456d9eb929e34eabe392b228db0a4f51b4afce0f4713fa9c95e700ec`,
respectively. This evidence does not establish real-browser cookie behavior,
server-side PDF output, phone installation, or production acceptance.

On 2026-12-29, the same isolated v14 guest and snapshot were exercised with
the opt-in Chrome secure-cookie probe and synthetic state in a private network
namespace with no default route. Four of 20 acceptance gates passed: the
browser session HTTP contract, invite replay rejection, authenticated
pinned-library reads, and browser secure-cookie behavior. The browser verified
that the session cookie was stored and sent on a follow-up authenticated GET
while remaining hidden from page JavaScript. The disposable test profile
accepted the probe's loopback test certificate, so this does not validate the
live Tailscale certificate chain, the live PWA's authenticated screens, or
print output. The private receipt records the exact guest and Uhyve hashes;
the remaining 16 gates are still open.

The same day, the isolated Chrome run was extended to reboot the guest process
using the same fresh synthetic state directory and the original browser
cookie. The second boot returned session status `204` and served the pinned
catalog, PWA library JavaScript, and Genesis 1:1 passage with authenticated
`200` responses. Five of 20 acceptance gates passed: session HTTP contract,
invite replay rejection, authenticated pinned-library reads, browser
Secure/HttpOnly cookie behavior, and guest-process restart recovery. The
private receipt confirms the exact v14 guest, Uhyve, and snapshot hashes; 15
gates remain unrun. This verifies guest-process restart with synthetic state,
not host reboot, volume restore, or recovery of production identity state.

The Reader PWA was installed and launched from its home-screen icon in a
separate Android 16 emulator using the anonymous tailnet route. This verifies
the install and standalone launch path only. Authenticated library reading,
printing from the emulator, and installation on a physical phone remain
unverified.

The pilot's root-owned mode-0700 state is on the encrypted Netac volume. The
`reader-hermit-pilot.target` is enabled under `srv-netac.mount`; starting it
with the mount active left the target and all three pilot units active and the
tailnet route healthy. Static unit verification included the generated mount
unit. No host reboot or durable-volume restore was performed. Netac has no
configured key file, so an operator must unlock it before the mount and pilot
can start after reboot.

## Current Tailscale pilot status (2026-12-28)

The separate tailnet-only `:29443` route now serves the v19 PWA shell. Its
snapshot manifest SHA-256 is
`2c1f260c5b24cf20e7832b8222b7df3ee59f8a8f6f5cbe9dd67b473ee86bb71a`; the
retained v18 rollback manifest is
`382e1b4fc72ec48b243a6decc1476c347f870d7ebe9472ef8d3f47bc6f3c1c3b`. The
shell-only exporter verified all 3,783 shards, preserved the backend maps and
non-shell object rows, and replaced exactly the 16 allowlisted PWA shell
objects. The candidate tree is non-writable as required by Uhyve. Certificate-
verified HTTPS returned 200 for `/reader/`; live `app.js`, `styles.css`,
`sw.js`, and layout WASM hashes matched the v19 source at refresh time. The
deployed worker marker is `private-reader-shell-v19-menu-size`. The pilot
target, guest, and proxy are active. Tailscale Serve mappings and the existing
root and `:28443` routes were not changed. A private v18 environment rollback
copy remains available.

The v19 PWA fixture passed for Hebrew/transliteration pairing, English fitting,
responsive anchor preservation, print-control suppression, page-bottom
commentary with overflow continuation, line/column spacing persistence, and
appearance profile/color target behavior. The later source update at commit
`10f6805` adds full-viewport portrait/landscape reading checks and a service-
worker cache-ownership regression test. It is published on the public
production-candidate branch but is not deployed; the live `:29443` route still reports
`private-reader-shell-v19-menu-size`. The test stubs `window.print()` and
reports `pdfCreated: false`; real print-preview pagination and printer output
remain unverified. The exporter was built with Rust 1.99.1 and its locked test
suite passed all 15 tests. No PDF was created.

The five verified isolated backend gates were exercised with the v18 guest
and snapshot: browser session contract, invite replay rejection, authenticated
pinned-library reads, Secure/HttpOnly cookie behavior, and guest-process
restart recovery. The v19 shell snapshot has not had a new authenticated E2E
or physical-phone run. The OnePlus is offline from Debian and ADB has no
device. Full Android visual parity, including live colors and controls, remains
unverified on a handset.

## Remaining production gates

- Authenticate and read through the v19 canary from an Android browser; verify
  actual print preview, page breaks, and commentary placement without saving a
  PDF unless requested.
- Reconcile production broker, Arti, WireGuard, operator database/vault, and
  pending-operation state; rehearse an encrypted backup and restore with one
  writer and verify stale-credential handling.
- Rehearse host reboot, encrypted Netac unlock, mount recovery, and the
  production route rollback.
- Close the remaining backend E2E gates that apply to the selected rollout.
  For the Tailscale-only PWA rollout, keep WireGuard, Nostr, DERP, and Tor on
  the verified current production service; run their full transport matrix
  before moving those services.
- The server `/api/print/v1/render` request does not carry the PWA-selected
  commentary, so the server PDF endpoint does not yet prove the requested
  page-bottom commentary contract.

The current production endpoint and state owner are unverified. A read-only
runtime inventory on 2026-12-28 found active released Hermit bridge and Iroh
relay workloads alongside separate v9 and v19 PWA routes; this does not
establish whether an Asterinas deployment elsewhere still serves production.
Reconcile the authoritative route and writer before any cutover. The v19
Tailscale-only route is a separate canary, not a production cutover or public
endpoint. The cutover runbook remains a review draft until its operator-
supplied change record, state migration, recovery, rollback, and remaining
acceptance gates are complete.
