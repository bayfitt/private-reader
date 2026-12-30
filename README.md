# Private Reader

[Download the Android app](https://github.com/bayfitt/private-reader/releases/latest/download/Private-Reader.apk) · [Release notes and checksum](https://github.com/bayfitt/private-reader/releases/latest) · [Verification report](docs/verification.md)

Private Reader displays Hebrew, English and optional transliteration side by side. It reads from a private library, renders text in Rust and can send pages to Android’s print dialog as a PDF.

The native Android enrollment flow uses a signed invitation. The hosted Hermit PWA can run in `--public-reader` mode, which allows read-only access without an invitation to clients that can reach its tailnet route. Operator and state-changing routes remain protected.

## Start reading

1. Install **Private-Reader.apk** on a 64-bit ARM Android device running Android 8.0 or newer. If you already have an enrolled Reader, update it in place. Uninstalling or clearing app data erases the device’s enrollment.
2. Open the app. On **Connect to Private Reader**, choose **Paste invitation**, then **Connect**. Use the entire signed code you received privately. No QR scan, VPN app or server address entry is required.
3. Leave the app open while the first connection completes. A fresh invitation can take over a minute to reach the Tor directory. Once enrolled, the invitation screen dismisses and the library opens. You can check the serial number and current transport under **Settings → Access**.

**One download works for everyone using the same site.** Each invitation enrolls one installation. Treat an unused code like a password. A replacement phone, cleared app data or a second reader needs a new invitation. Never post a code or include one in a bug report.

## How the connection works

- The APK contains two **public** trust keys for one site. A signed invitation supplies the restricted Tor service, discovery credentials, serial and one-use enrollment token.
- The Android Rust client uses Arti for restricted Tor registration. It verifies a signed lease and provisions the WireGuard preshared key through the X-Wing exchange. The private device keys stay on the device.
- The Reader tries an unexpired cached lease over direct WireGuard first. It can coordinate a fresh IPv4 or IPv6 route with the hub. If UDP is blocked, the Reader can carry WireGuard packets over the restricted Tor service. The app does not require a system VPN.
- A cached direct route can keep working during broker downtime while the hub is available and the lease remains valid. First enrollment, lease refresh and Tor fallback still need the broker. A saved catalog alone cannot supply an uncached passage.
- Catalogs and passages come from the read-only Hermit hub. The server can generate PDFs, with an on-device fallback. Android handles printing and saving.

The protocol is specific to Private Reader. `headscale_mini` is the project’s Rust broker. The Android app uses BoringTun and has no dependency on the upstream Headscale daemon, a Tailscale account, Iroh, Mainline DHT or public DERP.

## For library owners

Open your private invitations console, add an optional name, choose **Issue a pass**, then **Copy code**. Send the public APK link and the code separately. The console tracks serials, enrollment, renewals, last activity and revocation. The activity log records device events and omits passage titles and contents. Revocation cuts off server access after the hub applies it. It cannot erase files already saved on a phone.

Issuing or revoking an invitation uses a signed management exchange with the running broker. It does not require restarting the library. See [operating and testing the service](docs/operator.md).

## Source and tests

[Upstream pull requests and comparative tests](docs/upstream.md) cover the seven changes submitted to Asterinas, Hermit and Uhyve. The [release verification report](docs/verification.md) covers the versions used by Reader.

| Area | Code |
| --- | --- |
| Android, layout, GPU rendering and PDFs | [Android shell](android/), [Rust reader](src/), [APK builder](build.sh) |
| Tor, leases, WireGuard and operator console | [Broker and transport](headscale_mini/), [operator](headscale_mini/operator/) |
| Asterinas on Firecracker | [Kernel patches and build](reader-control-hardening/), [guest tests](headscale_mini/tests/asterinas/) |
| Hermit and Uhyve | [Hub](reader-hermit-pilot/), [Hermit flake](flake.nix) |
| Transliteration and fonts | [Transliterator](reader-sans-cantillation/transliteration/), [vowel index](headscale_mini/tools/reader-vowels/), [Latin marks](tools/mirror-trope/) |
| Reproducible checks | [Build instructions](docs/build.md), [Android lab](tools/reader-lab/), [two-network lab](tools/reader-lab/isp/), [broker flake](headscale_mini/flake.nix) |

For the actual Shabbat 2a browser layout and print-page regression, provide an HTTPS Reader origin with the pinned text API and run:

```sh
READER_SHABBAT_TEST_BASE_URL=https://reader.example python3 -B tests/pwa_reader_shabbat_2a_browser.py
```

The test runs the checked-out PWA in headless Chromium, verifies Hebrew/transliteration pairing, English fit and page-bottom commentary, stubs the print dialog, and creates no PDF or passage-text output.

The public source includes metadata, digests, size tables, licensed fonts and small test fixtures. It excludes private text archives, editorial workbooks, personal notes, service disks, deployment details, signing keys, invitations and device records. Building your own installation requires your own site, keys, signing material and lawfully sourced library.

Project code is covered by the [MIT license](LICENSE). Individual upstream files, patches, fonts, test data and third-party crates retain their own licenses. See [notices](NOTICES.txt), [font licenses](FONT-LICENSES.txt), [test fixture credits](tests/fixtures/README.md) and [dependency notices](THIRD-PARTY-LICENSES.txt).
