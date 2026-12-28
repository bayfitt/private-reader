# Hermit Reader systemd pilot candidate

These source templates run the separate tailnet pilot. The active v20 pilot
uses a read-only PWA snapshot and root-owned state on the encrypted Netac
volume. A tailnet-only HTTPS 443 `/reader/` path forwards to this pilot; the
default root and `:28443` route remain on v9. The pilot does not configure a
public Funnel.

## Files and settings

- `reader-hermit-pilot-netns.service` runs the setup helper as a oneshot unit
  and removes the namespace on an ordered stop.
- `setup-reader-hermit-pilot-netns.sh` creates `reader-hermit-pilot`, brings
  up loopback and `reader-pilot`, assigns the configured gateway address to
  the TAP inside a private `/30`, and verifies
  that the namespace has no default route. Partial setup is removed on failure.
- `reader-hermit-pilot-guest.service` reads runner, ELF, snapshot, state, and
  manifest digest paths plus the required `UHYVE_BIN` executable from
  `/etc/reader-hermit-pilot/reader-hermit-pilot.env`.
  It invokes the existing `run-hermit-uhyve` wrapper with the same TAP/IP,
  storage mapping, state mapping, memory, and CPU settings as the lab guest.
  It waits for the Nix store, guest install, snapshot, and durable state mounts
  before checking those paths, then restarts after clean or failed exits with
  a five second delay and a systemd start limit. `RequiresMountsFor=` covers
  the current Nix, encrypted Netac, and temporary paths used by this pilot.
- `reader-hermit-pilot-proxy.service` creates its Unix listener in the host
  namespace, which Tailscale Serve maps to the pilot route.
  `systemd-socket-activate` then starts `ip netns exec reader-hermit-pilot
  systemd-socket-proxyd`, which forwards to the guest's verified HTTP port 8081
  from the isolated namespace. The listener stays under the root-owned
  mode-0700 runtime directory.
- `reader-hermit-pilot.target` starts the namespace, guest, and proxy when
  `srv-netac.mount` becomes active. Enabling this target under the mount keeps
  startup tied to successful volume unlock and mount, instead of starting the
  private services directly from `multi-user.target`. The target also requires
  the mount, so the services stop with it.
- `reader-hermit-pilot.env.example` contains placeholder paths and network values only.

Install the three service units and network helper as described by the host
operator, then install the target and run `systemctl daemon-reload` followed by
`systemctl enable --now reader-hermit-pilot.target`. The service units have no
independent install target; systemd starts them through the mount-bound target.
Enabling the target creates the dependency below `srv-netac.mount`. The host
still requires the Netac LUKS passphrase before the encrypted volume can mount.
This arrangement starts the pilot after that unlock; it does not provide
unattended decryption.

The netns unit's `ExecStart` refers to the setup helper at
`/usr/local/libexec/reader-hermit-pilot/setup-reader-hermit-pilot-netns.sh`.
The source tree does not contain that installed path or the private
environment file. The Debian lab copy uses a root-owned, mode-0600 environment
file; with no completed environment file the guest unit's `ExecStartPre`
checks fail closed.

## Evidence and limits

The active v9 transient guest used a distinct namespace and TAP, a private
host/guest `/30`, no default route in its isolated namespace, and the existing
`run-hermit-uhyve` wrapper. Its active proxy follows the
`systemd-socket-activate` plus `systemd-socket-proxyd` pattern on a private
Unix socket.
The candidate mirrors those observed mechanics but uses a separate namespace,
subnet, TAP, and UDS path.

### Temporary systemd rehearsal (2026-12-27)

A prior revision of the candidate units and helper was temporarily installed
and started on Debian with fresh synthetic state under a new, root-owned
mode-0700 `/var/lib` directory. Later mount and network-address parameter
changes are not covered by that full runtime rehearsal. The environment pointed to a pinned
runner and Uhyve executable, the v11 guest ELF, and the read-only v11 snapshot
(manifest SHA-256
`bbfb9579536d7d9429879531e10b9cd0ea81c0d20e2b1a967c982dc5612127d0`). The
guest ELF SHA-256 was
`f84d8c8c604f57983ccf29bdfe3aa11fe7f6caedf50a9915c77bc96baca6083e`.

`systemd-analyze verify` passed for all three units. Systemd created the
separate namespace/TAP, launched Uhyve and the Unix-socket proxy, and the
namespace had no default route. Through that socket, `/reader/` returned 200,
the service worker contained
`private-reader-shell-v11-reflow-print-safety`, and a JSON print request with
no session returned 401. `headscale_mini check` and `check-pair` passed before
and after `systemctl restart reader-hermit-pilot-guest.service`; the same HTTP
checks passed after the restart.

That temporary installation, helper copy, environment file, namespace, and
synthetic state were removed. The existing v11 HTTPS lab route still returned
200 after cleanup. This rehearsal did not test a host
reboot, browser-session persistence, a production-state transfer, Tor
reachability, an authenticated Reader, or PDF rendering. The isolated
namespace intentionally has no uplink, NAT, or default route, and the
candidate does not provide outbound network access for Tor bootstrap.

The environment file must point to a pinned executable runner, the matching
Hermit ELF, a read-only snapshot with its `manifest.bin`, independently
provisioned state, and the operator-selected private gateway and guest
addresses. Keep that file root-owned and mode 0600. The runner enforces state
mode 0700, required state files, manifest digest, file-map restrictions, and a
single-writer lock.

The namespace has no uplink, NAT, or default route. Tailnet HTTPS terminates on
Debian and reaches the guest through a private Unix socket; only the proxy's
upstream connection enters the isolated namespace. This lab network does not
provide outbound connectivity for Tor bootstrap.


### v12 systemd and tailnet HTTPS rehearsal (2026-12-28)

The current unit templates were installed with a root-owned private environment
file and started with the pinned v12 guest, snapshot, and root-owned disposable
`/tmp` state. The isolated namespace had the configured TAP and no default
route. The guest and Unix-socket proxy started under systemd; `/reader/` returned
200 and an anonymous request to `/api/print/v1/render` returned 401. After
`systemctl restart reader-hermit-pilot-guest.service`, the systemd units stayed
active and the tailnet HTTPS route returned 200 again. The existing v9 root and
`:28443` routes also returned 200 after the rehearsal. At the time of this
v12 rehearsal, the unit files were not enabled at boot; see the v14 status
below for the current mount-bound target state.

This verifies the v12 systemd unit path and guest-process restart with
disposable state only. It does not verify host reboot, durable-volume restore,
authenticated session recovery in this unit run, authenticated server-side PDF
output, real browser print output, or phone installation. A separate earlier
manual HTTPS/API check was recorded as retaining a session across a transient
guest restart, but it has no structured receipt and is not accepted as a
release gate. Host-specific names, addresses, ports, and credentials are not
included in this public guide.

### Historical v14 tailnet PWA refresh and mount-bound pilot (2026-12-29)

The current PWA source is published at `bayfitt/private-reader` commit
`4a0aa9ac148a3b0fdff44f2212b8ff885781e080`. A new read-only shell snapshot was
refreshed from the verified v13 snapshot with the exact 15 allowlisted PWA
objects. Export verification preserved all backend maps and counts across
3,782 shards. Its manifest SHA-256 is
`bd63f98c0dc1ceda38c9ddd279eb3551a463816fd0e414e074f44a8d48f01259`; the v13
snapshot remains available for rollback.

The active pilot guest and proxy were restarted with the v14 snapshot. The
tailnet HTTPS route returned 200 with certificate verification enabled. The
served HTML and JavaScript hashes matched the committed source, and the service
worker reported `private-reader-shell-v14-hebrew-print-parity`. The existing
v9 `:28443` route continued to respond with its prior redirect. The browser
print-layout fixture passed exact synthetic Hebrew/transliteration row pairing
and commentary footer continuation checks; `window.print()` was stubbed, so no
PDF or real browser print preview was produced.

The opt-in isolated Chrome E2E probe also passed the browser Secure/HttpOnly
cookie gate with synthetic state: Chrome sent the session cookie on a follow-up
authenticated request and page JavaScript could not read it. This probe used
loopback TLS and a disposable test certificate; it does not verify the live
Tailscale certificate chain or the PWA's authenticated screens. The Reader PWA
was installed and launched from its home-screen icon in an Android 16 emulator
through the anonymous route; authenticated reading and printing remain
unverified there.

The latest isolated v14 E2E run restarted the guest process with the same
synthetic state and original browser cookie. The second boot returned session
status `204` and authenticated catalog, PWA library, and Genesis 1:1 reads.
This verifies guest-process restart recovery in the lab; host reboot and
production-state restore are still unverified.

The mount-bound target is enabled under `srv-netac.mount` and active. It was
started while the volume was mounted; the target and all three pilot units
reported active afterward, and the tailnet route remained healthy. Static unit
validation and target activation are not a host-reboot test. Since LUKS has no
key file configured, a reboot still needs an operator to unlock Netac before
the pilot can start. Real private-edition transliteration accuracy,
authenticated phone/emulator reading and print, host restart and state restore,
and the remaining transport/security gates are still unverified.
