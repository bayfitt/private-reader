# Upstream patches and validation

The [Reader 0.7.9 report](verification.md) covers the deployed versions. This page covers independent patches against upstream checkouts. Each link points to the review, current CI results and any later changes. Tests here ran on x86-64 Linux unless otherwise specified.

## Networking and virtualization

| Change | Evidence and limits |
| --- | --- |
| [Uhyve full Ethernet frame reception](https://github.com/hermit-os/uhyve/pull/1532) | With the original buffer, 1,512 of 1,526 bytes survived the receive call. The fix preserved the full frame through RX preparation. A local datagram pair exercised the TAP read helper. The library, binary and documentation suites passed 23, 8 and 1 tests respectively. The all-features library run and Clippy also passed. |
| [Hermit connected UDP source address](https://github.com/hermit-os/kernel/pull/2895) | 21 host tests with UDP enabled, plus a bare-metal compile check. Covers IPv4 source selection after wildcard bind and preserves the port. IPv6 behavior is unchanged. |
| [Hermit DHCP address preservation](https://github.com/hermit-os/kernel/pull/2896) | 21 default host tests and 22 with UDP and DNS. The tests use smoltcp loopback and cover lease changes, static addresses, routing and DNS merging. Host-only unit tests are excluded from the bare-metal test runner. |
| [Hermit entropy errors](https://github.com/hermit-os/kernel/pull/2894) | Open as of 2026-12-29; not included in the current base. The local `secure-entropy.patch` remains downstream and maps provider errors to `Nosys`, so it is not identical to the open PR. The PR has 21 host tests and a bare-metal test compile covering byte counts and negative errors. On QEMU RISC-V, `hello_world` stalled without a secure random device. The diagnostic build reported `Nosys`. With the virtio-rng driver and a matching PCI or MMIO device, both boots printed hello and exited 0. The underlying startup problem is unresolved on systems without a usable entropy source. |

The Hermit base is pinned to upstream `main` at `daa8920808653073809bca0b9155853dcd97252e` (checked 2026-12-29). It includes merged PRs [#2895](https://github.com/hermit-os/kernel/pull/2895), [#2896](https://github.com/hermit-os/kernel/pull/2896), and [#2941](https://github.com/hermit-os/kernel/pull/2941). The two commits after #2941 add an optional `preemptive` Cargo feature, which this build does not enable. The downstream entropy patch remains because PR [#2894](https://github.com/hermit-os/kernel/pull/2894) is still open. The Uhyve base was `fc840e2`. See the [downstream Nix flake](../flake.nix) and [build guide](build.md) for the versions used by Reader.

## Asterinas

Each branch started at `d2b774c`. The focused guest runs used OSDK 0.19.0 from that checkout and Nix-provided nightly-2026-12-01. Upstream pins nightly-2026-11-16. The builds emitted warnings. Firecracker booted x86-64 PVH images with two vCPUs, 512 MiB and no drive or network device.

| Change | Evidence and limits |
| --- | --- |
| [Bound ICMPv4 error quotes](https://github.com/asterinas/asterinas/pull/4492) | Before the fix, a request to quote 4 bytes copied 12 bytes. With the limit in place the guest kernel test checked the four bytes, packet length and absence of trailing bytes. |
| [Virtio block segment limits](https://github.com/asterinas/asterinas/pull/4493) | The guest kernel test checked negotiation, absent and zero limits, small values and a limit above queue capacity. The test covers queue sizing logic. It does not measure disk throughput. |
| [Per-call append flags in pwritev2](https://github.com/asterinas/asterinas/pull/4494) | The iovec test ran under Linux and three Asterinas builds. The results below cover regular files. Concurrent multi-buffer writes remain outside this patch. |

### File-write comparison

The [first upstream run](https://github.com/asterinas/asterinas/actions/runs/49525170829/job/152474730659) caught eight ramfs failures. The initial patch selected the end of the file too early. The revised code checks the requested offset first and lets the filesystem decide whether an append at its size limit is a short write or an error. The revision adds five assertions at `INT64_MAX`.

| Environment | Append checks | Other iovec checks | ramfs checks |
| --- | ---: | ---: | ---: |
| Debian Linux 6.12.121 | 29/29 | 32/32 | Not run |
| Upstream `d2b774c` | 16/29 | 32/32 | 136/136 |
| Original patch `42c2ced` | 25/29 | 32/32 | 128/136 |
| Corrected patch `b6e7d16`, both runs | 29/29 | 32/32 | 136/136 |

The following commands build the two guest test programs in the [Asterinas checkout at the corrected revision](https://github.com/bayfitt/asterinas/tree/b6e7d1649eb5c5a324a204548872693e8e0c8667).

```sh
cd test/initramfs/src/regression
gcc -D_GNU_SOURCE -Wall -Werror -O2 -static io/file_io/iovec_err.c -o iovec_err
gcc -Wall -Werror -O2 -static fs/ramfs/fallocate.c -o fallocate
```

An early run used the test executable as PID 1. Asterinas panicked when init exited, even though the executable had returned success. For the comparison above, each guest boot ran one test as a child of a Rust supervisor that stayed alive. The tests wrote temporary files in the initramfs. Each test on the corrected kernel passed twice with child exit status 0. The full upstream matrix and multi-writer behavior were outside these local tests.

## Reader-specific changes

The [broker flake](../headscale_mini/flake.nix), [kernel patch series](../reader-control-hardening/README.md) and [integration tests](../headscale_mini/tests/asterinas/) cover the deployed pins. The read-only PuzzleFS image format, the Reader's seccomp implementation and application-specific configuration remain in this repository. They are outside the seven patches above. For upstream seccomp work, see [Asterinas #4249](https://github.com/asterinas/asterinas/pull/4249) and [#3024](https://github.com/asterinas/asterinas/pull/3024).
