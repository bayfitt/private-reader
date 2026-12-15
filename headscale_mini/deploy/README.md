# Firecracker deployment guide

## What runs where

The release uses an x86-64 Linux ELF and a compressed initramfs containing the static musl broker at `/init`. Linux starts from `tinyconfig`. The fragment in [nix/reader-tiny.config](../nix/reader-tiny.config) is merged with Linux defaults. Nix checks the resolved settings before compilation and exports `kernel.config`. The Rust PID 1 mounts runtime filesystems and the virtio state disk. It configures loopback and the TAP-facing NIC and runs Arti and the broker in one process. The initramfs includes UID and GID metadata for Arti ownership checks, with no usable login shell.

The host runs Firecracker through jailer, a private network namespace, a PID namespace, a chroot, cgroup v2 limits and Firecracker's default seccomp filters. Each instance gets one virtual CPU, 256 MiB of guest memory, a 384 MiB host cgroup limit and a 32-task cap. PID 1 installs an x86-64 seccomp allowlist with thread synchronization after boot setup and key loading, before Tokio starts. Filter setup failure aborts startup. The guest smoke test checks that opening an AF_PACKET socket terminates a filtered child with SIGSYS on each boot. Firecracker's own host filters are independent. The read-only text server remains separate. The control VM has no copy of the corpus.

## Validate an artifact before use

```sh
cd /path/to/firecracker
sha256sum -c SHA256SUMS
deploy/verify-boot.sh .
```

The smoke test runs Firecracker with no API or NIC and uses a new temporary disk. It checks the registry and peer table, stops the VM and boots it again to verify persistence. The manifest can detect corruption. Obtain the bundle through a trusted channel before running privileged tools.

## Prepare a private deployment

Use a root-owned release directory and trusted parent directories. The privileged host needs x86-64 KVM, `/dev/net/tun`, a writable cgroup v2 hierarchy with memory, CPU and PID controllers, iproute2, nftables, util-linux, e2fsprogs, Bash, Python 3, and IPv4 forwarding already enabled. Keep the uplink and private hub interfaces distinct. Use a private bridge or an isolated VLAN for authenticated management. Do not bridge the guest TAP directly to the public network.

Use a new instance ID from 1 through 254. For ID 1 reserve unused UID and GID 60001, a 0700 root-owned parent for the state directory, and the guest subnet `10.203.1.0/24`. Run the commands below only on the designated host. Keep the entire state directory, keys and invites out of the source tree, Nix store and release.

```sh
umask 077
bin/headscale_mini init /private/reader
bin/headscale_mini hub-init /private/hub
cp /private/hub/hub-update.pub /private/reader/
cp /private/reader/broker-update.pub /private/hub/
printf '%s\n' '10.30.0.1' > /private/hub/broker-ip
bin/headscale_mini public /private/reader
bin/headscale_mini issue /private/reader > /private/reader-invite
```

Supply `/private/reader/config.json` privately. The following template uses a documentation-only endpoint. Replace the address, hub key and public device descriptor. The endpoint must be directly reachable by readers. The sync addresses are independent of the public endpoint.

```json
{
  "hub_key": "nodekey:<64 lowercase hex digits of the hub WireGuard public key>",
  "endpoint": "203.0.113.5:51820",
  "sync_bind": "10.203.1.2:9001",
  "sync_hub": "10.30.0.2:51820",
  "discovery": ["descriptor:x25519:<device public descriptor key>"],
  "nickname": "reader"
}
```

`Reader::discovery_descriptor()` returns the complete public descriptor string. Copy only its public value into the list. A one-use invite authorizes the device inside the onion service. Neither the invite nor the descriptor alone replaces the other. Run `hub-init` on the trusted hub provisioning machine. Its output is the public WireGuard node key for the broker configuration. Exchange only the two public update pins using a trusted channel. The private hub directory belongs on the separate hub. Set `broker-ip` to the source address it sees on the private link after SNAT. The example uses 10.30.0.1. For a pre-existing broker, stop it, back up the private state, run `update-init DIR` once to generate the new signing identity and provision the pins. The previous shared secret is unused.

The broker sends signed challenges to the hub. The hub signs the nonce, its own random boot challenge, its WireGuard identity and the last applied generation. A changed generation triggers signed pages with a lifetime of at most five minutes. Every broker restart advances the persisted generation. A fresh hub boot invalidates all previous snapshots. An optional private `endpoints.json` maps canonical `nodekey:<hex>` strings to operator-verified public numeric UDP socket addresses. A new snapshot initiates a WireGuard handshake for supplied candidates. Leave it absent for roaming phones. Tor cannot tell the broker a phone's public UDP endpoint.

The separate [read-only data hub](../reader-hub) accepts the signed peer table and serves the pinned catalog over userspace WireGuard. Build it with [stage-reader-hub.sh](../integration/stage-reader-hub.sh) and a single new output directory. Device and server keys stay out of Nix inputs.

```sh
bin/headscale_mini check /private/reader
deploy/make-state.sh 1 /private/reader /private/reader-state
deploy/tor-allowlist.py /trusted/cached-microdesc-consensus fallback.txt > /private/relays
deploy/run-firecracker.sh run 1 /private/reader-state wan0 vmbr0 10.30.0.2 /private/relays
```

The allowlist exporter checks freshness and syntax. Its input must be a consensus already verified by a trusted Tor client. It combines the current running, valid IPv4 relay endpoints and pinned Arti bootstrap endpoints. The list is a snapshot. Refresh and restart when relay membership changes. Only approved address and TCP port combinations can exit via the uplink. The filter checks network endpoints and cannot identify the application data inside TCP. The only private exception is outbound UDP from guest port 9001 to the configured hub on 51820, with connection-tracked replies. No inbound port forwarding is configured. The scripts do not open a public HTTP or administration port.

## Rotation and service recovery

* On first successful initialization the broker writes `/state/reader/hostname` inside the state disk. Inspect that file from an offline copy of the stopped VM disk. Use the 32-byte onion identity and the lease verification key from `public` to build a `control_proto::Site`. Sign `Bootstrap` with the offline rotation key, choose a future expiry and increase the epoch. The optional standby must have the same hub, device authorizations and consistent peer assignments. This package does not replicate broker state automatically.
* Call `Reader::open` with the pinned root and hub public keys, then `Reader::rotate` with the signed bytes. Pass the initial invite's decoded 32 bytes to `dial_with_status`. The [integration test](../reader-client/tests/live.rs) demonstrates provisioning. Route status identifies how the lease was obtained. Data always uses the direct WireGuard connection.
* The foreground wrapper owns the jail and temporary network objects. Stop that process before accessing the filesystem. Back up the whole stopped disk, including Arti identity and registry. For maintenance use an offline mount of the current disk and operate on its `reader` directory. `bin/headscale_mini revoke DIR nodekey:<hex>` removes a WireGuard device. Remove its public descriptor too if onion discovery must be revoked. Check the configuration and unmount before restarting. The hub must receive and apply the refreshed peer table for revocation to take effect.
* The pre-provisioning directory is a seed. Replacing the current disk with it discards new registrations and can change the service identity. `make-state.sh` refuses to overwrite an existing directory. Use `verify` only with a disposable disk. It exercises a separate smoke-test registry without launching Tor. With ACPI disabled the guest halts at the end of the smoke test. The unprivileged verifier stops Firecracker after reading the marker. For a jailed verification stop the wrapper after the marker.
* The advertised address comes from `config.json`. For a WAN address change, update the endpoint on the stopped state disk and restart the broker. A failed cached handshake triggers another discovery attempt. There is no automatic WAN address monitor.
