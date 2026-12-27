# Hermit Reader systemd pilot candidate

These files are an **uninstalled candidate** for reboot-persistent lab operation.
They do not change the running `reader-hermit-v9-*` units, add a Tailscale
route, or select production state. The namespace and socket names are distinct
from the live v9 experiment.

## Files and settings

- `reader-hermit-pilot-netns.service` runs the setup helper as a oneshot unit
  and removes the namespace on an ordered stop.
- `setup-reader-hermit-pilot-netns.sh` creates `reader-hermit-pilot`, brings
  up loopback and `reader-pilot`, assigns `10.254.253.1/30`, and verifies
  that the namespace has no default route. Partial setup is removed on failure.
- `reader-hermit-pilot-guest.service` reads runner, ELF, snapshot, state, and
  manifest digest paths plus the required `UHYVE_BIN` executable from
  `/etc/reader-hermit-pilot/reader-hermit-pilot.env`.
  It invokes the existing `run-hermit-uhyve` wrapper with the same TAP/IP,
  storage mapping, state mapping, memory, and CPU settings as the lab guest.
  It restarts after clean or failed exits, with a five second delay and a
  systemd start limit.
- `reader-hermit-pilot-proxy.service` uses the verified
  `systemd-socket-activate --listen=... systemd-socket-proxyd` pattern, bound
  to a private mode-0700 runtime directory, and forwards to the guest's
  verified HTTP port 8081.
- `reader-hermit-pilot.env.example` contains placeholder paths only.

The netns unit's `ExecStart` refers to the setup helper at
`/usr/local/libexec/reader-hermit-pilot/setup-reader-hermit-pilot-netns.sh`.
The source tree does not contain that installed path. The optional environment
file is also not created here; with no completed environment file the guest
unit's `ExecStartPre` checks fail closed.

## Evidence and limits

The active v9 transient guest was launched with `ip netns exec readerhv9`, TAP
`rhv9tap`, host-side address `10.254.254.1/30`, guest address
`10.254.254.2`, no default route in the host namespace, and the existing
`run-hermit-uhyve` wrapper. The active proxy is
`ip netns exec readerhv9 systemd-socket-activate --listen=/run/private-reader-hermit-v9/backend.sock /lib/systemd/systemd-socket-proxyd 10.254.254.2:8081`.
The candidate mirrors those observed mechanics but uses a separate namespace,
subnet, TAP, and UDS path.

The candidate has not been installed or started. `systemd-analyze verify`
checks unit syntax only; it cannot prove TAP creation, Uhyve startup, restart
recovery, durable-state recovery, or Tailscale behavior. The environment file
must point to a pinned executable runner, the matching Hermit ELF, a read-only
snapshot with its `manifest.bin`, and independently provisioned disposable
pilot state. The runner itself enforces state mode 0700, required state files,
manifest digest, file-map restrictions, and a single-writer lock.

The namespace has no uplink, NAT, or default route. This candidate intentionally
does not expose HTTPS or configure Tailscale; a separate review and rehearsal
must cover the UDS handoff before any tailnet route is added.
