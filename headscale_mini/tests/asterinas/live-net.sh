#!/usr/bin/env bash
# Run a single disposable Firecracker lab. Slirp opens outbound sockets only.
# The host's route table, firewall, sysctls and interfaces are never changed.
set -euo pipefail
umask 077
export PATH="/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
here=$(dirname "$(realpath "$0")")
if [[ ${1:-} == --inside ]]; then
    shift
    # A direct invocation outside a fresh unshare must fail before any writes.
    [[ "$(readlink /proc/self/ns/net)" != "$(readlink /proc/$PPID/ns/net)" ]]
    [[ "$(readlink /proc/self/ns/user)" != "$(readlink /proc/$PPID/ns/user)" ]]
    [[ "$(id -u)" == 0 && $(ip -o link show | wc -l) == 1 ]]
    sync=$1; shift
    touch "$sync/child"
    for _ in {1..200}; do [[ -f $sync/ready ]] && break; sleep 0.05; done
    [[ -f $sync/ready ]]
    ip link show uplink >/dev/null
    ip link set lo up
    ip tuntap add dev guest mode tap user 0
    ip address add 10.0.2.2/24 dev guest
    ip link set guest up
    # No arbitrary guest access to the LAN, metadata endpoints or host.
    nft -f - <<'NFT'
table inet readerlab {
  set nonglobal {
    type ipv4_addr
    flags interval
    elements = { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.0.2.0/24, 192.168.0.0/16, 198.18.0.0/15, 198.51.100.0/24, 203.0.113.0/24, 224.0.0.0/3 }
  }
  chain input {
    type filter hook input priority filter; policy drop;
    iifname "lo" accept
    iifname "uplink" ct state established,related accept
  }
  chain forwarding {
    type filter hook forward priority filter; policy drop;
    iifname "uplink" oifname "guest" ip daddr 10.0.2.15 ct state established,related counter accept
    iifname "guest" ip daddr @nonglobal counter drop
    iifname "guest" oifname "uplink" ip saddr 10.0.2.15 meta l4proto tcp counter accept
  }
  chain output {
    type filter hook output priority filter; policy drop;
    oifname "lo" accept
    oifname "uplink" ip daddr @nonglobal drop
    oifname "uplink" meta l4proto tcp accept
  }
  chain nat {
    type nat hook postrouting priority srcnat; policy accept;
    oifname "uplink" ip saddr 10.0.2.15 masquerade
  }
}
NFT
    if [[ ${5:-} != --single-guest ]]; then
        # The split-guest tests have one local test hub on the lab gateway.
        nft -f - <<'NFT'
add rule inet readerlab input iifname "guest" ip saddr 10.0.2.15 ip daddr 10.0.2.2 udp sport 9000 udp dport 51820 counter accept
add rule inet readerlab input iifname "guest" ip saddr 10.0.2.15 ip daddr 10.0.2.2 udp sport 32768-60999 udp dport 51820 counter accept
add rule inet readerlab output oifname "guest" ip daddr 10.0.2.15 udp sport 51820 udp dport 9000 accept
add rule inet readerlab output oifname "guest" ip saddr 10.0.2.2 ip daddr 10.0.2.15 udp sport 51820 udp dport 32768-60999 ct state established counter accept
NFT
    fi
    echo 1 > /proc/sys/net/ipv4/ip_forward
    print_worker_pid=
    print_ipc_dir=
    cleanup_inside() {
        if [[ -n $print_worker_pid ]]; then
            kill -TERM "$print_worker_pid" 2>/dev/null || :
            wait "$print_worker_pid" 2>/dev/null || :
        fi
        if [[ -n $print_ipc_dir ]]; then rm -rf -- "$print_ipc_dir"; fi
        nft list table inet readerlab > "$sync/counters"
    }
    trap cleanup_inside EXIT
    # No network configuration privileges survive into Firecracker or the test client.
    # A mapped uid sees the host's / as nobody. Provide a private root owned
    # by uid 0 in the namespace so Arti can enforce its normal path checks.
    # Only the disposable output directory is a writable host filesystem.
    candidate=$(realpath "$1"); build=$(realpath "$2"); cli=$(realpath "$3"); out=$(realpath "$4")
    shift 4
    program=live-guest.py
    role=/client
    mounts=()
    print_env=()
    entry=(/usr/bin/setpriv --no-new-privs)
    if [[ ${1:-} == --single-guest ]]; then
        [[ ( $# == 7 || ( $# == 8 && $8 == --check-reconnect ) ) &&
           -x $2 && -d $3 && $4 =~ ^[a-f0-9]{64}$ && $5 =~ ^[a-f0-9]{64}$ && -x $6 && -x $7 ]]
        program=single-guest.py
        mounts=(--ro-bind "$(realpath "$2")" /hub --ro-bind "$(realpath "$3")" /corpus
                --ro-bind "$(realpath "$6")" /mint --ro-bind "$(realpath "$7")" /packer)
        set -- /hub /corpus "$4" "$5" /mint /packer "${@:8}"
    elif [[ ${1:-} == --android-lab ]]; then
        [[ $# == 6 && -d $2 && $3 =~ ^[a-f0-9]{64}$ && -d $4 && -x $5/emulator/emulator && -x $5/platform-tools/adb ]]
        [[ $6 == boot || $6 == full || $6 == native || $6 == wifi || $6 == routed6 || $6 == arti-text ]]
        program=android_lab.py
        role=/hub
        # Simulated external v6 destination on private loopback. The guest
        # cannot reach any host gateway or external UDP destination.
        ip -6 address add 2001:db8:421::1/128 dev lo nodad
        mounts=(--ro-bind "$(realpath "$2")" /corpus --ro-bind "$(realpath "$4")" /kit
                --ro-bind "$(realpath "$5")" /sdk --tmpfs /dev/shm --symlink /run /var/run)
        if [[ $6 == full ]]; then
            worker=${READER_PRINT_WORKER:-$(dirname "$cli")/reader-print}
            if [[ -n ${READER_PRINT_WORKER:-} ]]; then
                [[ -f $worker && -x $worker ]] || { echo 'READER_PRINT_WORKER must name an executable reader-print file' >&2; exit 2; }
            elif [[ ! -f $worker || ! -x $worker ]]; then
                worker=
            fi
            if [[ -n $worker ]]; then
                worker=$(realpath "$worker")
                print_ipc_dir=$(mktemp -d "$sync/print-ipc.XXXXXXXX")
                chmod 700 "$print_ipc_dir"
                bwrap --die-with-parent --unshare-pid --unshare-net --clearenv \
                    --cap-drop ALL --ro-bind "$worker" /reader-print \
                    --ro-bind "$(realpath "$2")" /corpus --bind "$print_ipc_dir" /ipc \
                    --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run \
                    --setenv HOME /tmp --chdir /tmp \
                    /reader-print unix "$3" >"$out/print-worker.log" 2>&1 &
                print_worker_pid=$!
                for _ in {1..200}; do
                    [[ -S $print_ipc_dir/print.sock ]] && break
                    kill -0 "$print_worker_pid" 2>/dev/null || break
                    sleep 0.05
                done
                [[ -S $print_ipc_dir/print.sock ]] || { echo 'isolated print worker failed to bind its private socket' >&2; exit 1; }
                mounts+=(--bind "$print_ipc_dir" /ipc --symlink /ipc/print.sock /print.sock)
                print_env=(--setenv READER_PRINT_GATE 1)
            fi
        fi
        if [[ $6 == wifi || $6 == routed6 ]]; then
            # All test addresses live only in this new namespace. Even if
            # the simulator fails, no UDP traffic can leave via uplink.
            for ip4 in 192.0.2.7 192.0.2.5 192.0.2.20 198.51.100.2; do
                ip addr add "$ip4/32" dev lo
            done
            for ip6 in 2001:db8:421::7 2001:db8:421::5 2001:db8:421::2 fd00:421::1; do
                ip -6 address add "$ip6/128" dev lo nodad
            done
            # Loopback normally chooses the destination itself as source.
            # Give the Wi-Fi emulator one stable egress IP for both peers.
            for dst in 192.0.2.5 192.0.2.20; do
                ip route change table local local "$dst/32" dev lo src 192.0.2.7
            done
            for dst in 2001:db8:421::5 2001:db8:421::1; do
                ip -6 route del table local local "$dst/128" dev lo
                ip -6 route add table local local "$dst/128" dev lo src 2001:db8:421::7
            done
            mounts+=(--ro-bind "$here/../../integration/wifi-nat.py" /wifi-nat.py)
            if [[ $6 == routed6 ]]; then
                nft -f "$here/routed6.nft"
            fi
        fi
        set -- /corpus "$3" "$6"
    elif [[ ${1:-} == --servers-only ]]; then
        [[ ( $# == 3 || $# == 5 ) && -d $2 && $3 =~ ^[a-f0-9]{64}$ ]]
        program=servers.py
        role=/hub
        mounts=(--ro-bind "$(realpath "$2")" /corpus)
        if [[ $# == 5 ]]; then
            [[ -x $4/seed && -x $4/wireguard-go && -f $5 ]]
            mounts+=(--ro-bind "$(realpath "$4")" /fixture --ro-bind "$(realpath "$5")" /golden.json
                     --symlink /run /var/run --cap-add CAP_NET_ADMIN --cap-add CAP_SETPCAP)
            entry=(/usr/bin/bash /tests/wire-fixture.sh)
            nft insert rule inet readerlab input iifname wg-check ip saddr 100.64.0.1 ip daddr 100.64.0.2 tcp sport 8080 counter accept
            nft insert rule inet readerlab output oifname wg-check ip saddr 100.64.0.2 ip daddr 100.64.0.1 tcp dport 8080 counter accept
        fi
        set -- /corpus "$3"
    fi
    bwrap --die-with-parent --unshare-pid --clearenv --setenv PATH /usr/bin:/usr/sbin \
        --cap-drop ALL --ro-bind /usr /usr --symlink usr/lib /lib \
        --symlink usr/lib64 /lib64 --symlink usr/bin /bin --symlink usr/sbin /sbin \
        --ro-bind /etc /etc --proc /proc --ro-bind /sys /sys --dev /dev \
        --dev-bind /dev/kvm /dev/kvm --dev-bind /dev/net/tun /dev/net/tun \
        --tmpfs /tmp --tmpfs /run --setenv HOME /tmp --chdir /tmp \
        --ro-bind "$here" /tests --ro-bind "$candidate" /candidate \
        --ro-bind "$build" /build --ro-bind "$cli" "$role" "${mounts[@]}" --bind "$out" /output \
        "${print_env[@]}" "${entry[@]}" /usr/bin/python3 -B /tests/"$program" \
        /candidate /build "$role" /output "$@"
    if [[ $program == android_lab.py && ${3:-} == routed6 ]]; then
        nft -j list counters table ip6 reader6 > "$out/ipv6.json"
        # Inspect counters after the capability-free test process has exited.
        python3 -I -B - "$out/ipv6.json" <<'PY'
import json, sys
counts = {c["name"]: c["packets"] for rule in json.load(open(sys.argv[1]))["nftables"]
          if (c := rule.get("counter"))}
print("IPv6 stateful gate", counts)
if min(counts["hub_ok"], counts["phone_ok"], counts["hub_first_drop"] + counts["phone_first_drop"]) <= 0:
    raise SystemExit("missing independent IPv6 filtering evidence")
PY
    fi
    exit
fi
[[ $# -ge 4 ]] || { echo 'usage: live-net.sh CANDIDATE_DIR BUILD_DIR CLIENT_OR_HUB OUT [--bootstrap-only|--restart|--single-guest HUB SNAPSHOT MANIFEST_SHA256 PASSAGE_SHA256 MINT PACKER [--check-reconnect]|--servers-only SNAPSHOT SHA256 [FIXTURE_DIR GOLDEN]|--android-lab SNAPSHOT SHA256 KIT SDK boot/full/native/wifi/routed6/arti-text]' >&2; exit 2; }
[[ $(id -u) != 0 ]] || { echo "Run without sudo" >&2; exit 1; }
out=$(realpath -m "$4")
mkdir "$out"
sync=$(mktemp -d "$out/.control.XXXXXXXX")
p=; slirp=
finish() {
    if [[ -n $p ]]; then kill -TERM -- "-$p" 2>/dev/null || :; wait "$p" || :; fi
    if [[ -n $slirp ]]; then kill "$slirp" 2>/dev/null || :; wait "$slirp" || :; fi
    if [[ -f $sync/counters ]]; then cp "$sync/counters" "$out/counters.nft"; fi
}
trap finish EXIT
trap 'exit 130' INT TERM
setsid unshare --user --map-root-user --net -- "$here/live-net.sh" --inside "$sync" "$@" &
p=$!
for _ in {1..200}; do [[ -f $sync/child ]] && break; kill -0 "$p"; sleep 0.05; done
[[ -f $sync/child && $(readlink "/proc/$p/ns/net") != "$(readlink /proc/self/ns/net)" ]]
slirp4netns --configure --mtu 1500 --cidr 10.0.3.0/24 --disable-host-loopback --disable-dns \
    --enable-seccomp --ready-fd 3 "$p" uplink 3>"$sync/up" >"$out/slirp.log" 2>&1 &
slirp=$!
for _ in {1..180}; do [[ -s $sync/up ]] && break; kill -0 "$slirp"; sleep 0.05; done
[[ -s $sync/up ]]
touch "$sync/ready"
wait "$p"
p=
