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

The repository contains both a Hermit backend and older Asterinas deployment
support. Treat the established production endpoint as authoritative until the
operator has privately identified its route, active writer, and state owner.
A Hermit build or isolated pilot does not by itself change that deployment.

The operator console uses its local embedded Turso database. It does not start
a database listener or connect to a remote database. Keep the database, invite
vault key, pending operations, service identity, signing material, and state
disk in private operator-managed storage, outside the repository and build
store. Protect backups and Android signing keys separately.

Before migrating an existing service, make a consistent encrypted backup and
rehearse a restore with a disposable copy. Verify the inventory, file
ownership, permissions, identity continuity, and single-writer behavior. An
older registry can revive spent invitations. Reconcile every later invitation,
spent serial, revocation, device enrollment, and route-profile update before
resuming from a restored state. If reconciliation is uncertain, keep
administrative writes frozen.

The Hermit pilot uses a separate state directory and service identities. Its
Tailscale-only HTTPS route is a canary path. The v21 shell passed a 30-sample
health soak, and an isolated current-source guest test passed authenticated
catalog and passage reads, Secure/HttpOnly cookie behavior, and restart
recovery with disposable state. Through the live HTTPS proxy, missing
same-origin provenance returned 403 and the correct headers with a
nonexistent invitation returned 401. This confirms proxy forwarding and the
request guard, but not a successful authenticated exchange through the live
route. The PWA fixture uses synthetic rows and commentary and stubs the
browser print call; it creates no PDF. There is no verified authenticated
phone read or real print preview yet. Do not use pilot evidence as production
approval.

The same-origin session routes require HTTPS Origin and
X-Private-Reader-Request: same-origin. If Sec-Fetch-Site is present, it must
equal same-origin. Logout also requires a JSON empty object. The backend does
not enable cross-origin CORS. Test these requests through the exact HTTPS
proxy before enabling the candidate for readers.

Before any production route change, complete the [Hermit cutover
runbook](hermit-cutover-runbook.md): identify the authoritative endpoint and
state owner, record the private change values, rehearse backup and restore,
prove only one writer can mutate state, verify authenticated reading and real
print preview, and test rollback. Keep the established service and route
unchanged until the change owner approves a fully rehearsed canary.

## What to check when reading stalls

| Observation | Next check |
| --- | --- |
| A previously opened section works but a new one stalls | Confirm that the content service and an allowed transport are healthy; cached content can open while an uncached passage cannot. |
| Access remains pending | Reopen the operator console and retry the same pending operation with its original identifier. Do not create a second invitation to resolve an uncertain request. |
| Invitation redemption returns an origin error | Open the link at the exact Reader HTTPS origin and retry there. The app preserves the invitation attempt on this response. |
| Sign-out returns an origin error | Reopen the Reader at its exact HTTPS origin and retry. The browser keeps its current UI state until the backend confirms sign-out. |
| A user loses local app keys | Revoke the old device identity and issue a replacement invitation. An APK download cannot restore device keys. |
| The pilot route fails after a guest restart | Inspect the guest and proxy health before restarting either. Preserve the prior guest/snapshot pair for rollback. |

For isolated rehearsal, use disposable state and different service identities.
The systemd templates and [Hermit backend guide](../reader-hermit-pilot/deploy/hermit/reader-backend.md)
describe the lab boundary and acceptance evidence. A process restart is not a
host-reboot or durable-volume restore test.
