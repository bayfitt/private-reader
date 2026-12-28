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
hosted launch workflows. This package does not change the running Asterinas
service, its database, its relay routes, or its traffic. Keep the existing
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

The current v15 pilot snapshot has manifest SHA-256
`5890b9778e4a0316fff5557e7a31bb166831aef1d4563e49eaafad11413be725`. The
separate tailnet-only `:29443` route returned `/reader/` and `/reader/sw.js`
with HTTP 200 and certificate verification enabled; the service worker reports
`private-reader-shell-v15-print-controls-parity`. The v14 pilot and its five
of 20 isolated acceptance gates described above are historical evidence, not
v15 acceptance results. The v15 route check does not verify an authenticated
PWA session or print dialog/PDF output.

On 2026-12-28, `python3 -B tests/pwa_reader_print_reflow.py` passed the v15
synthetic PWA fixture for Hebrew/transliteration row pairing, English row
fitting, hidden print controls, commentary page-bottom placement and overflow
continuation, and Android-matched print setting bounds. It stubs
`window.print` and reports `pdfCreated: false`. A live browser check confirmed
the HTTPS root redirects to `/reader/`; the shell currently shows its
invitation screen. Authenticated reading, the browser print dialog, a saved
PDF, and physical-phone printing remain unverified.

The deployed v15 pilot proxy keeps its Unix-socket listener in the host network
namespace, and Tailscale Serve maps the tailnet route to that socket.
`systemd-socket-activate` starts `ip netns exec reader-hermit-pilot
systemd-socket-proxyd` for the upstream connection to the guest's HTTP port
8081; only this upstream proxy enters the isolated guest namespace. This
topology is verified for the pilot route, not for a production deployment.

Tailscale Serve supplies the current tailnet HTTPS front end outside the guest.
Moving TLS termination into Hermit would need a separate implementation and
guest certificate/key lifecycle; that behavior is not supplied by this image.

The [Tailscale-only cutover runbook](../../../docs/hermit-cutover-runbook.md)
is a review draft, not a verified production procedure. Keep Asterinas serving
its existing production traffic. The v15 `:29443` HTTPS route is a separate
tailnet pilot, not a production cutover. Do not expose a public route until the
following artifacts exist, are reviewed, and have been exercised in a
disposable rehearsal:

| Required before a route change | Evidence the operator must provide | Current status |
| --- | --- | --- |
| Full acceptance results | Results for every gate listed above, tied to the exact guest hash and snapshot manifest hash, including Android enrollment and revocation, host reboot and restore, IPv4/IPv6 WireGuard, Nostr/DERP/Tor recovery, PDF layout parity, fault recovery, and performance. | Five of 20 isolated gates passed against v14, including the opt-in Chrome Secure/HttpOnly cookie probe and synthetic guest-process restart with the same browser session; 15 gates remain unrun. The v15 synthetic PWA print fixture passes pairing, fit, footer, controls, and print-setting checks, but stubs `window.print` and creates no PDF. The live shell currently presents an invitation screen, so authenticated PWA reading and actual print output remain unverified. The opt-in probe used loopback TLS and does not verify the live PWA's authenticated screens. Emulator install and standalone launch passed, while physical-phone use, host reboot, volume restore, transport failover, fault recovery, and performance remain unverified. |
| Host and HTTPS topology | Reviewed host addresses and ports, TAP/gateway/firewall setup, the guest HTTP upstream, and the exact Tailscale Serve mapping and health check. | The separate tailnet-only `:29443` v15 pilot route returned 200 for `/reader/` and `/reader/sw.js` with certificate verification; the worker marker is `private-reader-shell-v15-print-controls-parity`. The host-side Unix-socket listener is visible to `tailscaled`; only the upstream proxy enters the isolated guest network namespace. The v9 `:28443` route remained available. Host-specific mapping values are kept outside this public repository; no public route is configured. |
| State and identity migration | An inventory of durable broker state, Arti identity, operator database and vault, pending operations, and snapshot inputs; a write-freeze procedure; a hashed backup; and a successful restore/import rehearsal with one writer. | Pilot state is root-owned on encrypted Netac and active in the v15 guest. A production identity inventory, backup/restore rehearsal, and stale-credential reconciliation are not complete. Do not share live state or service identities between guests. |
| Host lifecycle and recovery | Reviewed service supervision, permissions, resource limits, restart and health policy, logs, disk capacity, backup cadence, and an operator-tested recovery path. | A mount-bound target is enabled under `srv-netac.mount`; target activation and the guest/proxy route are verified while the encrypted mount is active. Host reboot and volume restore remain untested, and Netac needs an operator unlock before the pilot can start. |
| Rollback and credential reconciliation | A rehearsed route rollback and a process for reconciling every invitation, spent serial, revocation, enrollment, and route update accepted after the backup point. | The previous v14 shell snapshot and manifest remain available, and the PWA-only rollback pair is recorded above. A full route rollback after credential changes and reconciliation of spent/revoked credentials are not rehearsed; see [operator recovery guidance](../../../docs/operator.md#operations-and-recovery). |

This table is a list of blockers, not an executable migration procedure. Do not
infer missing host addresses, keys, state paths, ports, commands, or firewall
rules from the lab defaults. Record the target-specific values and prove the
single-writer and rollback behavior before proposing a production route change.
