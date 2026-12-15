# Two-ISP Reader lab

Use this alongside the `wifi` profile. The Android emulator runs behind its own uplink. An isolated exchange connects two disposable routers with separate NAT state to the emulator side and the test server. All peer and reflector addresses are documentation-only IPv4 addresses inside the lab.

The Rust controller uses rtnetlink for links, addresses and routes. It loads `libnftables.so.1` for the nftables rules and uses Linux conntrack for translation and timeouts. Each mode switch assigns a fresh conntrack zone and replaces one router table at a time. Wait for both acknowledgments before measuring. The helper rejects the host namespace. No global forwarding, firewall, router or port-mapping changes are needed.

## Run

Build from this directory on the Debian lab machine with user/network namespaces enabled. Use the same unprivileged account that owns Reader Lab.

```sh
cargo test --locked --offline
cargo build --release --locked --offline
install -m 700 "${CARGO_TARGET_DIR:-target}/release/reader-isp" ~/.local/bin/reader-isp
reader-lab start wifi
reader-lab egress
reader-isp start
reader-isp set direct_eim direct_eim
reader-isp probe
reader-lab egress --exchange
reader-isp stats
reader-isp stop
reader-lab egress
reader-lab stop
```

`reader-lab egress` requires the lab-only x86_64 probe at `~/.local/share/private-reader-android-emulator/profilers/reader-guest-probe`. Build `../probes/wan.rs` beside a copy of the broker's `control-proto/src/stun.rs` using Rust for `x86_64-linux-android` and the NDK linker. It checks fresh HTTP and binding replies from inside Android. Use `--exchange` while the simulated exchange is active. No probe is embedded in Reader.

## Modes

Use `reader-isp set PHONE SERVER`. The default server mode is `direct_eim`.

| Mode | Lab behavior |
|---|---|
| `direct_eim` | Reuses the source port where available. A peer packet still has to match an open return path. |
| `strict_sym` | Uses disjoint port pools for the two reflectors and the peer. A mapping learned from a reflector cannot be used to reach the peer. |
| `udp_block` | Drops peer UDP while allowing reflector tests. |
| `public_hub` | Server only. Models an explicit inbound UDP 51820 mapping and a reply to the source that arrived. |

`probe` exercises both ends with a random token and reports each direction separately. Its `ok` means the observation matched the selected profile. A failed direct path is expected in several modes. The native probe and the Android egress check measure different things. Validate the real APK and a real passage separately.

For Tor integration use `reader-isp start --tor-uplink` instead of `start`. The test server gets an additional isolated TCP uplink via slirp4netns. Use a disposable signed deployment and a separate enrollment on the lab AVD. Stop the server before probing its port or stopping the ISP lab. The lab supervisor owns the namespace lifetimes. A lost emulator or supervisor invalidates the measurement. Check `reader-isp status` and fresh guest egress before resuming. Keep enrollment bundles, app state, screenshots and raw diagnostics private.
