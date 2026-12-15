#!/bin/bash
set -Eeuo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PYTHONHOME=/usr

fail() {
    echo "firecracker-net lab: $*" >&2
    /bin/busybox poweroff -f || true
    exit 1
}

pass() { echo "PASS: $*"; }

mkdir -p /proc /sys /dev /run /tmp
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mount -t tmpfs -o mode=0755 tmpfs /run
mount -t tmpfs -o mode=1777 tmpfs /tmp
mkdir -p /run/netns /state

while IFS= read -r module; do
    [[ -n $module ]] || continue
    /bin/busybox insmod "$module" || fail "could not load kernel module $module"
done </modules.load

ip link set lo up
sysctl -q -w net.ipv4.ip_forward=1

if [[ -f /lab/live ]]; then
    [[ -e /sys/class/net/eth0 ]] || fail 'QEMU user-mode NIC is missing'
    ip link set eth0 down
    ip link set eth0 name wan0
    ip -4 addr add 172.20.0.1/24 dev wan0
    ip link set wan0 up
    ip -4 route add default via 172.20.0.2 dev wan0
fi

# The hub and relay peers exist only inside this throwaway QEMU guest.
ip netns add fc-hub
ip link add hub0 type veth peer name hubp1
ip link set hubp1 netns fc-hub
ip -4 addr add 10.30.0.1/24 dev hub0
ip link set hub0 up
ip netns exec fc-hub ip link set lo up
ip netns exec fc-hub ip -4 addr add 10.30.0.2/24 dev hubp1
ip netns exec fc-hub ip link set hubp1 up

ip netns add fc-relay
ip link add up0 type veth peer name rly0
ip link set rly0 netns fc-relay
ip -4 addr add 198.18.0.1/30 dev up0
ip link set up0 up
ip netns exec fc-relay ip link set lo up
ip netns exec fc-relay ip -4 addr add 198.18.0.2/30 dev rly0
ip netns exec fc-relay ip link set rly0 up
ip netns exec fc-relay ip -4 addr add 8.8.8.8/32 dev lo
ip netns exec fc-relay ip -4 route add default via 198.18.0.1 dev rly0
ip -4 route add 8.8.8.8/32 via 198.18.0.2 dev up0
ip -4 route add 1.1.1.1/32 via 10.30.0.2 dev hub0
ip -4 route add 192.168.0.0/16 via 198.18.0.2 dev up0
if [[ ! -f /lab/live ]]; then
    ip -4 route add default via 198.18.0.2 dev up0
fi

cat >/test/relays.txt <<'RELAYS'
8.8.8.8 443
1.1.1.1 443
RELAYS
printf '10.30.0.2 443\n' >/test/reject-private.txt
mkdir -m 0700 -p /run/firecracker-net

if rejection=$(/bin/bash /deploy/firecracker-net.sh create 2 up0 hub0 10.30.0.2 /test/reject-private.txt 0 0 2>&1); then
    fail 'private relay tuple was accepted'
fi
grep -Fq 'not a public IPv4 address' <<<"$rejection" || fail "private relay was rejected for the wrong reason: $rejection"
[[ ! -e /run/firecracker-net/vm-2 ]] || fail 'invalid relay attempt left a marker'
pass 'private relay address rejected before setup'

/bin/bash /deploy/firecracker-net.sh create 1 up0 hub0 10.30.0.2 /test/relays.txt 0 0
/bin/bash /deploy/firecracker-net.sh validate 1
ip netns exec fc-n1 ip neigh replace 10.203.1.2 lladdr 02:fc:00:00:01:02 nud permanent dev fct1

host_filter=$(nft list table inet fcf_1)
host_nat=$(nft list table ip fcn_1)
namespace_filter=$(ip netns exec fc-n1 nft list table inet fcf_1)
grep -Fq 'udp sport 9001 udp dport 51820' <<<"$host_filter" || fail 'host filter lacks the exact hub request tuple'
grep -Fq 'ct state established ip saddr 10.30.0.2 udp sport 51820' <<<"$host_filter" || fail 'host filter lacks the established hub reply tuple'
grep -Fq 'udp sport 9001 udp dport 51820' <<<"$namespace_filter" || fail 'namespace filter lacks the exact hub request tuple'
grep -Fq 'ct state established ip saddr 10.30.0.2 udp sport 51820' <<<"$namespace_filter" || fail 'namespace filter lacks the established hub reply tuple'
! grep -Eq 'dnat|prerouting' <<<"$host_nat" || fail 'inbound DNAT remains installed'
pass 'host and namespace rules contain only the pinned hub tuple; no DNAT chain'

ip netns exec fc-n1 /usr/bin/python3.13 /test/firecracker-net-packets.py tap-send \
    fct1 02:fc:00:00:01:02 02:fc:00:00:01:01 10.203.1.2 8.8.8.8 tcp 40000 443
sleep 0.2
tor_rules=$(nft list chain inet fcf_1 forward)
tor_nat=$(nft list chain ip fcn_1 postrouting)
grep -Fq 'iifname "fcvh1" oifname "up0" ip saddr 10.203.1.2 ip daddr . tcp dport @tor_relays counter packets 1' <<<"$tor_rules" || fail 'approved Tor tuple missed the host forward rule'
grep -Fq 'iifname "up0" oifname "fcvh1" ct state established ip saddr . tcp sport @tor_relays ip daddr 10.203.1.2 counter packets 1' <<<"$tor_rules" || fail 'established relay response missed the host return rule'
grep -Fq 'ip daddr . tcp dport @tor_relays counter packets 1' <<<"$tor_nat" || fail 'approved Tor tuple missed source NAT'
pass 'approved Tor TCP tuple traverses the host allowlist, NAT, and established return rule'

ip netns exec fc-hub /usr/bin/python3.13 /test/firecracker-net-packets.py hub-echo 10.30.0.2 51820 >/run/hub.log 2>&1 &
hub_pid=$!
sleep 0.2
if ! ip netns exec fc-n1 /usr/bin/python3.13 /test/firecracker-net-packets.py tap-roundtrip \
    fct1 02:fc:00:00:01:02 02:fc:00:00:01:01 10.203.1.2 10.30.0.2 udp 9001 51820; then
    cat /run/hub.log >&2
    ip netns exec fc-n1 nft list chain inet fcf_1 forward >&2
    nft list chain inet fcf_1 forward >&2
    nft list chain ip fcn_1 postrouting >&2
    fail 'authorized UDP reply did not reach TAP'
fi
wait "$hub_pid" || fail "isolated hub did not receive the update: $(cat /run/hub.log)"
pass 'guest UDP 9001 reaches only HUB_IP:51820 and its established reply reaches TAP'

drop_before=$(nft list chain inet fcf_1 forward | sed -n 's/.*iifname "fcvh1" counter packets \([0-9][0-9]*\).*/\1/p')
ns_drop_before=$(ip netns exec fc-n1 nft list chain inet fcf_1 forward | sed -n 's/.*iifname "fct1" counter packets \([0-9][0-9]*\).*/\1/p')
input_drop_before=$(nft list chain inet fcf_1 input | sed -n 's/.*iifname "fcvh1" counter packets \([0-9][0-9]*\).*/\1/p')
output_drop_before=$(nft list chain inet fcf_1 output | sed -n 's/.*oifname "fcvh1" counter packets \([0-9][0-9]*\).*/\1/p')

for packet in \
    '10.203.1.2 8.8.8.8 tcp 40001 444' \
    '10.203.1.2 10.30.0.2 udp 9001 51821' \
    '10.203.1.2 10.30.0.2 udp 9000 51820' \
    '10.203.1.2 10.30.0.3 udp 9001 51820' \
    '10.203.1.2 169.254.1.1 tcp 40002 22' \
    '10.203.1.99 10.30.0.2 udp 9001 51820' \
    '10.203.1.2 10.30.0.2 udp 9001 51820'; do
    read -r src dst proto sport dport <<<"$packet"
    mac=02:fc:00:00:01:02
    [[ $src == 10.203.1.2 ]] || mac=02:fc:00:00:01:99
    if [[ $dst == 10.30.0.2 && $proto == udp && $sport == 9001 && $dport == 51820 && $src == 10.203.1.2 ]]; then
        mac=02:fc:00:00:01:99
    fi
    ip netns exec fc-n1 /usr/bin/python3.13 /test/firecracker-net-packets.py tap-send \
        fct1 "$mac" 02:fc:00:00:01:01 "$src" "$dst" "$proto" "$sport" "$dport"
done

# This tuple is allowed at the namespace layer but its route exits through HUB_IF.
ip netns exec fc-n1 /usr/bin/python3.13 /test/firecracker-net-packets.py tap-send \
    fct1 02:fc:00:00:01:02 02:fc:00:00:01:01 10.203.1.2 1.1.1.1 tcp 40003 443

# Exercise host input/output independently from the namespace forwarding chain.
ip netns exec fc-n1 /usr/bin/python3.13 /test/firecracker-net-packets.py link-send \
    fcvn1 02:fc:00:00:01:99 ff:ff:ff:ff:ff:ff 10.203.1.2 169.254.1.1 tcp 40004 22
/usr/bin/python3.13 /test/firecracker-net-packets.py raw-send 10.30.0.2 10.203.1.2 51820 9001

ip netns exec fc-relay /usr/bin/python3.13 /test/firecracker-net-packets.py raw-send \
    10.30.0.2 10.203.1.2 51820 9001
drop_after=$(nft list chain inet fcf_1 forward | sed -n 's/.*iifname "fcvh1" counter packets \([0-9][0-9]*\).*/\1/p')
ns_drop_after=$(ip netns exec fc-n1 nft list chain inet fcf_1 forward | sed -n 's/.*iifname "fct1" counter packets \([0-9][0-9]*\).*/\1/p')
input_drop_after=$(nft list chain inet fcf_1 input | sed -n 's/.*iifname "fcvh1" counter packets \([0-9][0-9]*\).*/\1/p')
output_drop_after=$(nft list chain inet fcf_1 output | sed -n 's/.*oifname "fcvh1" counter packets \([0-9][0-9]*\).*/\1/p')
(( ${drop_after:-0} > ${drop_before:-0} )) || fail 'host forward drop counter did not increase for the wrong egress interface or spoofed reply'
(( ${ns_drop_after:-0} >= ${ns_drop_before:-0} + 7 )) || fail 'namespace filter did not drop all unapproved guest packets'
(( ${input_drop_after:-0} > ${input_drop_before:-0} )) || fail 'host input filter did not drop a guest-to-host packet'
(( ${output_drop_after:-0} > ${output_drop_before:-0} )) || fail 'host output filter did not drop a host-to-guest packet'
pass 'host, private LAN, wrong ports, spoofed guest source/MAC, and wrong-interface reply are dropped'

nft list chain ip fcn_1 postrouting | grep -Fq 'udp sport 9001 udp dport 51820 counter packets 1' || fail 'hub SNAT rule did not see exactly the authorized tuple'
pass 'hub SNAT is scoped to the one authorized UDP tuple'

/bin/bash /deploy/firecracker-net.sh cleanup 1
ip netns del fc-hub
ip netns del fc-relay

if [[ -f /lab/live ]]; then
    [[ -f /release/vmlinux && -f /release/initramfs.cpio.gz && -f /state/state.ext4 && -f /test/live-relays.txt ]] || fail 'live release, state disk, or relay allowlist is missing'
    /usr/bin/python3.13 /test/firecracker-net-packets.py hub-echo 10.30.0.2 51820 --loop >/run/hub-live.log 2>&1 &
    live_hub_pid=$!
    /bin/bash /deploy/firecracker-net.sh create 1 wan0 hub0 10.30.0.2 /test/live-relays.txt 0 0
    /bin/bash /deploy/firecracker-net.sh validate 1
    echo 'Starting the supplied release under nested KVM. Press Ctrl-C in the host terminal to stop the outer lab.'
    ip netns exec fc-n1 /usr/bin/qemu-system-x86_64 \
        -machine microvm,accel=kvm -cpu host -smp 1 -m 256 -nodefaults -no-reboot \
        -kernel /release/vmlinux -initrd /release/initramfs.cpio.gz \
        -append 'console=ttyS0 reboot=k panic=1 pci=off rdinit=/init loglevel=4 hsm.state=/dev/vda hsm.iface=eth0 hsm.ip=10.203.1.2 hsm.netmask=255.255.255.0 hsm.gateway=10.203.1.1' \
        -drive if=none,id=state,file=/state/state.ext4,format=raw \
        -device virtio-blk-device,drive=state \
        -netdev tap,id=net0,ifname=fct1,script=no,downscript=no \
        -device virtio-net-device,netdev=net0,mac=02:fc:00:00:01:02 \
        -serial stdio -monitor none
    /bin/bash /deploy/firecracker-net.sh cleanup 1 || true
    kill "$live_hub_pid" 2>/dev/null || true
fi

echo 'firecracker-net lab verification complete'
/bin/busybox poweroff -f
