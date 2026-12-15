#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

STATE_DIR=/run/firecracker-net
MARKER_PREFIX=firecracker-net-v1

usage() {
    cat <<'USAGE'
Usage:
  firecracker-net.sh create ID UPLINK_IF HUB_IF HUB_IPV4 RELAY_FILE TAP_UID TAP_GID
  firecracker-net.sh validate ID
  firecracker-net.sh cleanup ID

RELAY_FILE contains one approved public IPv4 address and TCP port per line:
  IPv4 TCP_PORT
Blank lines and # comments are ignored. Hostnames, CIDRs, and ranges are rejected.
These exact tuples are the only guest TCP destinations allowed through UPLINK_IF.

ID is a unique integer from 1 through 254. create prints shell-safe KEY=VALUE
lines for NETNS, TAP, GUEST_IPV4, GATEWAY_IPV4, GUEST_MAC, and HOST_VETH.
USAGE
}

fail() { printf 'firecracker-net: %s\n' "$*" >&2; exit 1; }

need_root() { (( EUID == 0 )) || fail 'must run as root'; }

check_tools() {
    local tool
    for tool in ip nft sysctl stat mkdir rm; do
        command -v "$tool" >/dev/null 2>&1 || fail "missing command: $tool"
    done
}

set_names() {
    local id=$1 n hex
    [[ $id =~ ^[1-9][0-9]{0,2}$ ]] || fail 'ID must be an integer from 1 through 254'
    n=$((10#$id))
    (( n <= 254 )) || fail 'ID must be an integer from 1 through 254'
    ID=$n
    HEX=$(printf '%02x' "$n")
    NETNS="fc-n${n}"
    TAP="fct${n}"
    HOST_VETH="fcvh${n}"
    NS_VETH="fcvn${n}"
    FILTER_TABLE="fcf_${n}"
    NAT_TABLE="fcn_${n}"
    NS_FILTER_TABLE="fcf_${n}"
    GUEST_NET="10.203.${n}.0/24"
    GUEST_IP="10.203.${n}.2"
    GATEWAY_IP="10.203.${n}.1"
    HOST_TRANSIT_IP="169.254.${n}.1"
    NS_TRANSIT_IP="169.254.${n}.2"
    TRANSIT_NET="169.254.${n}.0/30"
    GATEWAY_MAC="02:fc:00:00:${HEX}:01"
    GUEST_MAC="02:fc:00:00:${HEX}:02"
    MARKER="$STATE_DIR/vm-${n}"
    MARKER_VALUE="$MARKER_PREFIX $n"
}

valid_ifname() {
    [[ $1 =~ ^[a-zA-Z0-9_.-]{1,15}$ ]]
}

valid_ipv4() {
    local addr=$1 a b c d extra octet
    [[ $addr =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || return 1
    local IFS=.
    read -r a b c d extra <<<"$addr"
    [[ -z ${extra:-} ]] || return 1
    for octet in "$a" "$b" "$c" "$d"; do
        [[ $octet =~ ^(0|[1-9][0-9]{0,2})$ ]] || return 1
        (( 10#$octet <= 255 )) || return 1
    done
}

is_public_ipv4() {
    local addr=$1 a b c d
    valid_ipv4 "$addr" || return 1
    local IFS=.
    read -r a b c d <<<"$addr"
    a=$((10#$a)); b=$((10#$b)); c=$((10#$c))
    (( a != 0 && a != 10 && a != 127 && a < 224 )) || return 1
    (( !(a == 100 && b >= 64 && b <= 127) )) || return 1
    (( !(a == 169 && b == 254) )) || return 1
    (( !(a == 172 && b >= 16 && b <= 31) )) || return 1
    (( !(a == 192 && b == 168) )) || return 1
    (( !(a == 192 && b == 0 && c == 0) )) || return 1
    (( !(a == 192 && b == 0 && c == 2) )) || return 1
    (( !(a == 192 && b == 31 && c == 196) )) || return 1
    (( !(a == 192 && b == 52 && c == 193) )) || return 1
    (( !(a == 192 && b == 88 && c == 99) )) || return 1
    (( !(a == 192 && b == 0 && c == 170) )) || return 1
    (( !(a == 192 && b == 175 && c == 48) )) || return 1
    (( !(a == 198 && (b == 18 || b == 19)) )) || return 1
    (( !(a == 198 && b == 51 && c == 100) )) || return 1
    (( !(a == 203 && b == 0 && c == 113) )) || return 1
    return 0
}

is_private_peer_ipv4() {
    local addr=$1 a b
    valid_ipv4 "$addr" || return 1
    local IFS=.
    read -r a b _ <<<"$addr"
    a=$((10#$a)); b=$((10#$b))
    (( a == 10 || (a == 172 && b >= 16 && b <= 31) || (a == 192 && b == 168) || (a == 100 && b >= 64 && b <= 127) || (a == 169 && b == 254) ))
}

load_relays() {
    local file=$1 line addr port extra port_num
    [[ -f $file && -r $file && ! -L $file ]] || fail 'relay allowlist must be a readable regular file, not a symlink'
    local -A seen=()
    RELAY_ELEMENTS=()
    while IFS= read -r line || [[ -n $line ]]; do
        line=${line%%#*}
        [[ $line =~ ^[[:space:]]*$ ]] && continue
        addr= port= extra=
        read -r addr port extra <<<"$line"
        [[ -n $addr && -n $port && -z $extra ]] || fail 'relay rows must contain exactly IPv4 and TCP port'
        is_public_ipv4 "$addr" || fail "relay address is not a public IPv4 address: $addr"
        [[ $port =~ ^[0-9]{1,5}$ ]] || fail "invalid relay TCP port: $port"
        port_num=$((10#$port))
        (( port_num >= 1 && port_num <= 65535 )) || fail "invalid relay TCP port: $port"
        if [[ ! ${seen["$addr:$port_num"]+yes} ]]; then
            seen["$addr:$port_num"]=1
            RELAY_ELEMENTS+=("$addr . $port_num")
        fi
    done <"$file"
    ((${#RELAY_ELEMENTS[@]} > 0)) || fail 'relay allowlist is empty'
    printf -v RELAY_SET_ELEMENTS '%s, ' "${RELAY_ELEMENTS[@]}"
    RELAY_SET_ELEMENTS=${RELAY_SET_ELEMENTS%, }
}

ns_exists() {
    local listing name rest
    listing=$(ip netns list)
    while read -r name rest; do
        [[ ${name:-} == "$NETNS" ]] && return 0
    done <<<"$listing"
    return 1
}

link_exists() { ip link show dev "$1" >/dev/null 2>&1; }
host_table_exists() { nft list table "$1" "$2" >/dev/null 2>&1; }

check_state_dir() {
    if [[ ! -e $STATE_DIR ]]; then
        mkdir -m 0700 "$STATE_DIR"
    fi
    [[ -d $STATE_DIR && ! -L $STATE_DIR ]] || fail "$STATE_DIR is not a directory"
    [[ $(stat -c '%u:%a' "$STATE_DIR") == '0:700' ]] || fail "$STATE_DIR must be root-owned with mode 0700"
}

check_forwarding() {
    [[ $(sysctl -n net.ipv4.ip_forward) == 1 ]] || fail 'host IPv4 forwarding is disabled; enable it outside this script'
}

check_hub_route() {
    local route i found=0
    route=$(ip -4 route get "$HUB_IP" 2>/dev/null) || fail 'no IPv4 route to hub'
    local -a words
    read -r -a words <<<"$route"
    for ((i = 0; i + 1 < ${#words[@]}; i++)); do
        if [[ ${words[i]} == dev && ${words[i + 1]} == "$HUB_IF" ]]; then
            found=1
        elif [[ ${words[i]} == src ]]; then
            HUB_HOST_IP=${words[i + 1]}
        fi
    done
    (( found == 1 )) || fail 'the hub route does not use HUB_IF'
    is_private_peer_ipv4 "${HUB_HOST_IP:-}" || fail 'HUB_IF route has no private IPv4 source address'
}

check_no_conflict() {
    [[ ! -e $MARKER && ! -L $MARKER ]] || fail "ID $ID already has a management marker"
    ! ns_exists || fail "network namespace $NETNS already exists"
    ! link_exists "$HOST_VETH" || fail "interface $HOST_VETH already exists"
    ! host_table_exists inet "$FILTER_TABLE" || fail "nft table inet $FILTER_TABLE already exists"
    ! host_table_exists ip "$NAT_TABLE" || fail "nft table ip $NAT_TABLE already exists"
    [[ -z $(ip -4 route show exact "$GUEST_NET") ]] || fail "route conflicts with $GUEST_NET"
    [[ -z $(ip -4 route show exact "$TRANSIT_NET") ]] || fail "route conflicts with $TRANSIT_NET"
}

write_marker() {
    (set -o noclobber; printf '%s\n' "$MARKER_VALUE" >"$MARKER") || fail 'unable to create VM ownership marker'
    [[ $(stat -c '%a' "$MARKER") == 600 ]] || fail 'VM ownership marker permissions are not private'
}

verify_owned_table() {
    local family=$1 table=$2 marker=$3 rules
    if rules=$(nft list table "$family" "$table" 2>/dev/null); then
        [[ $rules == *"comment \"$marker\""* ]] || fail "refusing to delete unowned nft table $family $table"
    fi
}

delete_owned_table() {
    local family=$1 table=$2 marker=$3
    verify_owned_table "$family" "$table" "$marker"
    if host_table_exists "$family" "$table"; then
        nft delete table "$family" "$table"
    fi
}

cleanup_vm() {
    local marker_value
    if [[ ! -e $MARKER && ! -L $MARKER ]]; then
        if ns_exists || link_exists "$HOST_VETH" || host_table_exists inet "$FILTER_TABLE" || host_table_exists ip "$NAT_TABLE"; then
            fail "refusing to remove unmarked network resources for ID $ID"
        fi
        return 0
    fi
    [[ -f $MARKER && ! -L $MARKER ]] || fail 'ownership marker is not a regular file'
    IFS= read -r marker_value <"$MARKER" || true
    [[ $marker_value == "$MARKER_VALUE" ]] || fail 'ownership marker does not match this VM ID'

    verify_owned_table inet "$FILTER_TABLE" "$MARKER_VALUE"
    verify_owned_table ip "$NAT_TABLE" "$MARKER_VALUE"
    if ns_exists; then
        local ns_rules
        if ns_rules=$(ip netns exec "$NETNS" nft list table inet "$NS_FILTER_TABLE" 2>/dev/null); then
            [[ $ns_rules == *"comment \"$MARKER_VALUE\""* ]] || fail "refusing to delete unowned namespace table in $NETNS"
        fi
    fi
    delete_owned_table inet "$FILTER_TABLE" "$MARKER_VALUE"
    delete_owned_table ip "$NAT_TABLE" "$MARKER_VALUE"
    ip -4 route del "$GUEST_NET" via "$NS_TRANSIT_IP" dev "$HOST_VETH" 2>/dev/null || true
    ip netns del "$NETNS" 2>/dev/null || true
    ip link del "$HOST_VETH" 2>/dev/null || true
    rm -f -- "$MARKER"
}

cleanup_failed_create() {
    local rc=$?
    trap - EXIT INT TERM
    if ((rc != 0)); then
        cleanup_vm || true
    fi
    exit "$rc"
}

install_nft_rules() {
    nft -f - <<NFT
table inet $FILTER_TABLE {
    comment "$MARKER_VALUE"
    set tor_relays {
        type ipv4_addr . inet_service
        size 16384
        elements = { $RELAY_SET_ELEMENTS }
    }
    chain input {
        type filter hook input priority filter; policy accept;
        iifname "$HOST_VETH" counter drop
    }
    chain output {
        type filter hook output priority filter; policy accept;
        oifname "$HOST_VETH" counter drop
    }
    chain forward {
        type filter hook forward priority filter; policy accept;
        iifname "$HOST_VETH" oifname "$UPLINK_IF" ip saddr $GUEST_IP ip daddr . tcp dport @tor_relays counter accept
        iifname "$HOST_VETH" oifname "$HUB_IF" ip saddr $GUEST_IP ip daddr $HUB_IP udp sport 9001 udp dport 51820 counter accept
        iifname "$HUB_IF" oifname "$HOST_VETH" ct state established ip saddr $HUB_IP udp sport 51820 ip daddr $GUEST_IP udp dport 9001 counter accept
        iifname "$UPLINK_IF" oifname "$HOST_VETH" ct state established ip saddr . tcp sport @tor_relays ip daddr $GUEST_IP counter accept
        iifname "$HOST_VETH" counter drop
        oifname "$HOST_VETH" counter drop
    }
}
table ip $NAT_TABLE {
    comment "$MARKER_VALUE"
    set tor_relays {
        type ipv4_addr . inet_service
        size 16384
        elements = { $RELAY_SET_ELEMENTS }
    }
    chain postrouting {
        type nat hook postrouting priority srcnat; policy accept;
        iifname "$HOST_VETH" oifname "$UPLINK_IF" ip saddr $GUEST_IP ip daddr . tcp dport @tor_relays counter masquerade
        iifname "$HOST_VETH" oifname "$HUB_IF" ip saddr $GUEST_IP ip daddr $HUB_IP udp sport 9001 udp dport 51820 counter snat to $HUB_HOST_IP
    }
}
NFT

    ip netns exec "$NETNS" nft -f - <<NFT
table inet $NS_FILTER_TABLE {
    comment "$MARKER_VALUE"
    set tor_relays {
        type ipv4_addr . inet_service
        size 16384
        elements = { $RELAY_SET_ELEMENTS }
    }
    chain input {
        type filter hook input priority filter; policy drop;
        iifname "lo" accept
    }
    chain output {
        type filter hook output priority filter; policy drop;
        oifname "lo" accept
    }
    chain forward {
        type filter hook forward priority filter; policy drop;
        iifname "$TAP" oifname "$NS_VETH" ether saddr $GUEST_MAC ip saddr $GUEST_IP ip daddr . tcp dport @tor_relays accept
        iifname "$NS_VETH" oifname "$TAP" ip saddr . tcp sport @tor_relays ip daddr $GUEST_IP ct state established accept
        iifname "$TAP" oifname "$NS_VETH" ether saddr $GUEST_MAC ip saddr $GUEST_IP ip daddr $HUB_IP udp sport 9001 udp dport 51820 accept
        iifname "$NS_VETH" oifname "$TAP" ct state established ip saddr $HUB_IP udp sport 51820 ip daddr $GUEST_IP udp dport 9001 accept
        iifname "$TAP" counter drop
        oifname "$TAP" counter drop
    }
}
NFT
}

validate_vm() {
    local marker_value route host_filter host_nat ns_filter tap_addrs
    [[ -f $MARKER && ! -L $MARKER ]] || fail "no managed VM network for ID $ID"
    IFS= read -r marker_value <"$MARKER" || true
    [[ $marker_value == "$MARKER_VALUE" ]] || fail 'ownership marker does not match this VM ID'
    ns_exists || fail "network namespace $NETNS is missing"
    link_exists "$HOST_VETH" || fail "host veth $HOST_VETH is missing"
    host_filter=$(nft list table inet "$FILTER_TABLE" 2>/dev/null) || fail "nft table inet $FILTER_TABLE is missing"
    host_nat=$(nft list table ip "$NAT_TABLE" 2>/dev/null) || fail "nft table ip $NAT_TABLE is missing"
    ns_filter=$(ip netns exec "$NETNS" nft list table inet "$NS_FILTER_TABLE" 2>/dev/null) || fail 'namespace nft table is missing'
    [[ $host_filter == *"comment \"$MARKER_VALUE\""* && $host_nat == *"comment \"$MARKER_VALUE\""* && $ns_filter == *"comment \"$MARKER_VALUE\""* ]] || fail 'nft table ownership marker is missing'
    route=$(ip -4 route show exact "$GUEST_NET")
    [[ $route == *"via $NS_TRANSIT_IP"* && $route == *"dev $HOST_VETH"* ]] || fail 'guest route is missing or points elsewhere'
    tap_addrs=$(ip netns exec "$NETNS" ip -4 -o addr show dev "$TAP")
    [[ $tap_addrs == *"$GATEWAY_IP/24"* ]] || fail 'guest gateway address is missing from TAP'
    [[ $(ip netns exec "$NETNS" sysctl -n net.ipv4.ip_forward) == 1 ]] || fail 'namespace forwarding is disabled'
    [[ $(ip netns exec "$NETNS" sysctl -n net.ipv6.conf.all.disable_ipv6) == 1 ]] || fail 'namespace IPv6 is not disabled'
    [[ $(ip netns exec "$NETNS" sysctl -n net.ipv6.conf.default.disable_ipv6) == 1 ]] || fail 'namespace IPv6 default is not disabled'
    check_forwarding
    printf 'validated ID=%s NETNS=%s TAP=%s GUEST_IPV4=%s GATEWAY_IPV4=%s GUEST_MAC=%s HOST_VETH=%s\n' \
        "$ID" "$NETNS" "$TAP" "$GUEST_IP/24" "$GATEWAY_IP" "$GUEST_MAC" "$HOST_VETH"
}

create_vm() {
    local uplink=$1 hub_if=$2 hub_ip=$3 relay_file=$4 tap_uid=$5 tap_gid=$6
    valid_ifname "$uplink" || fail 'invalid UPLINK_IF'
    valid_ifname "$hub_if" || fail 'invalid HUB_IF'
    [[ $uplink != "$hub_if" ]] || fail 'UPLINK_IF and HUB_IF must be distinct'
    link_exists "$uplink" || fail "uplink interface does not exist: $uplink"
    link_exists "$hub_if" || fail "hub interface does not exist: $hub_if"
    is_private_peer_ipv4 "$hub_ip" || fail 'HUB_IPV4 must be a private, CGNAT, or link-local IPv4 address'
    [[ $tap_uid =~ ^(0|[1-9][0-9]{0,9})$ && $tap_gid =~ ^(0|[1-9][0-9]{0,9})$ ]] || fail 'TAP_UID and TAP_GID must be canonical numeric IDs'
    (( tap_uid <= 4294967295 && tap_gid <= 4294967295 )) || fail 'TAP_UID/GID is out of range'
    load_relays "$relay_file"
    check_forwarding
    UPLINK_IF=$uplink
    HUB_IF=$hub_if
    HUB_IP=$hub_ip
    check_hub_route
    check_no_conflict
    check_state_dir
    write_marker
    trap cleanup_failed_create EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    ip netns add "$NETNS"
    ip link add "$HOST_VETH" type veth peer name "$NS_VETH"
    ip link set "$NS_VETH" netns "$NETNS"
    ip -4 addr add "$HOST_TRANSIT_IP/30" dev "$HOST_VETH"
    ip -6 addr flush dev "$HOST_VETH" 2>/dev/null || true
    ip link set "$HOST_VETH" up

    ip netns exec "$NETNS" sysctl -q -w net.ipv4.ip_forward=1
    ip netns exec "$NETNS" sysctl -q -w net.ipv6.conf.all.disable_ipv6=1
    ip netns exec "$NETNS" sysctl -q -w net.ipv6.conf.default.disable_ipv6=1
    ip netns exec "$NETNS" ip link set lo up
    ip netns exec "$NETNS" ip tuntap add dev "$TAP" mode tap user "$tap_uid" group "$tap_gid"
    ip netns exec "$NETNS" ip link set "$TAP" address "$GATEWAY_MAC"
    ip netns exec "$NETNS" ip -4 addr add "$GATEWAY_IP/24" dev "$TAP"
    ip netns exec "$NETNS" ip -4 addr add "$NS_TRANSIT_IP/30" dev "$NS_VETH"
    ip netns exec "$NETNS" ip link set "$TAP" up
    ip netns exec "$NETNS" ip link set "$NS_VETH" up
    ip netns exec "$NETNS" ip -4 route add default via "$HOST_TRANSIT_IP" dev "$NS_VETH"
    ip -4 route add "$GUEST_NET" via "$NS_TRANSIT_IP" dev "$HOST_VETH"

    install_nft_rules
    validate_vm
    trap - EXIT INT TERM
    printf 'NETNS=%s\nTAP=%s\nGUEST_IPV4=%s/24\nGATEWAY_IPV4=%s\nGUEST_MAC=%s\nHOST_VETH=%s\nHOST_TRANSIT_IPV4=%s\nHUB_IPV4=%s\nHUB_HOST_IPV4=%s\n' \
        "$NETNS" "$TAP" "$GUEST_IP" "$GATEWAY_IP" "$GUEST_MAC" "$HOST_VETH" "$HOST_TRANSIT_IP" "$HUB_IP" "$HUB_HOST_IP"
}

main() {
    [[ $# -ge 1 ]] || { usage >&2; exit 2; }
    check_tools
    need_root
    local action=$1
    shift
    case $action in
        create)
            [[ $# == 7 ]] || { usage >&2; exit 2; }
            set_names "$1"
            create_vm "$2" "$3" "$4" "$5" "$6" "$7"
            ;;
        validate)
            [[ $# == 1 ]] || { usage >&2; exit 2; }
            set_names "$1"
            validate_vm
            ;;
        cleanup)
            [[ $# == 1 ]] || { usage >&2; exit 2; }
            set_names "$1"
            cleanup_vm
            ;;
        *) usage >&2; exit 2 ;;
    esac
}

main "$@"
