# Asterinas single-NIC server preparation

This directory prepares an operator bundle for the verified PuzzleFS guest. It is separate from the Linux/ext4 deployment in `../README.md`.

`prepare.py` never creates a TAP or network namespace and never applies nftables rules. It verifies the pinned inputs, checks the raw snapshot with the broker CLI, creates the ext2 state volume used by `puzzle-init`, and writes an inert policy file. `prepare` requires root and writes a jailer-ready bundle. `preflight` runs the same artifact and state checks without root and marks its output non-launchable.

## Inputs and trust

Supply the current candidate directory with `image/` and `release-test/` children. `image/` contains `vmlinux`, `SHA256SUMS`, `initramfs.cpio.gz`, and `bin/{firecracker,jailer,headscale_mini}`. `release-test/` contains `root-checks.json`, `manifest.sha256`, and `rootfs.pzfs`. The `root-checks.json` record must show the complete seven-boot PuzzleFS gate. The `make asterinas-puzzle` task produces this layout.

Create a private `pins.json` from values received through a trusted channel. The file must be mode 0600 and contain exactly:

```json
{
  "schema": 1,
  "kernel_sha256": "<trusted vmlinux SHA-256>",
  "rootfs_sha256": "<trusted rootfs.pzfs SHA-256>",
  "manifest_sha256": "<trusted PuzzleFS manifest SHA-256>",
  "broker_sha256": "<trusted embedded broker SHA-256>",
  "gate_sha256": "<trusted release-test/root-checks.json SHA-256>"
}
```

Do not create these pins by trusting the same unverified artifact they are intended to check. The tool compares all `image/SHA256SUMS` rows to the files, authenticates Firecracker and jailer against their rows in the pinned Nix reference, and authenticates the production broker, kernel, PuzzleFS root, manifest and gate record against the explicit pins. The Nix reference's broker/kernel/initramfs rows are stale for this candidate and are intentionally not used as authority. The tool verifies the PuzzleFS superblock and manifest bytes and refuses a missing or incomplete seven-boot record.

`reader.slots` must be a private 64 MiB raw snapshot produced by the broker's `pack-raw` command after `pair-hub` and configuration are complete. The supplied host broker CLI must be the exact same binary embedded in the root image and must support `unpack-raw SLOTS NEWDIR` and `check DIR`. It is used to validate the snapshot contents without printing them.

The relay file uses the numeric `IPv4 TCP_PORT` format emitted by `deploy/tor-allowlist.py`. Its source must be a current Tor consensus verified by a trusted Tor client. The generated policy restricts outbound TCP to those exact address/port pairs. It also allows only the guest's configured private sync tuple.

## Unprivileged preflight

Create a private output parent and run the checks before using a root shell. This builds only a disposable ext2 image and configuration preview; it does not run Firecracker or modify networking.

```sh
umask 077
mkdir -m 0700 /private/asterinas-preflight
python3 deploy/asterinas/prepare.py preflight \
  --candidate /private/candidate02 \
  --pins /private/pins.json \
  --broker-cli /private/candidate02/image/bin/headscale_mini \
  --slots /private/reader.slots \
  --relay-allowlist /private/relays \
  --output /private/asterinas-preflight/bundle \
  --instance-id 15 --namespace reader-15
```

The preview contains `firecracker.json`, `policy.nft`, `bundle.json`, and `state.ext2`, but no launcher or jailer root. Keep it private; it contains the broker state snapshot.

## Prepare a launch bundle

Reserve UID and GID `60000 + instance-id`; keep them unused on the host. Use a distinct private network namespace per instance. The guest IP and sync profile are fixed by the current Asterinas socket setup: `10.0.2.15/24`, gateway and private hub `10.0.2.2`, UDP sync `10.0.2.15:9000 -> 10.0.2.2:51820`. The broker config in `reader.slots` must already match those values. Each instance can reuse these addresses only inside its own network namespace.

```sh
sudo python3 deploy/asterinas/prepare.py prepare \
  --candidate /private/candidate02 \
  --pins /private/pins.json \
  --broker-cli /private/candidate02/image/bin/headscale_mini \
  --slots /private/reader.slots \
  --relay-allowlist /private/relays \
  --output /private/reader-vm-15 \
  --instance-id 15 --namespace reader-15 --tap guest --uplink uplink
```

The output contains `launch.sh`, `jailer-command.json`, `firecracker.json`, `policy.nft`, `bundle.json`, pinned copies of `bin/{firecracker,jailer}`, `state.ext2`, and the prepared jailer root. The generated Firecracker config matches the PuzzleFS test boot path: no initrd, `root=/dev/vda`, read-only `rootfs.pzfs` on the second configured drive, writable ext2 state first, `hsm.raw=1`, `hsm.state=/dev/reader-slots`, and the external PuzzleFS manifest digest. The jailer root uses the exact verified kernel and root with read-only modes; the state image is owned by the reserved jailer UID/GID so Firecracker can open it. The launcher uses the pinned binary copies and holds `state.lock` for the lifetime of the foreground jailer. It refuses a missing netns, occupied jailer UID/GID, or missing cgroup parent.

The launcher does not create interfaces, routes, namespaces, cgroups, hub sockets, or firewall rules. An operator must prepare an isolated namespace with the named `guest` TAP, an `uplink`, the `10.0.2.2` gateway/hub endpoint, and the configured cgroup v2 parent. Review `policy.nft` and apply it only inside that namespace before launch. Its default-deny policy permits the exact relay TCP tuples and the one configured UDP sync exchange; it blocks other guest egress. The bundle does not add host routes or alter host firewall state.

Run only the generated foreground launcher after the network namespace and hub are ready:

```sh
sudo /private/reader-vm-15/launch.sh
```

The current guest has no documented graceful shutdown and ext2 has no journal. A terminated or interrupted guest may leave the filesystem dirty. The offline commands below refuse to read it unless the launch lock is free and `e2fsck -fn` passes. A dirty volume is a stop condition; do not repair the only copy in place.

## Offline extraction and backup

Wait until the foreground launcher has exited. `--stopped` is an explicit operator assertion; the lock check independently rejects a running generated launcher. `extract` writes only the private raw snapshot and validated `reader/` tree. `backup` also copies the complete ext2 image. Both use read-only `debugfs`, require a clean `e2fsck -fn`, verify the raw slot envelope, then call the pinned broker's `unpack-raw` and `check` commands. Outputs must be new private directories.

```sh
sudo python3 deploy/asterinas/prepare.py backup \
  --bundle /private/reader-vm-15 \
  --broker-cli /private/candidate02/image/bin/headscale_mini \
  --output /private/backups/reader-vm-15-2026-12-14 \
  --stopped
```

The offline output includes a SHA-256 manifest. It contains private service keys and registry state; keep it encrypted and access-controlled. If e2fsck reports any issue, the tool stops before extracting state.

## Local tests and limits

Run the synthetic tests with:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -B deploy/asterinas/test_deploy.py
```

They cover candidate hash/gate checks, stale reference handling, config and device ordering, one-NIC mismatch rejection, relay tuple validation, raw slot envelope parsing, lock enforcement, and private backup extraction. The ext2 test runs the trusted `/usr/sbin/{mke2fs,debugfs,e2fsck}` tools on a synthetic slots file, verifies allocation and `e2fsck -fn`, then dumps and hashes the stored snapshot. Other tests mock the guest's broker CLI and stopped-disk reads. All test inputs live under `reader-control-hardening/artifacts/server419/deploy-scratch`. They do not boot Firecracker, run jailer, or touch host networking.
