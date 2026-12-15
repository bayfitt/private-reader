#!/usr/bin/env bash
# Only run inside live-net's fresh private network and bwrap mount namespaces.
set -euo pipefail
umask 077
[[ $(id -u) == 0 && $(awk '{print $3}' /proc/self/uid_map) == 1 ]]
[[ -x /fixture/wireguard-go && -e /fixture/seed && -d /corpus ]]
[[ $(stat -f -c %T /run) == tmpfs && $(stat -f -c %T /tmp) == tmpfs && $(readlink /var/run) == /run ]]
ip -4 addr show guest | grep -q '10.0.2.2/24'
# The reference peer's socket, addresses and key material all disappear
# with this namespace. Only a fixed IP pair can exchange test traffic.
setpriv --bounding-set=-setpcap --no-new-privs /fixture/wireguard-go -f wg-check >/tmp/wg.log 2>&1 &
wg=$!
trap 'kill "$wg" 2>/dev/null || :; wait "$wg" || :' EXIT
for _ in {1..100}; do [[ -S /run/wireguard/wg-check.sock ]] && break; kill -0 "$wg"; sleep .03; done
[[ -S /run/wireguard/wg-check.sock ]]
ip address add 100.64.0.2/32 dev wg-check
ip link set dev wg-check mtu 1200 up
ip route add 100.64.0.1/32 dev wg-check
# The operator test, hub, VM and HTTP checks have no capabilities.
setpriv --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs "$@"
