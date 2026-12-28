# Hermit Reader systemd pilot candidate

These are source templates for reboot-persistent lab operation. A copy is
installed and running on the Debian lab host with the pinned v12 guest and
disposable state. It is not enabled at boot or configured for production. The
v9 units remain unchanged; the separate v12 tailnet test route now uses this
candidate's Unix-socket proxy.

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
  a five second delay and a systemd start limit. If the environment file uses
  different mount-backed paths, update `RequiresMountsFor=` in the unit to
  cover those exact paths before enabling it.
- `reader-hermit-pilot-proxy.service` uses the verified
  `systemd-socket-activate --listen=... systemd-socket-proxyd` pattern, bound
  to a private mode-0700 runtime directory, and forwards to the guest's
  verified HTTP port 8081.
- `reader-hermit-pilot.env.example` contains placeholder paths and network values only.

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
Debian and reaches the guest through the host's private Unix-socket proxy. This
lab network does not provide outbound connectivity for Tor bootstrap.


### v12 systemd and tailnet HTTPS rehearsal (2026-12-28)

The current unit templates were installed with a root-owned private environment
file and started with the pinned v12 guest, snapshot, and root-owned disposable
`/tmp` state. The isolated namespace had the configured TAP and no default
route. The guest and Unix-socket proxy started under systemd; `/reader/` returned
200 and an anonymous request to `/api/print/v1/render` returned 401. After
`systemctl restart reader-hermit-pilot-guest.service`, the systemd units stayed
active and the tailnet HTTPS route returned 200 again. The existing v9 root and
`:28443` routes also returned 200 after the rehearsal. The unit files are not
enabled at boot.

This verifies the v12 systemd unit path and guest-process restart with
disposable state only. It does not verify host reboot, durable-volume restore,
authenticated session recovery in this unit run, authenticated server-side PDF
output, real browser print output, or phone installation. A separate earlier
manual HTTPS/API check was recorded as retaining a session across a transient
guest restart, but it has no structured receipt and is not accepted as a
release gate. Host-specific names, addresses, ports, and credentials are not
included in this public guide.
