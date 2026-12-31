# Hermit Reader systemd pilot templates

These unit files are operator-managed templates for an isolated Hermit Reader
pilot. They are not an instruction to change an existing production route.
They use a separate network namespace, guest, and private Unix-socket proxy.
The guest namespace has no default route; HTTPS is terminated by the operator's
tailnet gateway outside the guest.

The candidate guest unit opts into public, read-only Reader access. A Reader
visit no longer needs an invitation. The guest still serves only resources in
the snapshot's closed read allowlist, and PDF rendering accepts only the
validated print request shape. Session exchange remains available for existing
operator workflows; this flag does not enable the separate management listener
or change any existing route.

## Public Reader limits and proxy identity

With `--public-reader`, the guest applies an in-memory token bucket per client
IP: 90 Reader HTTP requests in the initial burst, refilling at 90 per minute;
PDF renders have a separate burst of 2 and refill one request every 15 seconds.
Print requests also consume the general Reader bucket. The guest keeps up to
4096 per-IP buckets; if that table is full, unknown IPs share a bounded
overflow bucket rather than evicting established clients. Rejected requests get
HTTP 429 and `Retry-After`. Existing global limits still cap the guest at 32
concurrent HTTP requests and one PDF render at a time. Restarting the guest
resets these in-memory limits; clients behind the same NAT share a quota.

Public PDF requests require same-origin browser provenance. HTTPS origins are
accepted for the tailnet PWA. HTTP origins are accepted for `localhost`,
`127.0.0.1`, and `[::1]` during local testing, and for Tailscale IPv4
addresses in `100.64.0.0/10` or valid `*.ts.net` names when the Origin and
Host authorities match exactly. Other remote HTTP origins are rejected. The
same-origin marker and Fetch Metadata check remain required, and invitation
exchange stays HTTPS-only.

Per-client limits depend on the trusted HTTPS proxy identity. Public mode is
accepted only with static IPv4 TAP networking. The Uhyve runner passes the
configured host-side TAP gateway as `--trusted-proxy-ip`, and the guest uses
`X-Forwarded-For` only when the TCP peer matches that address. Do not expose the
guest listener directly or put an untrusted proxy in front of it. The service
template remains a candidate deployment: it does not enable or alter a live
Tailscale Serve or Funnel route.

Use one Tailscale Serve proxy hop to the pilot socket. Tailscale Serve replaces
`X-Forwarded-For` with the connection source address at each proxy hop, so a
Serve-to-Serve chain can collapse all clients behind the second proxy into one
rate-limit key. On 2026-12-30, `tailscale serve status` showed the default
HTTPS Reader route and the `:29443` route both proxying directly to the pilot
socket. Recheck the Serve map after any route change and keep the default route
direct. See [Tailscale Serve's forwarded-header implementation](https://github.com/tailscale/tailscale/blob/main/ipn/ipnlocal/serve.go#L1133-L1145).

A tailnet-only HTTP route may be added beside HTTPS with Tailscale Serve. The
PWA accepts HTTP only from Tailscale IPv4 addresses or valid `*.ts.net` names;
the backend print guard requires the same exact Origin and Host. Remote HTTP
can read and browser-print but cannot install the service worker or work
offline. The systemd templates do not create or manage either Serve route.

## Unit roles

- The network-namespace unit creates loopback and the guest TAP interface,
  assigns operator-selected addresses, and verifies that the namespace has no
  default route. Partial setup is removed if startup fails.
- The guest unit starts the pinned Uhyve runner and Hermit guest with a
  read-only snapshot and separately provisioned durable state. It waits for
  required mounts and fails closed when configuration, paths, permissions, or
  the manifest digest do not match.
- The proxy unit creates a private Unix listener for the HTTPS gateway and
  forwards only to the guest's configured HTTP listener from inside the
  isolated namespace.
- The target orders and owns the namespace, guest, and proxy. Tie it to the
  encrypted data mount so services stop when the mount is unavailable.

Store the environment file referenced by the units outside the repository.
Make it root-owned and mode 0600. Keep private state directories mode 0700,
site keys and service identities separate from disposable test identities,
and the snapshot read-only. The templates do not provide unattended
decryption; an operator must unlock an encrypted volume before the mount-bound
target can start.

## Install and inspect

Install the unit files and setup helper using the host operator's deployment
procedure, then validate the units before enabling the target:

    sudo systemd-analyze verify reader-hermit-pilot-netns.service reader-hermit-pilot-guest.service reader-hermit-pilot-proxy.service reader-hermit-pilot.target

After reviewing the installed configuration and verifying the required
encrypted mount, the operator can enable the target:

    sudo systemctl daemon-reload
    sudo systemctl enable --now reader-hermit-pilot.target
    sudo systemctl status reader-hermit-pilot.target

Do not copy the example environment file unchanged. Its values are
placeholders; set the candidate runner, guest, snapshot, manifest digest,
state directory, network, and socket values from a private change record.

## Evidence boundary

Disposable-state rehearsals have exercised namespace creation, guest startup,
the private proxy, anonymous route denial, and guest-process restart. These
tests do not establish host-reboot recovery, encrypted-volume restore,
production-state transfer, single-writer cutover, physical-phone reading, or
real print output. A successful guest restart is not a production acceptance
result.

The PWA print layout places selected commentary in a page footer and hides
screen controls. Its headless fixture uses synthetic rows and commentary and
stubs the browser print call. Check actual browser print preview and pagination
during an authorized private canary. The server PDF route is separate from the
PWA browser-print flow.

For the gated change sequence and rollback requirements, see the
[Hermit cutover runbook](../../../docs/hermit-cutover-runbook.md).
