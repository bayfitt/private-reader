# Hermit WireGuard hub build and launch contract

`build-reader-hub.sh` builds the pinned Hermit kernel and the Rust
`reader-hermit-wg-hub` ELF. It applies the remaining
`reader-lan-multicast.patch`, `secure-entropy.patch`, and `builtins-no-lto.patch`.
The UDP receive queue sizing and the DHCP interface-state and connected-UDP source
fixes are already in this upstream revision. The script uses the pinned nightly
under `target/hermit-toolchain`; it does not run a Nix build or install a
persistent service.

## Build

The build expects the `nightly-2026-12-01-x86_64-unknown-linux-gnu` toolchain
with `rust-src` under `reader-hermit-pilot/target/hermit-toolchain/toolchains`
and populated Cargo caches. The kernel input is
[hermit-os/kernel at 7003921](https://github.com/hermit-os/kernel/tree/700392168741ba982fa159f88c31c9916b71acb8).
The wrapper checks the archive digest before extracting it. A changed upstream
tarball requires a fresh review. Run from the root of this checkout.

```sh
mkdir -p reader-hermit-pilot/target
curl -fLSs -o reader-hermit-pilot/target/hermit-kernel.tar.gz \
    https://codeload.github.com/hermit-os/kernel/tar.gz/700392168741ba982fa159f88c31c9916b71acb8
printf '%s  %s\n' e80c439d40d6b7e24a39ca52d0c13a9946a5c24cc313ffbb346013d5d72aee3a \
    reader-hermit-pilot/target/hermit-kernel.tar.gz | sha256sum -c -
export READER_HERMIT_BUILD_ROOT=/path/to/private/cache/reader-hermit
export CARGO_TARGET_DIR="$READER_HERMIT_BUILD_ROOT/target"
export TMPDIR="$READER_HERMIT_BUILD_ROOT/tmp"
mkdir -p "$TMPDIR"
reader-hermit-pilot/deploy/hermit/build-reader-hub.sh
```

The output is
`$CARGO_TARGET_DIR/x86_64-unknown-hermit/release/reader-hermit-wg-hub`.
Keep the build cache outside the library snapshot. The script uses
`CARGO_INCREMENTAL=0`, two Cargo jobs, and stripped release debug data.

## Launch

The guest command is:

```text
serve /root /root MANIFEST_SHA256 GUEST_TAP_IPV4 HOST_RELAY_TAP_IPV4:51820 PUBLIC_V6_OR_DASH STUN_ADDRESSES_OR_DASH
```

Use `reader-hermit-pilot/deploy/uhyve/run.sh` with an isolated private TAP and
matching `/30` endpoints (host `.1`, guest `.2`), one vCPU, and
512 MiB. `PUBLIC_V6_OR_DASH` is `[IPv6]:51820` or `-`. The STUN argument is a
comma-separated list with at most one IPv4 and one IPv6 reflector, or `-`.
Pass the TAP name, address, prefix, and gateway explicitly; the generic runner
defaults are documentation-only and do not configure the host-side TAP.
Only the host relay binds the public v4/v6 UDP sockets. It records the true
remote source in an ingress WGH1 frame and uses the remote destination from an
egress frame; no address translation or host route is required. WGH1 has an
up-to-26-byte header and a maximum 1,446-byte payload. Channel 0 carries permitted
public WireGuard/STUN datagrams. Channel 1 is limited to the pinned private
broker control tuple and its approved ephemeral data ports. The Hermit adapter
rejects malformed, oversized, and cross-channel frames. It uses a nonblocking
UDP socket and sleeps for 10 ms only when no packet was received; Hermit's
sub-10 ms `usleep` busy-waits, so this threshold keeps the idle guest off a CPU
core while bounding idle packet latency to 10 ms.

Map `manifest.bin` and every numbered `shard-*.rkyv` file to `/root` through
`--storage-dir`, then map these six key files individually to `/root` with
`--map-file`: `wireguard.key`, `hub-update.key`, `hub-update.pub`,
`psk-root.key`, `broker-update.pub`, and `broker-addr`. Keep the key directory
private and do not place key values in command logs or release files. The
runner checks every mapped input is non-writable or on a read-only mount;
Uhyve strict file isolation then exposes the snapshot and keys read-only to the
guest. The guest pins the manifest hash and verifies every shard before it
opens the WGH1 adapter.

The private print worker uses TCP port `51821` on the host TAP address. The
guest worker stream connects with a three-second timeout, switches to nonblocking mode, and
enforces a shared 90-second I/O deadline while retrying `WouldBlock` with a
short sleep; Hermit TCP does not support `SO_RCVTIMEO` or `SO_SNDTIMEO`.

The runner owns network policy. Permit only the required guest-to-host WGH1
UDP path and, when print rendering is enabled, guest-to-host TCP port 51821.
Do not add host routes or general forwarding for the Hermit guest.
