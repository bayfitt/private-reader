# Hermit Reader cutover runbook (draft)

**Status: review draft; this is not approval to change a production route.** The
current production endpoint, active writer, and authoritative state owner must
be confirmed privately before a cutover is planned. Keep the verified
production service and route unchanged while the Hermit candidate is tested.

This runbook covers a Tailscale-only HTTPS Reader PWA route. It does not
configure Funnel or public internet ingress. Tailscale Serve terminates HTTPS
on the host and forwards approved Reader paths to the Hermit guest through a
private proxy. The guest includes the browser API and PDF renderer. Keep the
operator console, invitation management, and APK downloads on their existing
private services.

The invitation-backed browser-session flow requires browser invitation
redemption and logout to carry an HTTPS Origin and the header
X-Private-Reader-Request: same-origin. If Sec-Fetch-Site is present, it must
be same-origin. Logout also requires a JSON empty object. The guest returns no
CORS allow headers, so a browser cross-origin fetch using the required custom
header fails preflight. The HTTPS proxy must preserve the Origin, Fetch
Metadata, and custom request headers and must not add CORS allow headers.
The later `--public-reader` candidate exempts only its closed, read-only GET
routes from browser invitation redemption. State-changing browser operations
still require the invitation-backed same-origin contract. Verify both modes
through the exact proxy before accepting a deployed candidate.

The PWA regression fixture covers continuous layout, Hebrew/transliteration
pairing, English fitting, print controls, and page-bottom commentary layout
using synthetic data. It also verifies that the web manifest declares real
192×192 and 512×512 PNG icons and that the service worker precaches both. It
stubs the browser print call and creates no PDF. The v21 canary PWA was
installed and opened as a standalone WebappActivity on the dedicated API 36
ReaderLab emulator. The emulator had no invitation, so authenticated reading
and real print-preview acceptance remain open. The physical OnePlus was not
reachable over ADB during this verification.

The shared screen planner keeps Hebrew and transliteration rows paired and
applies the selected transliteration compression limit to grouped rows. If a
single indivisible transliteration word cannot fit, it may use an emergency
scale down to 35% to stay paired; the native layout notice and PWA warning
report that exception. The checked-in PWA WASM planner is rebuilt from the
same Rust source.

The native Reader Rust PDF paginator now reserves footer space and places
source footnotes below the verse text on one-page and multi-page layouts. The
host regressions and print integration tests pass. This does not verify the
separate PWA browser print path or a real Android print preview.

A read-only source comparison found the PWA and Android both expose the main
continuous-reading controls, fonts, per-track sizes, spacing, columns, colors,
and print settings. The PWA also exposes Hebrew width/compression settings
without a native counterpart. Both reading paths use the shared planner and
the PWA checks one-to-one words, paired rows, and baselines, but exact line-start
alignment on a real passage remains unverified. The PWA's selected linked
commentary footer is a separate print contract from Android's source footnotes.

## Earlier baseline evidence (source 3f169f5)

This section records the pre-public-reader baseline. The dated candidate
sections below supersede its source revision and guest smoke status.

That baseline checkout was at source `3f169f5`. Its refreshed Hermit guest
passed the isolated Uhyve E2E harness against a read-only snapshot with 3,940
shards and fresh disposable broker, invitation, and session state. The result
was `http_and_browser_smoke_pass`: five gates passed, one not applicable, and
15 not run. Authenticated pinned catalog and passage reads and the
Secure/HttpOnly browser cookie survived a guest restart. The test had no
default route, public egress, Asterinas access, or host-renderer fallback. It
used no production invitation or production state and created no PDF.

The saved isolated E2E result reports `http_and_browser_smoke_pass` with schema
`reader-hermit-e2e-browser/v1`, matching the checked-in runner's
`--browser-secure-cookie` mode. The result does not record its producing
runner revision or invocation, so retain it as run-specific evidence and
record both on the next reproducible run. It marks Android and PDF-rendering
parity as not run.

The tailnet-only HTTPS canary at `:30443` serves the installable shell,
manifest, service worker and both declared PNG icon sizes. A read-only live
check found all 17 served static shell assets byte-for-byte equal to the
tracked `web/private-reader` assets. Tailscale Serve currently forwards this
route to a socket named `v20b`; reconcile that runtime label with the v21
canary record before release. The refreshed `3f169f5` guest and 3,940-shard
snapshot have only been tested in the isolated Uhyve run. The default
`/reader/` route at `:443` and the pilot at `:29443` still serve v19. A live
HTTPS proxy probe with
missing request provenance returned 403; the expected HTTPS Origin,
same-origin Fetch Metadata and custom header with a deliberately nonexistent
invitation reached invite validation and returned 401. This confirms the
same-origin guard is reachable through the proxy, but does not prove a
successful authenticated exchange through the live route.

The updated PWA fixture passed exact synthetic Hebrew/transliteration pairing,
English compression, controls, print geometry, bottom commentary and
overflow-continuation checks. It stubs `window.print()` and creates no PDF.
On ReaderLab API 36, Chrome installed the `Reader` PWA from `:30443`; tapping
the launcher entry opened
`com.android.chrome/org.chromium.chrome.browser.webapps.WebappActivity` with
browser controls hidden. The invitation gate prevented an authenticated
passage check and real print preview. The OnePlus ADB endpoints were
unreachable. The established Asterinas production route remains unchanged;
do not treat the canary or the isolated current-source guest as the
production endpoint.

Host inventory on 2026-12-30 also found active released Hermit bridge and Iroh
relay services. They are separate from the PWA HTTPS canary, and their running
guest images do not match the refreshed `3f169f5` candidate. Testing the
unrefreshed read-only 322-shard catalog snapshot reached the PWA route but
returned 404 for `/reader/`. A separate read-only candidate was then generated
from that same catalog with the current 17-object PWA shell. The isolated
Uhyve E2E passed five gates, with one not applicable and 15 not run, including
all PWA shell assets and the layout WASM. The candidate was not deployed. Do
not change the active bridge or relay as part of this PWA canary.

Upstream version check on 2026-12-30: the kernel pin
[`daa8920`](https://github.com/hermit-os/kernel/commit/daa8920808653073809bca0b9155853dcd97252e)
matches the then-current `hermit-os/kernel` `main` head and includes the
merged [UDP source-selection PR #2895](https://github.com/hermit-os/kernel/pull/2895)
and [DHCP interface-state PR #2896](https://github.com/hermit-os/kernel/pull/2896).
The local Reader multicast, secure-entropy, and builtins LTO patches are
separate changes; none duplicates those merged PRs. The secure-entropy patch
is not identical to still-open [kernel PR #2894](https://github.com/hermit-os/kernel/pull/2894).
Uhyve remains pinned to its latest tagged release,
[v0.10.1](https://github.com/hermit-os/uhyve/releases/tag/v0.10.1); upstream
`main` is newer but has no later release tag. The local Uhyve RX-capacity
patch matches still-open [PR #1532](https://github.com/hermit-os/uhyve/pull/1532),
and both the release and current `main` retain the unpatched expression.
Neither open PR is an upstream replacement yet, so retain those local patches
until an actual merge is verified.

Production identity and state inventory, encrypted backup and restore,
single-writer transfer, host reboot and volume-unlock recovery, authenticated
phone or emulator reading, real print preview, and route rollback remain open.
The PWA print path uses the browser print dialog. The separate server PDF
endpoint does not currently carry the PWA-selected commentary contract.

## 2026-12-30 public-reader candidate update

Candidate source commit `3e84d8f` adds opt-in `--public-reader` access for the
PWA. In that mode, no invitation is required for the closed, read-only Reader
snapshot routes. The browser print endpoint still requires same-origin
provenance and its existing request validation. The invitation and other
Reader transport workflows remain present. The candidate applies a per-client
HTTP burst of 90 requests with a 90-per-minute refill, and a print burst of 2
with one print request every 15 seconds. Prints also consume the general
bucket. The table holds 4096 client buckets; when full, new addresses share a
bounded overflow bucket. These in-memory limits reset on guest restart.

The full-network and HTTP-only Hermit targets both built with the pinned
`1.103.0-nightly-2026-12-26` toolchain. The focused browser HTTP suite passed
19 tests. The PWA fixture passed its synthetic pairing, compression, control,
and commentary-footer checks; it stubs `window.print()` and creates no PDF.
Generated guest binaries and the temporary Cargo target were removed after
the source was pushed, so deployment must rebuild from the recorded source
commit and record its artifact digests privately.

At the time of this candidate update, public mode was not active on the live
route. The loaded `reader-hermit-pilot-guest.service` did not pass
`--public-reader`, and a no-cookie session-status GET through the direct
tailnet `:29443` route returned 401. The default HTTPS PWA paths proxied
through that second Serve listener, where clients could share a rate-limit
bucket. The later no-invite activation below supersedes this status.

The isolated Uhyve no-invite smoke, PWA browser test against the public-mode
guest, Android PWA use, and real print-preview acceptance remain open. The
existing live invite-gated service is still the user-facing route.

## 2026-12-30 loopback HTTP and bootstrap follow-up

The public PWA mode does not require an invitation or browser cookie for the
closed Reader read routes. Its in-memory limit is 90 general requests per IP
in a burst, refilling at 90 per minute; server PDF renders have a burst of 2
and refill one request per 15 seconds, and also consume the general bucket.
The PWA's own print button calls the browser print dialog and does not call the
server PDF endpoint.

The public server-PDF route accepts same-origin provenance over HTTPS. For
local and emulator use, it also accepts HTTP only for `localhost`,
`127.0.0.1`, or `[::1]`, with the normalized Host authority matching Origin.
Missing request markers or cross-site Fetch Metadata still fail closed, and
browser invitation exchange remains HTTPS-only. The Rust browser HTTP suite
passes 20/20 focused tests. The no-invite E2E harness contract suite passes
65 tests with one KVM-only test skipped, including anonymous config, catalog,
library pins, work metadata, passage, same-origin print validation, rate
limiting, and the loopback HTTP bridge contract. These contract tests do not
prove a real Tailscale route or successful browser print output.
The PWA layout/print fixture also passed its paired-text, compression, control,
and commentary-footer checks; it stubs `window.print()` and creates no PDF.

At the time of this note, the active Tailscale Serve root route was still
invite-gated and its route table omitted `/library-data.js`, which the PWA
fetches from `location.origin` to bootstrap the catalog. The unmatched request
fell through to v9 instead of the public candidate. The two-hop `:443` to
`:29443` route could collapse client IPs for rate limiting. The later
activation section below records how the Reader paths were routed directly to
the pilot socket and verified through two tailnet clients.

## 2026-12-30 isolated public-reader guest smoke

The isolated Uhyve smoke now passes with `public_reader_smoke_pass`. It
created no browser invitation and sent no browser cookie for Reader access
(the disposable fixture separately provisions its WireGuard test enrollment).
Anonymous session status, PWA bootstrap config, pin manifest, pinned catalog,
library, work metadata, and passage all returned successfully, with content
digests matched. Same-origin loopback HTTP print provenance reached payload
validation without a cookie; missing provenance was rejected. The same public
reads passed after guest restart. The isolated namespace had no default route
or public egress, and no Asterinas or host-renderer fallback ran. Exact
artifact digests are retained in the private smoke evidence.

This is isolated HTTP smoke evidence, not a live route cutover. One synthetic
forwarded client exceeded its request burst and received HTTP 429 with a
positive `Retry-After`; a second synthetic forwarded address retained its own
bucket and received 204. This verifies the guest's trusted-proxy rate-limit
path. At the time of this smoke, client identity through the live Tailscale
Serve route was still unverified. A later API 36 Android emulator check
loaded the PWA through the temporary loopback-only HTTP bridge without a
browser invitation or cookie.
The Shabbat 2a print action stopped before invoking the browser print dialog
because at least one verse had no complete one-to-one Hebrew/transliteration
word map; it included no passage text. No PDF was saved. The selected section
had no pinned commentary source, so page-bottom commentary pagination was not
verified. The direct Tailscale route and per-client identity through that
route remained unverified at this point; 22 automated production acceptance
gates remained unrun.

## 2026-12-30 Android public PWA emulator check

Chrome on an API 36 Android emulator opened the public-reader PWA over a
temporary loopback-only HTTP bridge. The PWA returned public session status
without a cookie and loaded the pinned library. The reader opened Talmud,
Bavli, Seder Moed, Shabbat, and Shabbat 2a. Its reading menu exposed font-size
controls, commentary-at-page-bottom settings, Print / Save PDF, and print
settings while the reading view kept its toolbar hidden until the controls
were opened.

Pressing Print / Save PDF for Shabbat 2a failed closed because its data lacked
a complete one-to-one Hebrew/transliteration word map. The warning stated
that no passage text would be included. The system print preview did not open
and no PDF was produced. This verifies the invalid-pair safety check, not a
successful Shabbos print. The test guest had no public egress and used fresh
disposable state. No live service or Tailscale route changed.

## 2026-12-30 no-invite tailnet activation

The public-reader candidate is now active on the Hermit pilot. It uses the
candidate guest and the v21 immutable snapshot that passed the isolated public
smoke and loaded the PWA install assets. An isolated run with the older v20
snapshot failed because that snapshot returned 404 for the PWA's 512px
install icon; the older snapshot was not activated. The existing pilot state
was backed up after a clean guest stop, and the candidate started against the
same HSM3 registry layout.

The primary tailnet HTTPS route now sends the Reader root and its requests
directly to the pilot socket in one Serve hop. This makes the PWA shell,
`/library-data.js`, catalog, session, print, and reader-data requests use the
same backend and preserve the forwarded client address for the guest limiter.
The separate direct pilot port remains available. Other Tailscale Serve
handlers were preserved. No Funnel, public internet listener, or router
forwarding was added.

The no-cookie session request returned 204, and the PWA shell, install icon,
library data, and pinned-library data returned 200. The guest limiter returned
429 with `Retry-After: 1` after one client exhausted its current bucket. A
second tailnet client then received 204 while the first remained throttled,
verifying distinct-client buckets through the primary route. Chrome on the
API 36 Android emulator opened the primary route without an invitation and
loaded Shabbat 2a.

Print remains blocked for Shabbat 2a: the PWA detected an incomplete
one-to-one Hebrew/transliteration word map, stopped before opening print
preview, and included no passage text in a PDF. No successful Shabbos PDF or
page-bottom commentary pagination has been verified. The broader production
acceptance gates listed above remain open.

## 2026-12-31 v25 Shabbat print snapshot verification

The v25 browser test now runs against the read-only candidate snapshot through
the PWA's public bootstrap, pinned metadata, verified section loader, related
commentary list, and unmodified commentary loader. Its final Chromium run
passed all seven Shabbat 2a row checks, Hebrew/transliteration one-to-one
pairing, English fitting, and layout-plan checks. Four real commentary notes
were placed in four bottom footers. All eight footer pages were at the page
bottom with a 0 px measured delta and no overflow; continuation pages retained
the source-row anchors. Screen controls stayed out of the print document.

The browser test stubs `window.print()` and creates no PDF. It proves the
candidate's print-document layout, not Android system print-preview behavior
or a finished Shabbos PDF. The live tailnet service still serves the v21 PWA
shell, and its Shabbat 2a related-commentary response currently has no links.
The v25 snapshot has not been deployed. The active guest binary is tied to the
tracked public-reader source. Earlier checks through the primary tailnet route
returned 429 with `Retry-After` for a throttled client while a second tailnet
client received 204, verifying separate read buckets on the active runtime.
The print quota is source-proven, but no fresh live print-burst test was run
during this pass.

The production backup, backup-chain, and Glacier units are currently failed.
Until the backup source and restore path are verified, the v25 snapshot must
not replace the live route. Keep the existing route unchanged while resolving
that recovery gate and arranging an actual Android print-preview check.

## 2026-12-31 current-shell candidate and guest smoke

After the print right-edge safety adjustment, a separate shell-only candidate
was refreshed from the complete v25 library snapshot. The exporter verified
all 3,784 shards and the snapshot maps, while preserving the full catalog,
metadata, and pinned commentary objects. The candidate is sealed read-only and
has not been attached to a guest or route.

The candidate passed the isolated Hermit public-reader E2E with fresh
disposable state in a namespace with no default route or public egress. The
run verified anonymous bootstrap and allowlisted reads, print-request
provenance, a rate-limit 429 with `Retry-After`, separate forwarded-client
buckets, and recovery after guest restart. It did not invoke Asterinas or a
host PDF renderer.

The snapshot-backed Shabbat 2a browser check passed all seven paired rows,
English fitting, four real commentary notes, and eight bottom-of-page
footers. This browser check stubs `window.print()` and creates no PDF. The
real Android system print preview has not been repeated against this candidate.
The live default tailnet route still serves the earlier v21 shell. The backup
and restore gate remains open, so keep the live route unchanged.

## 2026-12-31 WSL Android print-preview canary

The current PWA shell and a staged English-edition Shabbat 2a section were
opened in the dedicated Android API 36 emulator through a loopback-only WSL
HTTP canary. With the normal 18 pt print default, the PWA stopped at its
page-fit safety gate. Reducing the canary's print size to 12 pt allowed the
Android print dialog to render three pages. The PWA's one-to-one Hebrew and
transliteration print check passed for that section, and screen controls were
not present in the print pages. The preview was canceled without saving a PDF.

This was a WSL-served PWA and staged-section canary; its remaining APIs still
proxied to the live Debian service. The WSL listener was bound to loopback and
was not reachable by the phone or other tailnet clients. The live
`/api/related/Shabbat_2a` response contained no commentary links, so this
preview did not verify page-bottom commentary. The 12 pt value was a local
emulator setting; the tracked PWA default remains 18 pt. No production route
or service changed.

## Private change record

Keep this record in the operator's private change ticket. Do not put
credentials, private hostnames, private state paths, invitation codes, or
deployment hashes in this repository.

| Required value or control | Operator record |
| --- | --- |
| Approved change window, decision owner, and on-call operator | [fill privately] |
| Existing production endpoint, writer, state owner, and verified controls | [fill privately] |
| Candidate guest and snapshot artifact digests | [fill privately] |
| Inventory of broker, Arti, WireGuard, operator database/vault, and pending state | [fill privately] |
| Encrypted backup destination, digest, restore receipt, and retention owner | [fill privately] |
| Writer freeze and stop controls for both services | [fill privately] |
| Tailnet HTTPS route and proxy mapping | [fill privately] |
| Canary device, account, passage, and print case | [fill privately] |
| Health window and numeric resource thresholds | [fill privately] |
| Tested rollback controls and credential-reconciliation owner | [fill privately] |

## 1. Preflight and rehearsal

1. Confirm the production endpoint and active writer from the operator
   inventory. Keep both unchanged. Use disposable candidate state and distinct
   service identities.
2. Build and record the exact candidate guest and immutable snapshot digests.
   Verify every snapshot member and mount the snapshot read-only. Keep site
   keys, private library inputs, operator data, and service identities outside
   the checkout and build store.
3. Define the rollout scope. For a PWA-only Tailscale rollout, keep the other
   Reader transports on their verified production service. Do not claim that
   WireGuard, Tor, Nostr, or DERP moved to Hermit. Add their full transport
   gates before moving them.
4. Rehearse consistent backup and restore with a disposable clone. Prove one
   writer and reconcile invitation issuance, spent serials, revocations,
   enrollments, and route-profile changes. An older registry can revive spent
   credentials.
5. Rehearse host startup with the encrypted volume. Name the operator who
   unlocks it and define the post-boot health checks.
6. Test the tailnet HTTPS route from an authorized device with certificate
   verification enabled. Confirm that no public Funnel or public listener was
   added. Verify the served shell and service-worker assets against the
   candidate.
7. Use an authorized browser to redeem one disposable invitation, reject its
   replay, read a pinned passage, and verify the same-origin request contract.
   Verify that a sibling tailnet origin cannot redeem an invite or revoke a
   session.
8. Open real print preview for a representative passage and selected
   commentary. Check continuous layout, font and size controls, columns,
   Hebrew/transliteration alignment and line starts, English fit, commentary
   at each page bottom, and controls hidden from print. Save a test PDF only
   inside the private rehearsal.

**Preflight decision:** proceed only when all private change-record fields are
filled, required gates have evidence, backup/restore and rollback have been
rehearsed, and the change owner approves. Otherwise leave production unchanged.

## 2. Tailnet canary

1. Deploy the candidate with its own disposable state, distinct service
   identities, and verified read-only snapshot.
2. Expose only the approved Tailscale HTTPS canary route. Keep the established
   production route and other transports unchanged.
3. Verify certificate-checked HTTPS, PWA shell and service-worker hashes,
   anonymous session and print denial, successful one-time canary enrollment,
   replay rejection, authenticated catalog and passage reads, Android/PWA
   reading, and real print preview.
4. Observe the service through the approved health window. Record the exact
   tested artifacts, checks, timestamps, and failures in the private change
   record.

**Canary decision:** any TLS, authentication, read, print, integrity, resource,
or stability failure is a no-go. Preserve canary logs and state for
investigation. Keep production traffic on the previous verified service.

## 3. Production switch

These steps require the operator-supplied controls in the private change
record. Do not infer commands, state paths, or route targets from the pilot.

1. Reconfirm the artifact and backup digests, rollback method, owner, and
   operator availability.
2. Freeze identity-changing operations and record the last accepted state
   generation.
3. Stop the verified production writer and prove it cannot mutate the state.
   If that cannot be proven, abort.
4. Create and verify the final consistent backup. Transfer only inventoried
   state using the rehearsed process. Verify ownership, permissions, hashes,
   and identity continuity.
5. Start Hermit and confirm exactly one writer, a healthy guest and proxy, and
   durable mounts.
6. Change only the approved tailnet HTTPS route. Keep it tailnet-only; do not
   add Funnel, public DNS, router forwarding, or public ingress.
7. Run the canary health checks against the production route. The change owner
   makes the go/no-go decision against the recorded thresholds.

## 4. Rollback

### Before Hermit accepts a state-changing operation

Freeze Hermit writes and stop its writer. Confirm it is stopped before
restoring the previous route. Start the previous service only after proving
Hermit cannot write. Verify TLS, authentication, and reads before unfreezing
operations.

### After Hermit accepts a state-changing operation

Freeze identity changes and preserve Hermit state and event history. Reconcile
every later invitation, spent serial, revocation, enrollment, and route-profile
update into the rollback state. Never resume writes from a stale registry.
If reconciliation cannot be proven complete, keep administrative writes
frozen and escalate to the named change owner and identity-state operator.

## 5. Closeout

Record the active route and writer, tested artifact digests, health results,
backup and restore references, accepted state changes, and any incident in the
private change record. Keep the previous deployment and verified backup until
the approved retention window ends. A guest restart or successful shell
response alone does not complete production acceptance.

## 2026-12-31 live HTTP and recovery follow-up

A read-only check of the live Tailscale HTTP route returned `204` for the
no-cookie public session check and `200` for `/reader/`, the service worker,
library bootstrap, and pinned-library data. This confirms that anonymous
Reader access is active on the current route. The source limiter remains
90 read requests in a burst with a 90-per-minute refill; server PDF requests
have a burst of 2 and refill one per 15 seconds, while also consuming the read
bucket. No load test was run during this follow-up.

The live service-worker cache label is `private-reader-shell-v21-installable-512-icon`.
The tracked shell is v24 and its app, CSS, and service-worker hashes differ
from the live route. `/api/related/Shabbat_2a` currently returns no related
items. The verified v25 print snapshot remains undeployed, so live commentary
footers and the current shell's print behavior are not established by the
candidate snapshot tests.

The current working PWA source now defaults to 12 pt and provides an `A−`
button that reduces all three print tracks together. The browser fixture passed
against the v25 snapshot with Letter portrait, all three columns, seven
verified Shabbat 2a rows, and real commentary: it produced three measured
print pages, put both selected notes in page-bottom footers, and measured
zero-pixel footer deltas with no overflow. Hebrew/transliteration pairing and
English fit passed. The fixture stubs `window.print()` and creates no PDF.
These source and browser results do not deploy the shell or prove Android
system print-preview behavior.

The WSL emulator endpoint remains unavailable: Windows reports Debian WSL as
running, but direct SSH does not complete its banner handshake and WSL command
execution times out. The Android preview check therefore remains open.

The latest local Restic run saved partial snapshots but exited with status 3
after it could not read an SSHFS-backed source. The backup
chain stopped at that local backup step, before its verification and cloud
stages. Do not refresh the live shell or snapshot until the backup scope and
consistent Reader-state restore path are resolved.

## 2026-12-31 direct WSL live-commentary follow-up

The tailnet-only WSL canary's live Reader API now returns pinned commentary
links and serves exact-version commentary text. The updated browser harness
proxies the live API through a same-origin local test server and passed its
Shabbat 2a checks for seven pinned rows, exact Hebrew/transliteration pairing,
English layout, two real commentary notes, and page-bottom footer placement
across three measured pages. It stubs `window.print()` and creates no PDF.

An Android-shell probe reached the WSL URL, but Chrome retained its recorded
ANR, so v26 rendering and Android system print preview remain unverified. This
check was against the WSL shell bridge and a read-only Debian snapshot helper;
it did not attach the v26 snapshot to a Hermit guest or change the production
route. The live commentary result supersedes earlier zero-link observations
from an older API snapshot, but it does not close the backup, restore,
single-writer, rollback, persistence, or real-print gates.

The separate responsive print/reflow fixture also passes on the current v26
PWA source, including anchor preservation, paired rows, hidden print controls,
and synthetic footer continuation. It stubs `window.print()` and creates no
PDF. A second attached Android emulator lacks the Android `activity` and
`package` services, while the first retains the Chrome ANR; Android rendering
and real system print preview therefore remain unverified.

## 2026-12-31 direct-endpoint recovery and live-route recheck

A later check found the current production Tailscale Serve route still
serving the v21 PWA shell. Its no-cookie session returned 204, but
`/api/related/Shabbat_2a` returned an empty set. The production route was not
changed.

The direct WSL HTTP canary continued to serve its shell, but its upstream API
forward had stopped; API requests returned 599 until the loopback-only SSH
forward was restored. After recovery, the session route returned 204 and the
related route returned 81 links. The live-API browser fixture passed again
with seven pinned rows and two real commentary notes in page-bottom footers
across three measured pages. It stubs `window.print()` and creates no PDF.

This recovery exposed an availability gap: the WSL canary service is
transient and its Debian-to-WSL API forward is currently a manually started
process. The direct route remains a test canary, not a durable production
deployment. The current 12 pt print controls and all-track `A−` control are
on the public branch at source commit `073bb371`; real Android print preview,
durable service recovery, the production snapshot's commentary coverage,
and the backup/restore and rollback gates remain open.
