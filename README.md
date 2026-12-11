# Private Reader

Android reader with Hebrew, transliteration, and English columns. Rust handles text layout, GPU rendering, and the Iroh transport. The Android UI handles pairing, reading controls, and the package installer.

## Pair and read

Install the signed ARM64 APK from the release page. In **Pair with a server**, paste or scan the code your server operator provides. Network settings are at the bottom of Settings. Automatic discovery exchanges encrypted NIP-59 messages through Nostr. Manual endpoints accept a reachable IP and port or an Iroh relay URL.

The app checks its paired Iroh server for releases. Open **Settings → App updates** to download a release or opt into automatic updates. Automatic downloads use an unmetered connection. Android can ask you to allow installation and confirm an update.

## Build the APK

Install Android SDK platform and build-tools 36, NDK 27.1.12297006, JDK 17 or newer, Rust with the Android targets, and `cargo-ndk`. Point `GPU_READER_SDK` at the SDK and `GPU_READER_SIGNING_DIR` at your external signing directory. The directory contains `release.p12` and `release.password`; the signing alias is `sefaria-private-release`. Run `./build.sh`. For the software-GLES emulator build, set `GPU_READER_ABI=x86_64`.

## UKI appliance

Run `nix build ./iroh-transport` on x86-64 Linux to build the UKI and static Reader server. Use `private-reader-iroh init-key /path/to/keys/server.key` to create your identity, and `private-reader-iroh pairing-code /path/to/keys/server.key` to print the code to share. Put an empty `allowed_clients` file in the key directory for manual approval, or set the contents of `device-approval` to `off` for read-only pairing without individual approvals.

Supply a SquashFS library disk with `reader.sqlite` at its root. The Reader loads schema version 1 from this disk. The snapshot builder in `iroh-transport/deploy` documents the catalog and source inputs. Create the optional release disk with:

```bash
./iroh-transport/uki/pack-release.sh Private-Reader-0.6.5.apk "$ANDROID_SDK_ROOT/build-tools/36.0.0" release.sqfs
./iroh-transport/uki/run-qemu.sh result/iroh-server.efi reader.sqfs /path/to/keys release.sqfs
```

The update listener serves a release manifest and a resumable APK. It offers one transfer at a time in queue order and caps APK payload at 5 Mbps. Publish by replacing the release disk on the host and restarting the appliance. Use `--paused` when packing an image to pause that release. Keep data, release images, and keys in the operator's storage.

## License

Private Reader’s original source is available under the [MIT License](LICENSE). Bundled libraries, fonts, and data retain their upstream licenses. The APK includes the [project notices](NOTICES.txt), [font licenses](FONT-LICENSES.txt), and [library licenses](THIRD-PARTY-LICENSES.txt).

The font files are ready to use. To rebuild the Noto faces with Ezra SIL cantillation, run `python3 scripts/build-trope-fonts.py` with FontTools 4.61.1.

The optional Linux UKI includes system components under their upstream licenses.
