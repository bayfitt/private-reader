# Operating one Reader site

## Share an installation

1. Keep the console behind the operator’s authenticated, private access proxy. Open **Create an invitation**, enter an optional name, then choose **Issue a pass**.
2. Choose **Copy code**. Send the [APK link](https://github.com/bayfitt/private-reader/releases/latest/download/Private-Reader.apk) and the code privately. The link is safe to reuse. The code grants the first successful enrollment.
3. The recipient pastes the whole code on first launch. Compare the serial in **Settings → Access** with the invitation record. The console also supports renaming and revocation.

Use the public download above only for its matching site. A different operator must build with their own public pins, sign the APK with their own Android key, and point the console at that download.

## What each action does

- The operator saves an encrypted pending invitation and serial before asking the broker to commit it. If an acknowledgment is lost, **Check again** uses the saved operation. Do not mint a second code to resolve an uncertain first request.
- The broker authenticates the request, updates the durable registry and refreshes Arti’s restricted discovery configuration in the running process. The writable disk has one writer. Routine invitation changes do not edit a running VM’s disk from the host.
- A code can register one device. After registration the device uses its own credentials and a renewable lease. Losing the local keys requires a replacement invitation. A shared APK update preserves them when installed in place.
- Revocation blocks future enrollment or removes the active peer. Wait for **hub confirmation**. A pending revocation is not a verified cutoff. Other peers retain their tunnels.
- The console associates a human-entered name with a serial, registration, renewals and coarse device activity. Protect that information. Existing copies, exports or screenshots cannot be recalled.

## Operations and recovery

The [runtime](../headscale_mini/operator/src/bin/reader-runtime.rs) supervises the broker and the separate content path. Local management is authenticated with the installed operator key. Keep the dashboard socket private. Only the trusted proxy may supply identity headers. Keep backups, site configuration, the signing root, management seed, encrypted pending codes, invite vault key, service identity and state disk outside the repository and Nix store. Protect the Android signing key separately.

For an existing offline deployment, make a consistent backup during planned downtime and verify the backup hashes before migration. The [offline migration helper](../headscale_mini/operator/src/bin/reader-enable-live.rs) pins the management public key. Run it only against an offline copy under a private directory. It will not stop or start system services. Boot the candidate with its own matching root manifest pin, preserve existing identities and compare the catalog and signed status. If commissioning fails, stop the failed instance and roll back the matching binaries, pins and offline state together. Never start a backup with the same live service identity.

After new invitations or revocations have been accepted, rolling the registry back to an old backup can revive spent credentials. Reconcile later operations before resuming enrollment.

## What to check when reading stalls

| Observation | Next check |
| --- | --- |
| An existing reader works but a new pass stalls | Allow time for Arti to publish the updated descriptor. Check the Tor publication indicator separately from the signed local management status. |
| Reader shows Tor WireGuard relay | Direct UDP did not establish a usable route. Test a fresh passage and inspect the route in Access. A saved screen alone is inconclusive. |
| The catalog opens with a broker outage | Check that a previously unopened passage loads. A valid cached lease still needs the Hermit hub and a usable direct route. |
| Access remains pending | Refresh the console and retry the pending action using the same serial. Check signed confirmation and the generation applied by the hub. |
| User lost app data | Revoke the old serial and issue a new invitation. An APK download cannot restore device keys. |

For deployment rehearsals use isolated service identities and a disposable private test namespace. The host-specific service unit, disk preflight and console proxy are examples. Configure them for your own filesystem and private identity boundary before use.
