#!/usr/bin/env bash
set -euo pipefail

usage() {
	cat >&2 <<'EOF'
Usage: run-hermit-uhyve GUEST [--storage-dir DIR] [--state-dir DIR]
                           [--manifest-sha256 HEX] [--tap NAME]
                           [--ip ADDRESS] [--prefix LENGTH] [--gateway ADDRESS]
                           [--no-ipv4 | --ipv4-dhcp]
                           [--ipv6 ADDRESS --ipv6-prefix LENGTH --ipv6-gateway ADDRESS]
                           [--memory SIZE] [--cpus COUNT]
                           [--dns-server ADDRESS [--dns-server ADDRESS]]
                           [--map-file HOST_PATH GUEST_PATH]... [-- GUEST-ARG ...]

Boot a Hermit ELF with Uhyve, KVM, TAP networking, and strict file isolation.
When --storage-dir is provided, only manifest.bin and numbered shard files are
mapped into the guest at /root. --state-dir maps a pre-provisioned private
directory to /state; it must be mode 0700 and contain reader/ plus
reader.slots. A host-side lock prevents two Uhyve processes from attaching the
same state directory. Host writes use O_SYNC. Additional read-only regular
files can be mapped with --map-file.
EOF
}

fail() {
	printf 'run-hermit-uhyve: %s\n' "$*" >&2
	exit 2
}

valid_ipv4() {
	local address=$1 octet
	local -a octets
	[[ $address =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || return 1
	IFS=. read -r -a octets <<<"$address"
	for octet in "${octets[@]}"; do
		[[ $octet =~ ^(0|[1-9][0-9]{0,2})$ ]] || return 1
		((10#$octet <= 255)) || return 1
	done
}

valid_ipv6() {
	[[ $1 == *:* && $1 =~ ^[0-9A-Fa-f:]+$ ]]
}

boot_address() {
	if valid_ipv6 "$1"; then
		printf '[%s]' "$1"
	else
		printf '%s' "$1"
	fi
}

[[ $# -gt 0 ]] || { usage; exit 2; }
guest=$1
shift

storage_dir=
state_dir=
manifest_sha256=
# Documentation-only addresses; pass the real TAP configuration for a deployment.
tap=${HERMIT_TAP:-reader-hermit0}
ip_address=${HERMIT_IP:-192.0.2.2}
ip_prefix=${HERMIT_PREFIX:-24}
gateway=${HERMIT_GATEWAY:-192.0.2.1}
ipv4_mode=static
ipv6_address=
ipv6_prefix=64
ipv6_gateway=
memory=${HERMIT_MEMORY_SIZE:-512MiB}
cpus=${HERMIT_CPU_COUNT:-1}
guest_args=()
extra_maps=()
dns_servers=()

require_read_only() {
	local path=$1 mode options
	mode=$(stat -c '%A' -- "$path")
	[[ $mode != *w* ]] && return
	options=$(findmnt --noheadings --raw --target "$path" --output VFS-OPTIONS 2>/dev/null || true)
	case ",$options," in
		*,ro,*) ;;
		*) fail "mapped input must have no write permission bits or be on a read-only mount: $path" ;;
	esac
}

while (($#)); do
	case $1 in
		--storage-dir)
			(($# >= 2)) || fail "--storage-dir requires a path"
			storage_dir=$2
			shift 2
			;;
		--state-dir)
			(($# >= 2)) || fail "--state-dir requires a path"
			state_dir=$2
			shift 2
			;;
		--manifest-sha256)
			(($# >= 2)) || fail "--manifest-sha256 requires a digest"
			manifest_sha256=$2
			shift 2
			;;
		--tap)
			(($# >= 2)) || fail "--tap requires a device name"
			tap=$2
			shift 2
			;;
		--ip)
			(($# >= 2)) || fail "--ip requires an IPv4 address"
			ip_address=$2
			shift 2
			;;
		--prefix)
			(($# >= 2)) || fail "--prefix requires a prefix length"
			ip_prefix=$2
			shift 2
			;;
		--gateway)
			(($# >= 2)) || fail "--gateway requires an IPv4 address"
			gateway=$2
			shift 2
			;;
		--no-ipv4)
			ipv4_mode=none
			shift
			;;
		--ipv4-dhcp)
			ipv4_mode=dhcp
			shift
			;;
		--ipv6|--ipv6-prefix|--ipv6-gateway)
			(($# >= 2)) || fail "$1 requires a value"
			case $1 in
				--ipv6) ipv6_address=$2 ;;
				--ipv6-prefix) ipv6_prefix=$2 ;;
				--ipv6-gateway) ipv6_gateway=$2 ;;
			esac
			shift 2
			;;
		--dns-server)
			(($# >= 2)) || fail "--dns-server requires an IP address"
			((${#dns_servers[@]} < 2)) || fail "at most two DNS servers are supported"
			valid_ipv4 "$2" || valid_ipv6 "$2" || fail "--dns-server requires an IP address"
			dns_servers+=("$2")
			shift 2
			;;
		--memory)
			(($# >= 2)) || fail "--memory requires a size"
			memory=$2
			shift 2
			;;
		--cpus)
			(($# >= 2)) || fail "--cpus requires a count"
			cpus=$2
			shift 2
			;;
		--map-file)
			(($# >= 3)) || fail "--map-file requires a host path and guest path"
			path=$2
			destination=$3
			[[ -f $path && ! -L $path ]] || fail "mapped input must be a regular, non-symlink file: $path"
			[[ $destination =~ ^/root/[A-Za-z0-9._-]+$ && ${destination##*/} != . && ${destination##*/} != .. ]] || fail "guest mapping path must be a direct child of /root"
			path=$(readlink -f -- "$path")
			[[ $path != *:* ]] || fail "mapped input path cannot contain ':'"
			require_read_only "$path"
			extra_maps+=(--file-mapping "$path:$destination")
			shift 3
			;;
		--)
			shift
			guest_args=("$@")
			break
			;;
		*) fail "unexpected option '$1'"
			;;
	esac
done

[[ -n ${UHYVE_BIN:-} && -x $UHYVE_BIN ]] || fail "UHYVE_BIN is not an executable"
[[ -f $guest ]] || fail "guest ELF must resolve to a regular file"
if [[ -L $guest ]]; then
	guest=$(readlink -f -- "$guest")
	[[ $guest == /nix/store/* ]] || fail "guest symlink must resolve into /nix/store"
else
	guest=$(readlink -f -- "$guest")
fi
[[ $guest != *:* ]] || fail "guest path cannot contain ':'"

[[ $tap =~ ^[[:alnum:]_.-]+$ ]] || fail "invalid TAP device name '$tap'"
ip link show dev "$tap" >/dev/null 2>&1 || fail "TAP device '$tap' is unavailable"
[[ -r /dev/kvm && -w /dev/kvm ]] || fail "KVM access is required through /dev/kvm"
[[ $ip_prefix =~ ^([1-9]|[12][0-9]|3[0-2])$ ]] || fail "invalid IPv4 prefix length '$ip_prefix'"
[[ $cpus =~ ^[1-9][0-9]*$ ]] || fail "invalid CPU count '$cpus'"
if [[ $ipv4_mode == static ]]; then
	valid_ipv4 "$ip_address" && valid_ipv4 "$gateway" || fail "static IPv4 needs a valid address and gateway"
fi
if [[ -n $ipv6_address ]]; then
	valid_ipv6 "$ipv6_address" && valid_ipv6 "$ipv6_gateway" || fail "static IPv6 needs a valid address and gateway"
	[[ $ipv6_prefix =~ ^[1-9][0-9]{0,2}$ && $ipv6_prefix -le 128 ]] || fail "invalid IPv6 prefix length"
elif [[ $ipv4_mode == none || -n $ipv6_gateway ]]; then
	fail "IPv6 addressing is required for this network configuration"
fi
if [[ $ipv4_mode == dhcp && -z $ipv6_address ]] && ((${#dns_servers[@]})); then
	fail "configure DHCPv4 DNS on the LAN when no static IPv6 address is specified"
fi

maps=()
if [[ -n $storage_dir ]]; then
	[[ -d $storage_dir && ! -L $storage_dir ]] || fail "storage path must be a directory, not a symlink"
	storage_dir=$(readlink -f -- "$storage_dir")
	[[ $storage_dir != *:* ]] || fail "storage path cannot contain ':'"
	manifest=$storage_dir/manifest.bin
	[[ -f $manifest && ! -L $manifest ]] || fail "storage directory must contain a regular manifest.bin"
	case $(stat -c '%A' "$storage_dir") in
		*w*) require_read_only "$storage_dir" ;;
	esac
	shopt -s nullglob
	shards=("$storage_dir"/shard-*.rkyv)
	shopt -u nullglob
	((${#shards[@]} > 0)) || fail "storage directory has no shard-*.rkyv files"
	for path in "$manifest" "${shards[@]}"; do
		[[ -f $path && ! -L $path ]] || fail "mapped storage entries must be regular, non-symlink files"
		[[ $path =~ /((manifest\.bin)|(shard-[0-9]{6,8}\.rkyv))$ ]] || fail "unexpected storage entry '$path'"
		require_read_only "$path"
		[[ $path != *:* ]] || fail "storage path cannot contain ':'"
		maps+=(--file-mapping "$path:/root/${path##*/}")
	done
fi

if [[ -n $state_dir ]]; then
	[[ -d $state_dir && ! -L $state_dir ]] || fail "state path must be a directory, not a symlink"
	state_dir=$(readlink -f -- "$state_dir")
	[[ $state_dir != *:* ]] || fail "state path cannot contain ':'"
	[[ $(stat -c '%a' -- "$state_dir") == 700 ]] || fail "state directory must have mode 0700"
	[[ -d $state_dir/reader && ! -L $state_dir/reader ]] || fail "state directory must contain reader/"
	[[ -f $state_dir/reader.slots && ! -L $state_dir/reader.slots ]] || fail "state directory must contain reader.slots"
	if find "$state_dir" -type l -print -quit | grep -q .; then
		fail "state directory cannot contain symlinks"
	fi
	command -v flock >/dev/null 2>&1 || fail "flock is required to protect the state directory"
	state_lock="$state_dir/.uhyve.lock"
	[[ ! -L $state_lock ]] || fail "state lock cannot be a symlink"
	(umask 077; : >> "$state_lock") || fail "cannot create state lock"
	[[ -f $state_lock && ! -L $state_lock ]] || fail "state lock must be a regular file"
	chmod 600 -- "$state_lock" || fail "cannot secure state lock"
	exec {state_lock_fd}>>"$state_lock"
	flock -n "$state_lock_fd" || fail "state directory is already attached by another Uhyve process"
	if [[ -n $manifest_sha256 ]]; then
		[[ $manifest_sha256 =~ ^[[:xdigit:]]{64}$ ]] || fail "invalid snapshot manifest SHA-256"
		guest_args=("$manifest_sha256" "${guest_args[@]}")
	fi
	maps+=(--file-mapping "$state_dir:/state")
elif [[ -n $manifest_sha256 ]]; then
	fail "--manifest-sha256 requires --state-dir"
fi

# Public Reader mode trusts a forwarded client IP only from the host-side TAP
# peer. The wrapper knows that peer from the static guest network config; do
# not accept a guest-supplied override or trust X-Forwarded-For on DHCP.
public_reader=0
for argument in "${guest_args[@]}"; do
	if [[ $argument == --public-reader ]]; then
		public_reader=1
	fi
done
if ((public_reader)); then
	[[ $ipv4_mode == static ]] || fail "--public-reader requires static IPv4 TAP networking"
	[[ -n $manifest_sha256 && -n $state_dir ]] || fail "--public-reader requires --state-dir and --manifest-sha256"
	for argument in "${guest_args[@]}"; do
		[[ $argument != --trusted-proxy-ip && $argument != --trusted-proxy-ip=* ]] || \
			fail "--trusted-proxy-ip is managed by the runner when --public-reader is enabled"
	done
	guest_args=("${guest_args[0]}" --trusted-proxy-ip "$gateway" "${guest_args[@]:1}")
fi

tmp_base=${TMPDIR:-/tmp}
[[ -d $tmp_base ]] || fail "temporary directory does not exist: $tmp_base"
temp_dir=$(mktemp -d "$tmp_base/reader-hermit-uhyve.XXXXXX")
chmod 700 "$temp_dir"
trap 'rm -rf -- "$temp_dir"' EXIT

boot_addresses=()
case $ipv4_mode in
	static) boot_addresses+=("ip=$ip_address/$ip_prefix:$gateway") ;;
	dhcp) boot_addresses+=(ip=dhcp) ;;
esac
if [[ -n $ipv6_address ]]; then
	boot_addresses+=("ip=[$ipv6_address]/$ipv6_prefix:[$ipv6_gateway]")
fi
if ((${#dns_servers[@]})); then
	# Hermit's ip= syntax reserves hostname, device, and autoconf before dns0/dns1.
	boot_addresses[-1]+="::::$(boot_address "${dns_servers[0]}")"
	if ((${#dns_servers[@]} == 2)); then
		boot_addresses[-1]+=":$(boot_address "${dns_servers[1]}")"
	fi
fi

uhyve_args=(
	--file-isolation strict \
	--tempdir "$temp_dir" \
	--net="tap:$tap" \
	--memory-size "$memory" \
	--cpu-count "$cpus" \
	--io-mode host=sync \
	"${maps[@]}" \
	"${extra_maps[@]}" \
	"$guest" -- "${boot_addresses[@]}"
)

# The first `--` ends Uhyve's options. A second one separates kernel arguments
# from arguments delivered to the Hermit application.
if ((${#guest_args[@]})); then
	uhyve_args+=(-- "${guest_args[@]}")
fi

"$UHYVE_BIN" "${uhyve_args[@]}"
