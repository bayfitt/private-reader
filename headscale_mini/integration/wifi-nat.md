# Disposable Android Wi-Fi NAT model

wifi-nat.py provides the remote-network side of the Android emulator gate.
Use the [Android lab runner](UDP-RENDEZVOUS.md) to run it inside tests/asterinas/live-net.sh's fresh network namespace,
after that wrapper has assigned the documentation-prefix addresses to lo.
The emulator and hub send UDP to loopback-bound user-space endpoints; the
helper does not change host networking and does not send packets outside the
namespace.

The hub binds its private sockets at 10.0.2.2:51820 and
[fd00:421::1]:51820. STUN reflects the hub's translated IPv4 endpoint as
192.0.2.20:52777; the old 192.0.2.20:51820 hint is a deliberate drop
endpoint. The phone maps to 198.51.100.2:45678 over IPv4. IPv6 uses the
documentation prefix on loopback and keeps the phone source port when it can
bind it. It is a synthetic routed-address case, not a public IPv6 network.

The NAT state admits peer traffic after both endpoints have sent a probe to the
other endpoint. The source tuple observed for the phone's STUN request must
match the tuple on its hub-facing datagrams; an address or port change is
counted and the datagram is rejected. The hub receives forwarded phone
datagrams from 198.51.100.2:45678, which its own recv_from telemetry should
verify. The helper's phone_public_tuple_sent counter means the forwarding
socket was bound to that expected tuple and sent a datagram; it is not a claim
that the application received it.

## Separate routed IPv6 control

In `routed6` mode, the Python helper only reflects the two original IPv6
addresses and ports. The test namespace routes IPv6 itself. The two dynamic
sets in `tests/asterinas/routed6.nft` track outbound permission independently,
each with a 30 second timeout. The test requires a first-direction drop,
nonzero passes each way and zero simulator forwards. Android still uses its
emulated Wi-Fi adapter. The public Internet carries the Tor exchange only.

## Run

Inside the network namespace, launch the helper and wait for its stats file to
contain "ready": true before starting the hub or emulator:

    python3 /wifi-nat.py \
      --mode normal \
      --stats /output/wifi-nat.json \
      --control /output/wifi-nat.control.json

The process prints one JSON readiness line after binding every fixed listener
and writing its initial stats file. --self-check runs the codec and NAT
invariant checks without binding any lab address:

    python3 /wifi-nat.py --self-check

Modes are normal, ipv4-only, offline, symmetric, and drop-first.
The Android gate also sets the `hub_address_only` control while keeping the
phone's endpoint-dependent mapping. It changes the hub filter from matching
address and source port to matching the address alone. In that scenario the
simulator must forward from the changed peer port and receive authenticated
hub traffic back at that port. This isolates filtering from mapping behavior.
symmetric blocks the phone's IPv6 path and gives only the phone a second IPv4
mapping for its peer flow: 198.51.100.2:45679. The hub keeps its normal
Comcast-style mapping at 192.0.2.20:52777. The phone's peer-flow tuple differs
from its STUN-reflected 198.51.100.2:45678 tuple, so the hub's allowed filter
rejects it. Setting endpoint_dependent alone applies this phone-only IPv4
mapping while leaving IPv6 enabled. The ipv4-only and offline modes block the
phone path while continuing to answer hub STUN requests. The other modes
select a single initial condition; a control file can change conditions while
the helper runs.

Replace the control file atomically with a JSON object containing any of:

    {
      "block_ipv6": false,
      "block_all": false,
      "endpoint_dependent": false,
      "hub_address_only": false,
      "wan_delay": false,
      "drop_first": false,
      "expire_epoch": 0
    }

Changing expire_epoch clears the learned phone tuple and both directional
filter states while preserving the hub's STUN binding. Set it to a new integer
for each simulated phone roaming event. Control changes are polled every
100 ms.

With `wan_delay` enabled the helper queues forwarded WireGuard datagrams
for 30 ms in each direction. The queue holds at most 4,096 datagrams,
counts overflow as a send error and drops outstanding frames when the
mapping expires. This adds 60 ms of round-trip delay without changing Tor
or STUN timing. It does not simulate cellular bandwidth, jitter or radio
handoff. The Android gate checks the delay counters and timed responses.

The private stats JSON is atomically refreshed no more often than every 200
ms, with immediate writes at readiness, a mapping expiration, and shutdown.
Its stable fields are ready, mode, controls, endpoints, ipv6_model,
ipv6_port_translated, nat_state, and counters. Important counters include:

- stun_requests.phone_v4, stun_requests.hub_v4 and matching stun_replies.*
  for STUN progress.
- phone_source_tuple_matches and phone_source_tuple_mismatches for strict
  comparison of the phone's STUN-observed and hub-facing source tuple.
- forwards.phone_to_hub, forwards.hub_to_phone, blocked_before_mapping,
  blocked.ipv4, and blocked.ipv6.
- symmetric_filter_drops and dropped_first_forward for the controlled
  symmetric-NAT and packet-loss cases.
- stale_hub_hint_packets and stale_hint_drops for packets to the stale
  static IPv4 endpoint.
- expire_events for phone roaming controls.
- delayed_frames for packets queued in the WAN timing case.

The helper does not report an application-level handshake as successful.
That evidence must come from the real Android client and hub logs. Hub STUN
request and reply counters should continue to increase in ipv4-only and
offline cases; those controls isolate phone reachability.
