# Reader Lab

This Rust host CLI drives the Reader from a dedicated Android emulator. It never opens a listener in Reader. Each command emits JSON on stdout and exits unsuccessfully on a failed check.

## Rebuild on the Debian lab host

Run from this directory. The AVD, SDK and headless Weston installation live under `~/.local/share/private-reader-android-emulator`. The CLI also uses the project's pinned Android build tools for the manifest check. It needs KVM, hardware OpenGL and unprivileged user/network namespaces.

```sh
cargo test --locked --offline
cargo clippy --locked --offline --all-targets -- -D warnings
cargo build --release --locked --offline
install -m 700 "${CARGO_TARGET_DIR:-target}/release/reader-lab" ~/.local/bin/reader-lab
```

## Select one isolated guest

| Profile | AVD | Android | Screen | Page size |
| --- | --- | --- | --- | --- |
| phone | ReaderOnePlus35 | 15 | 1440 × 3216 | 4 KiB |
| compact | ReaderCompact36 | 16 | 1080 × 2400 | 16 KiB |
| wifi | ReaderWifi35 | 15 | 1440 × 3216 | 4 KiB |

`reader-lab start phone` starts the guest or reuses the running instance. `reader-lab status` checks the guest ID, ABI, screen, GPU, page size and animation settings. Use `reader-lab stop` before switching profiles.

The guest and its dedicated ADB server run in a separate network namespace. `phone` and `compact` stay offline. `wifi` has a filtered user-mode internet uplink and can use the [two-ISP test lab](isp/README.md). Commands always target `emulator-5580`. The runner checks the active namespace and AVD, rejects a different Android serial, and checks window ownership before gestures and screenshots. The physical phone remains outside this namespace. The guest retains app data when stopped. Cold starts disable snapshots and no benchmark assumes the same thermal state.

## Profile a warm Reader

Use `profile` on the userdebug AVD. It attaches Android simpleperf to the Reader PID and waits for counters before injecting input. It writes the raw CSV, per-thread counters and totals alongside the normal scenario metrics. Keep compiler jobs and other measurements idle. The scroll scenario requires an open passage. Start from the same passage, text size and position on both builds.

```sh
reader-lab profile --scenario scenarios/passage.json --out runs/begin
reader-lab profile --scenario scenarios/scroll.json --out runs/scroll
reader-lab profile --scenario scenarios/grow.json --out runs/grow
reader-lab profile --scenario scenarios/shrink.json --out runs/shrink
reader-lab profile --scenario scenarios/idle.json --out runs/idle
```

The passage fixture expects a previously enrolled offline Reader with a saved catalog and last reading. For print measurements, start in the passage and run `print-form.json` followed by `preview.json`. Neither scenario submits a print job. An emulator cycle is specific to the host CPU, renderer and workload. Use it for comparisons on this lab. Physical thermal behavior needs an actual phone measurement.

## Iterate on native text rendering

From the GPU crate root, run `reader-lab template "$SIGNED_X86_APK"` once after a full build. Then run `reader-lab iterate "$NEW_APK"` for each Rust-only change. The command checks inputs, signer and template, builds the GPU library with the incremental lab profile, then realigns and signs a token-free APK. It leaves the WireGuard library unchanged. A changed manifest, asset, Java source or transport needs a new template. Use release builds for final comparisons.

## Run and compare

Use a signed x86_64 emulator build. The invite test expects no enrolled profile. Use fresh output directories under a private path.

```sh
reader-lab start compact
reader-lab run --apk "$EMULATOR_APK" --scenario scenarios/invite.json --out runs/invite-a
reader-lab bench --scenario scenarios/invite.json --out runs/invite-b
reader-lab diff runs/invite-a/metrics.json runs/invite-b/metrics.json
reader-lab stop
```

On a guest with an offline test profile and the saved catalog, use `scenarios/passage.json` to open the last reading. Use `scenarios/idle.json` while the passage is visible. The latter resumes the running process. All other bundled scenarios relaunch it, retaining private app data. Keep report files and screenshots in private storage.

Scenarios support exact text or accessibility descriptions, normalized coordinates, swipes, explicit waits, control visibility checks, back, and named screenshots. The final screenshot is always named `after`. Measurements include CPU ticks divided by the guest clock frequency, sampled PSS, Android UI frame statistics, native surface presentations when available and crash signals. Android UI frame percentiles alone do not measure native glyph drawing. A stable idle screen may legitimately have no frames.

The baseline controls comparison limits. Check screen images as well as exit status. A local change to a single cantillation mark can fall below the whole-screen threshold. For typography run the Reader's `stock_hebrew` and `mirror_marks` tests and the separate `mirror-trope` tests as well.

## Optional offline catalog fixture

The host-only builder in `fixtures/` uses the separate Reader snapshot crate. In a private temporary build directory, copy its manifest, lockfile and `generate.rs` and link the local snapshot crate as `reader-snapshot`. Run the following there.

```sh
cargo run --locked --offline -- "$SNAPSHOT" "$MANIFEST_SHA256" "$TEST_HUB_PUBLIC_ID" "$NEW_DIR"
```

It checks the pinned snapshot and produces a digest inventory plus local cache records for the catalog and the first four sections of Genesis, Berakhot and Tosefta Makkot. Only use the disposable lab hub identity. The builder writes host files only. The CLI does not import credentials, clear app data, or contact the live server.
