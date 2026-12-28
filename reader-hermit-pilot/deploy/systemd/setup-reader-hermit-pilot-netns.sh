#!/usr/bin/env bash
set -euo pipefail

ip=/usr/bin/ip
netns=reader-hermit-pilot
tap=reader-pilot
gateway=${READER_HERMIT_PILOT_GATEWAY:-}
if [[ -z $gateway ]]; then
    printf 'READER_HERMIT_PILOT_GATEWAY must be set in the private environment file\n' >&2
    exit 1
fi
if ((${#tap} > 15)); then
	printf 'TAP name exceeds Linux IFNAMSIZ limit: %s\n' "$tap" >&2
	exit 1
fi
created=0
ready=0

cleanup_partial_setup() {
	status=$?
	trap - EXIT
	if ((created && !ready)); then
		"$ip" netns delete "$netns" || true
	fi
	exit "$status"
}
trap cleanup_partial_setup EXIT

# Keep this pilot namespace isolated: its TAP peer has no uplink or default route.
"$ip" netns add "$netns"
created=1
"$ip" -n "$netns" link set dev lo up
"$ip" netns exec "$netns" "$ip" tuntap add dev "$tap" mode tap
"$ip" -n "$netns" address add "$gateway/30" dev "$tap"
"$ip" -n "$netns" link set dev "$tap" up

default_route=$("$ip" -n "$netns" route show default)
if [[ -n $default_route ]]; then
	printf 'unexpected default route in %s: %s\n' "$netns" "$default_route" >&2
	exit 1
fi

ready=1
