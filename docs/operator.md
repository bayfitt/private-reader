# Operating one Reader site

## Share an installation

1. Keep the console behind the operator’s authenticated, private access proxy. Open **Create an invitation**, enter an optional name, then choose **Issue a pass**.
2. Choose **Copy code**. Send the [APK link](https://github.com/bayfitt/private-reader/releases/latest/download/Private-Reader.apk) and the code privately. The link is safe to reuse. The code grants the first successful enrollment.
3. The recipient pastes the whole code on first launch. Compare the serial in **Settings → Access** with the invitation record. The console also supports renaming and revocation.

Use the public download above only for its matching site. A different operator must build with their own public pins, sign the APK with their own Android key, and point the console at that download.

## What each action does

- The operator saves an encrypted pending invitation and serial before asking the broker to commit it. If an acknowledgment is lost, **Check again** uses the saved operation. Do not mint a second code to resolve an uncertain first request.
- The broker authenticates the request, updates the durable registry and refreshes Arti’s restricted discovery configuration in the running process. The writable disk has one writer. Routine invitation changes do not edit a running VM’s disk from the host.
- A code registers one device. An enrolled device uses its own credentials and a signed authorization that remains valid until revoked. Install APK updates in place to preserve those credentials. The first connection after a legacy lease expires can verify the existing identity with the broker, using the same enrollment. Losing the local keys requires a replacement invitation.
- Revocation blocks future enrollment or removes the active peer. Wait for **hub confirmation**. A pending revocation is not a verified cutoff. Other peers retain their tunnels.
- The console associates a human-entered name with a serial, registration, renewals and coarse device activity. Protect that information. Existing copies, exports or screenshots cannot be recalled.

## Operations and recovery

### Previously documented Asterinas deployment

The older deployment path described here supervises an Asterinas VM running the Tor broker.
The VM reads a pinned PuzzleFS image. A small host bridge hands it UDP
traffic, and a host-side PDF worker renders requests. Direct UDP is the
preferred route; Tor can relay WireGuard traffic under the same enrollment
when UDP is unavailable. These details describe that Asterinas architecture
and its operator runtime, not the one-image Hermit guest. See the
[Hermit backend guide](../reader-hermit-pilot/deploy/hermit/reader-backend.md)
for the Hermit architecture, isolated rehearsal instructions, and the
remaining production prerequisites. A read-only Debian runtime inventory on
2026-12-28 found an active released Hermit bridge and Iroh relay, plus separate
v9 and v20 PWA pilot routes. That does not establish whether an Asterinas endpoint
still serves production elsewhere or which service owns production state.
Confirm the authoritative endpoint, writer, and state owner before any route
change. The gated Tailscale-only sequence and its stop conditions are in the
[Hermit cutover runbook](hermit-cutover-runbook.md); its source-service
assumptions still need operator confirmation.

Local management is authenticated with the installed operator key. Keep the dashboard socket private. Only the trusted proxy may supply identity headers. Keep backups, site configuration, the signing root, management seed, encrypted pending codes, invite vault key, service identity and state disk outside the repository and Nix store. Protect the Android signing key separately.

On Debian, the operator keeps names, serials, event history, pending actions, invite epochs and encrypted invitation records in the private embedded Turso database `reader-operator.db` inside the operator base directory. It starts no database listener and connects to no remote database. The first successful open imports existing `names.json` and `invite-epoch.json` state, then removes those legacy files. Keep the separately protected `invite.vault` key file alongside the database in private backups. A pending offline change is journaled in the database and must be reconciled against the stopped guest before the service is switched to live mode.

For an existing offline Asterinas deployment, make a consistent backup during
planned downtime and verify the backup hashes before migration. The
[offline migration helper](../headscale_mini/operator/src/bin/reader-enable-live.rs)
pins the management public key. Run it only against an offline copy under a
private directory; it does not stop or start system services. A Hermit
Tailscale-only cutover runbook is drafted, but its freeze, stop, state-transfer,
verification, route-switch and rollback steps have not been exercised. Do not
direct production traffic to Hermit on the basis of the build or lab smoke
alone. Review and rehearse the [Hermit cutover runbook](hermit-cutover-runbook.md)
and close the blockers in the [Hermit backend guide](../reader-hermit-pilot/deploy/hermit/reader-backend.md)
before a future route change. A parallel Hermit rehearsal must use disposable
state and different onion and WireGuard identities. Never run two guests with
the same live state or service identity.

After new invitations or revocations have been accepted, rolling the registry
back to an old backup can revive spent credentials. Preserve the current
operator event history and reconcile every later invitation, spent serial,
revocation, device enrollment, and route-profile update before resuming
enrollment. If the changes cannot be reconciled, leave enrollment frozen and
do not start a guest from the stale registry.

## What to check when reading stalls

| Observation | Next check |
| --- | --- |
| An existing reader works but a new pass stalls | Allow time for Arti to publish the updated descriptor. Check the Tor publication indicator separately from the signed local management status. |
| Reader shows Tor WireGuard relay | The current WireGuard packets are traveling over Tor. Access shows route refreshes separately from relayed reads. Open a fresh passage to test direct UDP again. |
| The catalog opens during a guest outage | The app can open its local cache. A previously uncached passage needs a running content hub and a usable transport. |
| Access remains pending | Refresh the console and retry the pending action using the same serial. Check signed confirmation and the generation applied by the hub. |
| User lost app data | Revoke the old serial and issue a new invitation. An APK download cannot restore device keys. |

For deployment rehearsals use isolated service identities and a disposable private test namespace. The repository includes systemd candidate templates for an isolated namespace, guest, and Unix-socket proxy in the [Hermit systemd pilot guide](../reader-hermit-pilot/deploy/systemd/README.md). The v12 rehearsal tested a guest restart with disposable state; at that time its units were not enabled at boot.

The current v20 PWA shell runs under a mount-bound systemd target as an isolated Hermit pilot. Its direct HTTPS route is tailnet-only on `:29443`; Tailscale HTTPS on port 443 maps `/reader/` and the Reader API paths to that same pilot. The default root and `:28443` route remain on v9. The shell and six checked assets match the current source by SHA-256. Anonymous session and protected API requests through both routes return the expected `401`. This confirms the pilot shell and route wiring only; it does not establish authenticated v20 reading or printing, or a production switch.

The authenticated isolated E2E used the v18 guest and snapshot with fresh disposable state in a private network namespace. It verified the browser session contract, invitation replay rejection, authenticated pinned catalog/library/passage access, and same-session recovery after restarting the guest. Five of the 20 acceptance gates passed; the other 15 were not run. A separate Chrome HTTPS probe verified Secure-cookie delivery and that JavaScript cannot read the HttpOnly cookie, but it used a synthetic certificate trusted only by its test profile. It did not verify the live Tailscale certificate or phone flow, render a PWA page, or invoke browser printing. The current browser remains at the invitation page, and the OnePlus did not answer a Tailscale ping during this check. No authenticated phone read or real print preview/PDF output has been verified. Guest seccomp acceptance, host reboot, volume restore, production-state recovery, and route rollback rehearsal also remain open.

The authoritative production endpoint and state owner are still unverified. Keep host-specific environment files, private routes, credentials, and production state outside the repository. Review the exact mount requirements, backup/restore, Tailscale Serve mapping, and rollback before any production route change.

The committed `tests/pwa_reader_print_reflow.py` separately passed in headless Chrome with deterministic synthetic reader rows. It exercises responsive reflow, line-level track pairing and English fit, portrait/landscape full-viewport reading with hidden controls, line and column spacing persistence, appearance profile and color-target behavior, print pagination, commentary footers at page bottoms (including oversized continuation), and fail-closed behavior for incomplete alignment. It also runs the service-worker activation handler against a mocked CacheStorage key list and confirms that activation removes prior Reader caches while preserving unrelated same-origin app caches. Its print hook is stubbed and it reports `pdfCreated: false`, so this verifies PWA pagination/layout logic rather than an actual browser print sheet or saved PDF.
