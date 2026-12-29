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

The current source requires browser invitation redemption and logout to carry
an HTTPS Origin and the header
X-Private-Reader-Request: same-origin. If Sec-Fetch-Site is present, it must
be same-origin. Logout also requires a JSON empty object. The guest returns no
CORS allow headers, so a browser cross-origin fetch using the required custom
header fails preflight. The HTTPS proxy must preserve the Origin, Fetch
Metadata, and custom request headers and must not add CORS allow headers.
Verify this behavior through the exact proxy before accepting a deployed
candidate.

The PWA regression fixture covers continuous layout, Hebrew/transliteration
pairing, English fitting, print controls, and page-bottom commentary layout
using synthetic data. It also verifies that the web manifest declares real
192×192 and 512×512 PNG icons and that the service worker precaches both. It
stubs the browser print call and creates no PDF. A real authenticated Android
install, browser preview, and print acceptance are still required.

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

## Current evidence and open gates

The guest built from source `fa645926` passed an isolated test with fresh
disposable state. It covered the browser-session contract, invitation replay
rejection, authenticated catalog/library/passage reads, Secure/HttpOnly cookie
behavior, and guest-process restart recovery. That guest also passed 30
canary health checks at 60-second intervals. These results do not establish
production-state recovery, host reboot recovery, Android reading, or real
print preview.

The later `cf62827` update adds the 512×512 PWA icon to the guest's exact route
allowlist. Its exporter and guest API tests passed (15 and 6 tests), and the
synthetic PWA fixture passed. The matching guest and read-only shell-refreshed
snapshot now run on the separate tailnet-only v20b HTTPS canary. Certificate-
checked requests returned the PWA page, manifest, service worker, and both
declared PNG icon sizes; an unauthenticated print request was denied with 401.
The default `/reader/` route remains on the earlier v19 pilot, and the existing
Asterinas production route remains unchanged. The new guest has not passed a
fresh authenticated end-to-end read, physical-device install, real print
preview, or a new health soak. A prior proxy provenance probe reached invite
validation with an unissued invitation and the expected HTTPS Origin, Fetch
Metadata, and custom header (401); omitting the custom header was denied
(403). This does not establish a successful authenticated exchange, cookie,
read, or print through the live route. Do not treat either pilot route as the
production endpoint.

Production identity and state inventory, encrypted backup and restore,
single-writer transfer, host reboot and volume-unlock recovery, authenticated
phone reading, real print preview, and route rollback remain open. The PWA
print path uses the browser print dialog. The separate server PDF endpoint
does not currently carry the PWA-selected commentary contract.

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
