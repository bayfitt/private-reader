# Hermit Reader backend

The full package builds one x86-64 Hermit guest with the Reader broker,
browser HTTP service, in-process PDF renderer, direct WireGuard, Arti, Nostr,
and optional DERP. The HTTP-only package is a compatibility build. The guest
serves HTTP behind an operator-managed HTTPS gateway; this guide builds and
tests artifacts but does not switch a production route.

The guest defaults to invitation-gated browser reads. The isolated pilot unit
opts into `--public-reader`: no invitation is required for the PWA's allowlisted
read routes or validated print requests. This mode does not expose the separate
management listener, and it does not change a live Tailscale Serve or Funnel
route.

## Build the guest

From the repository root, build the full-network guest:

    nix build --no-link --print-out-paths path:.#reader-hermit-full

The HTTP-only compatibility package is:

    nix build --no-link --print-out-paths path:.#reader-hermit-http

The build uses locked Nix inputs, a pinned Rust toolchain, and a pinned Hermit
kernel. The full package uses in-memory redb storage for Arti. The snapshot
exporter and operator database run on Debian with Turso. Keep site keys, user
library data, signing material, service identities, state disks, and build
receipts outside the checkout.

## Package the browser reader

The PWA shell is served from an immutable Reader snapshot. Building the guest
alone does not update the shell. Use the host-side snapshot exporter with the
operator-managed database and private asset directory. Replace the example
values with paths from a private deployment record; do not commit the private
assets, database, or generated snapshot.

    export PRIVATE_READER_ASSETS_ROOT=/path/to/private/assets
    export PRIVATE_READER_WEB_ROOT="$PWD/web/private-reader"
    cargo run --locked --manifest-path reader-hermit-pilot/reader-snapshot/exporter/Cargo.toml -- /path/to/private/reader.db /path/to/new/reader-candidate
    unset PRIVATE_READER_ASSETS_ROOT PRIVATE_READER_WEB_ROOT

When only the browser shell changes, preserve the existing pinned library data
with the Turso-free shell refresh command. It replaces only the 17 allowlisted
PWA shell objects, verifies the source and resulting snapshot, writes a new
candidate, and never overwrites its input:

    cargo run --locked --manifest-path reader-hermit-pilot/Cargo.toml -p reader-snapshot --features builder --bin reader-snapshot-shell-refresh -- /path/to/current/snapshot /path/to/new/shell-candidate "$PWD/web/private-reader"
    sha256sum /path/to/new/shell-candidate/manifest.bin

This command uses the existing snapshot builder and `gzip`; it does not build
the database exporter or connect to Turso.

Make every candidate non-writable before mounting it in the guest, or use a
read-only mount. Keep the prior guest, snapshot, and manifest digest together
as the rollback set. If a shell change adds an allowlisted route, build a
matching guest and snapshot. Do not deploy a snapshot by itself when its route
is not allowed by the guest.

## Pilot service

The systemd files under deploy/systemd are candidate templates for a separate
isolated pilot. Keep its environment file, state, private socket, and
identities outside the repository. Use disposable state for rehearsals and
verify that the guest has no default route. Never reuse production state or
service identities in a lab guest.

For an operator-managed HTTPS route in default invite-gated mode, verify
certificate-checked HTTPS, shell and service-worker hashes, anonymous denial on
data and print routes, and same-origin browser requests. For `--public-reader`,
verify anonymous reads from the snapshot allowlist, no invitation screen,
HTTP 404 for off-allowlist paths, HTTP 429 at the documented limits, accepted
same-origin print requests, and rejected cross-origin print requests. Public
print requests may use HTTPS, loopback HTTP, or HTTP from a Tailscale IPv4
address in `100.64.0.0/10` or a valid `*.ts.net` hostname; remote HTTP requires
an exact matching Origin and Host. Browser session exchange and logout still
require an HTTPS Origin and X-Private-Reader-Request: same-origin. When
present, Sec-Fetch-Site must equal same-origin. Logout additionally requires
an application/json body containing an empty object. The backend does not emit
CORS allow headers. Verify these headers through the actual gateway; a
source-level test alone does not establish proxy behavior.

The guest defaults to the session cookie name `private_reader_session`. When
testing two backend versions on different HTTPS ports of the same hostname,
pass `--session-cookie-name private_reader_session_v20` after the Uhyve runner's
final `--` delimiter. The isolated E2E harness exposes the same setting as
`--session-cookie-name private_reader_session_v20` and forwards it after the
runner delimiter. Browsers share cookies across ports, so the canary needs its
own name to avoid replacing the existing Reader session. The default name and
existing route behavior remain unchanged.

## Reader printing

The PWA print action opens the browser or device print dialog. It uses
continuous layout, hides screen controls, preserves one-to-one
Hebrew/transliteration row pairing, fits English to the planned rows, and puts
selected commentary in page-bottom footers. Long notes can continue on
commentary-only pages. The browser regression fixture uses synthetic passage
rows and notes and stubs the print call. It does not create a PDF or prove
device print-preview pagination.

The authenticated server endpoint /api/print/v1/render is a separate route.
Its request does not currently carry the PWA-selected commentary, so it does
not establish the PWA page-bottom commentary contract. Verify the web page's
real print preview in the private canary.

## Focused checks

Run the PWA print and layout regression from the repository root:

    python3 -B tests/pwa_reader_print_reflow.py

The isolated guest harness is under headscale_mini/tests/hermit_e2e. Review
its flags before using it:

    cd headscale_mini/tests/hermit_e2e
    python3 -B -m unittest -v test_run.py
    python3 run.py --help

A guest smoke requires a pinned read-only snapshot, fresh disposable state and
identities, a matching guest, the operator-selected runner, and a new private
result directory outside the checkout. It exercises guest boot, browser
session exchange, invite replay rejection, authenticated pinned-library reads,
anonymous print denial, and process-restart recovery. An optional Chrome probe
uses synthetic state and a disposable certificate. It does not verify the live
gateway certificate, authenticated phone reading, host reboot, durable-volume
restore, production state migration, or printer-driver output.
This invitation-based harness currently covers the default gated mode; it does
not yet prove public-mode reads or print preview.

## Production boundary

A build or isolated smoke is not production acceptance. Confirm the current
production endpoint, active writer, and authoritative state owner privately.
Before any route change, complete the state inventory, encrypted backup and
restore rehearsal, identity reconciliation, one-writer transfer, host recovery,
authenticated device reading, print preview, and tested rollback in the
[Hermit cutover runbook](../../../docs/hermit-cutover-runbook.md). Keep the
verified production service and route unchanged until the change owner approves
a fully rehearsed canary.
