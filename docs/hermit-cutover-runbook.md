# Hermit Reader cutover runbook (draft)

**Status: review draft; not an authorization to cut over. The current production endpoint and state owner are unverified; the Asterinas-to-Hermit scenario in this draft must be reconciled with the live operator inventory.** The steps below become executable only after every operator-supplied value is recorded, all blocking gates are closed, and the change is explicitly approved. If a required value or procedure is blank, stop before changing a route or writer.

This plan targets a **Tailscale-only HTTPS** service. It does not configure Tailscale Funnel or a public internet endpoint. In the Hermit pilot, TLS terminates at Tailscale Serve on Debian; the guest serves HTTP behind a Unix-socket proxy. Tailscale Serve maps to the host-side socket listener, and socket activation starts the upstream proxy in the isolated `reader-hermit-pilot` namespace. The full Hermit image includes the Reader broker, browser HTTP service and in-process PDF renderer. The current v19 `:29443` route is a separate pilot route. It must not be treated as the production route.

## Current evidence and open gates

On 2026-12-28, the separate tailnet-only `:29443` route was refreshed from the v18 snapshot to the v19 PWA shell. The v19 manifest SHA-256 is `2c1f260c5b24cf20e7832b8222b7df3ee59f8a8f6f5cbe9dd67b473ee86bb71a`; the retained v18 rollback manifest is `382e1b4fc72ec48b243a6decc1476c347f870d7ebe9472ef8d3f47bc6f3c1c3b`. The shell-only exporter verified all 3,783 shards, retained backend maps and non-shell objects, and replaced exactly the 16 allowlisted PWA shell objects. The snapshot was made non-writable as required by the Uhyve mapped-input check. Certificate-verified HTTPS returned 200 for `/reader/`; `app.js`, `styles.css`, `sw.js`, and the layout WASM matched the v19 source at that refresh. Its worker marker is `private-reader-shell-v19-menu-size`. The guest, proxy and pilot target are active; Tailscale Serve mappings and the existing root and `:28443` routes were not changed. A private v18 environment rollback copy remains available.

The v18 guest/snapshot isolated HTTP and Chrome secure-cookie E2E passed five of twenty backend release gates: fresh disposable invite state, replay rejection, authenticated catalog/library/passage reads, Secure/HttpOnly cookie handling, and the same browser session surviving guest restart. It used no default route or public egress. The v19 change only refreshes the PWA shell and preserves backend maps, but the v19 snapshot has not been through a new authenticated E2E or physical-phone test. The OnePlus is offline from Debian and ADB has no device.

The isolated harness safety suite passed all 30 tests with `python3 -B -m unittest -v test_run.py` from `headscale_mini/tests/hermit_e2e`. These tests cover disposable-state and refusal behavior; they do not boot the guest or close backend acceptance gates.

A read-only Debian runtime inventory on 2026-12-28 found active released Hermit bridge and Iroh relay workloads, alongside separate v9 and v19 PWA routes. This confirms Hermit services are running on that host but does not establish whether Asterinas still serves production on another host, which route carries production traffic, or which service owns the authoritative state. Resolve those identities before treating the following Asterinas references as current-state facts or changing any route.

The latest `python3 -B tests/pwa_reader_print_reflow.py` run passed against source commit `10f6805`. It checked Hebrew/transliteration pairing, English fitting, responsive anchor preservation, portrait/landscape full-viewport reading, print-control suppression, page-bottom commentary and overflow continuation, line and column spacing, appearance profile/color target behavior, Android-matched print settings, and service-worker cleanup that preserves unrelated same-origin caches. This source update is published on the public production-candidate branch but has not been deployed; a certificate-verified request to the live `:29443` route still returns the earlier `private-reader-shell-v19-menu-size` worker marker. The fixture stubs `window.print` and reports `pdfCreated: false`; actual browser print preview, pagination and printer/PDF output remain unverified. The PWA-selected commentary is not carried by the server `/api/print/v1/render` request, so that server PDF path does not yet establish the requested commentary-footer contract.

The authoritative production identity/state inventory, backup and restore, stale-credential reconciliation, single-writer transfer, host reboot and encrypted-volume unlock recovery, authenticated phone reading, and real print preview remain open. For a Tailscale-only PWA rollout, keep the other Reader transports on the verified current production service and healthy there; the full transport matrix is required before moving those services to Hermit. Keep the pilot and production services separate throughout rehearsal.

## Required change record

Fill this record in a private change ticket. Do not put credentials, private keys, invitation codes, private hostnames or private state paths in this public file.

| Required value or control | Operator-supplied record |
| --- | --- |
| Approved change window, decision owner and on-call operator | `[OPERATOR-SUPPLIED]` |
| Existing production HTTPS/Tailscale route and its verified route-control procedure | `[OPERATOR-SUPPLIED]` |
| Hermit production service identity, unit/control procedure and host-side deployment location | `[OPERATOR-SUPPLIED]` |
| Tailscale HTTPS hostname/port and exact Serve-to-proxy mapping | `[OPERATOR-SUPPLIED]` |
| Exact guest artifact digest and read-only snapshot manifest digest | `[OPERATOR-SUPPLIED]` |
| Inventory of broker state, Arti identity, WireGuard identities, operator database/vault, pending operations and snapshot inputs | `[OPERATOR-SUPPLIED]` |
| Encrypted backup destination, backup digest, restore rehearsal receipt and retention owner | `[OPERATOR-SUPPLIED]` |
| Tested write-freeze and stop controls for the current production service and Hermit | `[OPERATOR-SUPPLIED]` |
| Named canary account/device and the approved test passages and print case | `[OPERATOR-SUPPLIED]` |
| Health observation window and service-specific numeric thresholds | `[OPERATOR-SUPPLIED]` |
| Tested route rollback controls and credential reconciliation owner | `[OPERATOR-SUPPLIED]` |

The candidate pilot uses a private host environment file and host-specific paths that are intentionally outside the repository. Do not infer production values from pilot defaults, the current pilot route, lab subnets or example paths.

## 1. Preflight and rehearsal

1. Keep the verified existing production route and writer unchanged. Confirm that the Hermit rehearsal uses disposable state and different onion and WireGuard identities. Never run two guests with the same live state or service identity.
2. Build and record the exact candidate guest digest and the immutable snapshot manifest digest. Before launch, make every regular snapshot file mode `0400` and the snapshot root directory mode `0500`; the Uhyve runner rejects writable snapshot inputs. Verify the manifest after setting permissions. Keep site keys, operator database and vault, private library inputs, signing material and state outside the checkout and Nix store.
3. Define the exact route and service scope. For a Tailscale HTTPS/PWA-only first rollout, complete the browser session, pinned catalog and passage, PWA layout/print, fault-recovery, reboot, and restore gates that cover that path. Leave the current production enrollment, direct WireGuard, Tor, Nostr, and DERP routes in service and unchanged; do not claim those services moved to Hermit. If the change also moves any of those services or a shared broker/identity writer, include their Android enrollment/revocation, IPv4/IPv6 WireGuard, Nostr/DERP/Tor recovery, and performance gates before proceeding. Record actual results against the exact guest and snapshot; do not mark a gate passed from an anonymous shell response.
4. Rehearse consistent backup and restore/import using a disposable clone. Demonstrate a single writer and reconcile invitation issuance, spent serials, revocations, enrollments and route-profile changes. An older registry backup can revive spent credentials. Do not resume writes from a stale copy.
5. Rehearse host startup and recovery with the encrypted volume. The pilot’s LUKS mount requires an operator unlock; no key file is configured. Define who unlocks it and how service health is confirmed after reboot.
6. Test the tailnet route from an authorized device with certificate verification enabled. Confirm that no public Funnel or public listener is added. Verify the PWA shell hashes and service-worker version against the recorded snapshot.
7. Complete print acceptance with the real browser print dialog and a saved PDF in the private rehearsal. Verify continuous layout, selected columns, font and size controls, Hebrew/transliteration one-to-one alignment and line starts, commentary at the bottom of each page, and that controls are absent from print. If the server PDF endpoint is part of the intended path, first resolve and verify its commentary contract.

**Preflight decision:** proceed to the canary only when every required change-record field is populated, every production blocker above has evidence, restore and rollback have been rehearsed, and the change owner approves. Otherwise leave the verified existing production service and route untouched.

## 2. Tailnet canary

1. Deploy the candidate to an isolated canary using its own state, distinct service identities and the verified read-only snapshot. Do not connect the canary to production state or accept production invitations.
2. Expose only the approved Tailscale HTTPS canary route. Keep TLS termination and proxy targets equal to the values in the change record. Keep the verified existing production route and other routes unchanged.
3. Check, in order: certificate-verified HTTPS; `/reader/` returns 200; served PWA and service-worker hashes match the recorded build; anonymous session and print requests are rejected; a designated canary enrollment succeeds once and rejects replay; authenticated catalog and passage reads succeed; Android and PWA reading work; print preview and saved output meet the print criteria; logs and resource/disk observations remain within the approved thresholds.
4. Observe through the full approved health window. Record timestamps, artifact and snapshot digests, the exact checks, and any failures. The successful anonymous `200` at `/reader/` alone is a shell check, not a reader acceptance result.

**Canary decision:** any TLS, authentication, read, print, integrity, resource or stability failure is a no-go. Stop canary writes, preserve its logs and state for investigation, and keep production traffic on the previously verified service. Do not use a pilot-only proxy recovery step as a production repair procedure without validating it against the production unit and route.

## 3. Production switch window

These actions require the approved, operator-supplied service and route controls in the change record. This repository does not specify the stop command, production state paths or production Tailscale mapping for the current service.

1. Reconfirm the approved artifact digests, backup digest, tested rollback method, change owner and operator availability. If any differ from the rehearsed values, stop.
2. Freeze invitation, revocation and other identity-changing operations using the rehearsed control. Record the last accepted operation/generation and confirm writes are blocked.
3. Stop the verified existing production writer using the operator-supplied, rehearsed control. Confirm it has stopped and no second writer can access the state. If that cannot be proven, abort; do not start Hermit against the same state.
4. Create and verify the final consistent backup. Transfer or restore only the inventoried state using the rehearsed process. Verify ownership, permissions, hashes and identity continuity. Keep the previous writer stopped and its old state preserved. Never edit a live guest’s disk from the host.
5. Start the Hermit production writer with the verified state and snapshot. Confirm there is exactly one writer and that the guest, proxy and durable mounts are healthy.
6. Change only the approved Tailscale HTTPS route to the verified Hermit proxy. Keep it tailnet-only. Do not add Funnel, public DNS, router forwarding or public ingress as part of this runbook.
7. Run the full health checks from the canary section against the production route using the designated canary account. The change owner makes the go/no-go decision against the preapproved thresholds.

**Switch decision:** if any check fails, use the rollback section. Do not reopen identity-changing operations until the go decision and writer state are confirmed. Keep the previous deployment intact for rollback until the change owner closes the observation window.

## 4. Rollback

Rollback must preserve the single-writer rule and every accepted credential change.

### Before Hermit accepts any state-changing operation

1. Freeze Hermit writes and stop its writer using the rehearsed control. Confirm it is stopped.
2. Restore the Tailscale route to the recorded previous production target using the rehearsed route-control procedure.
3. Confirm the previous service still has its original state, start it only after confirming Hermit is stopped, and repeat certificate, shell, authentication and read health checks.
4. Keep enrollment and revocation frozen until the change owner confirms the active writer and route.

### After Hermit accepts a state-changing operation

1. Freeze all identity-changing operations and preserve the Hermit state and event history.
2. Reconcile every invitation, spent serial, revocation, device enrollment and route-profile update accepted after the backup point into the rollback state. Do not restore an old registry and resume writes until that reconciliation is verified.
3. If reconciliation cannot be proven complete, keep enrollment and administrative writes frozen. Do not start a stale previous writer or route readers to a state that can reactivate spent credentials. Escalate to the named change owner and identity-state operator.
4. After reconciliation, stop Hermit, restore the route and start the reconciled previous writer using only the rehearsed controls. Verify route, authentication and reads before unfreezing operations.

The documented PWA-only rollback pair (previous snapshot plus manifest digest) is separate from a full backend or identity rollback. A shell rollback does not authorize reverting state or credentials.

## 5. Closeout

Record the final route, active writer, artifact and snapshot digests, health results, backup/restore references, accepted state changes and any incident. Keep the previous deployment and verified backup until the approved retention period ends. Update the operator documentation only after the actual deployment and rollback evidence have been reviewed. A successful canary or guest-process restart does not by itself complete production acceptance.
