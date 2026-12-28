# Private Reader PWA

This browser reader is a cross-platform companion to the Android Private Reader. It uses the same pinned catalog, per-work metadata, and exact-edition text API. The PWA shell is installable and caches only its own static files. Passage text is fetched on demand and is not written to browser storage.

The original PWA code is dual-licensed under MIT OR Apache-2.0. The licenses in this directory apply only to that code; the Android project keeps its existing license. The embedded CIE colour-matching data is separately licensed under CC BY-SA 4.0 and attributed in [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md). The private pin manifest and work metadata remain deployment data and are not part of this directory.

## Required routes

Serve this directory at `/reader/` over HTTPS and expose these routes on the PWA origin:

- `/reader-data/private-reader-config.json` — deployment-generated JSON with `schema: 1` and `library_pins_sha256`.
- `/reader-data/library-pins.json` — the matching Private Reader pin manifest.
- `/reader-data/library/<24-hex-key>.json` — the matching metadata file from `assets/library/`.
- `/library-data.js` — the catalog whose exact bytes match `catalog_sha256` in the pin manifest.
- `/api/related/<reference>` — commentary link metadata for a section; the route does not include linked text.
- `/api/v3/texts/<reference>` — exact edition text, with no fill from another edition.

The browser verifies the private config format, pin-file digest, catalog digest, metadata digest, and exact text tree digest. It rejects redirects and oversized or mismatched responses. Keep the pin manifest and metadata behind the Reader service.

## Android appearance

The PWA uses the Android Reader's default black-on-white palette and offers the same white-on-black and temperature-on-black themes. Its library and work screens use the Android app's bilingual title rows, plain lists, action labels, and section search. While reading, the PWA hides its own header and navigation, fills the dynamic viewport in portrait or landscape, and requests immersive fullscreen where the browser permits it. The passage takes the full reading area with balanced safe-area margins; the fixed toolbar and edge launcher stay invisible until keyboard focus or an open reading menu needs them. Triple-tap the passage on touch screens, or press Enter after focusing the passage, to open the reading menu for book and section navigation, A−/A+ text sizing, copy, print, details, commentary selection, and display preferences. The menu and controls do not take space from the passage and are hidden when printing. Triple-tap timing, per-tap limit, movement tolerance, and 55 dp radius match Android. The PWA starts in continuous reading layout with the same line and column spacing and Hebrew, English, and transliteration font choices as Android. Display preferences are saved locally in the browser and are not synced with Android. Hebrew column width can be set from 70–100% independently from the native-style **Limit Hebrew compression** toggle and its 0–65% maximum. This PWA-only extra applies horizontal scaling after the shared Rust planner places each row; it does not change the Rust line breaks or row assignments. A 0% maximum prevents additional squeeze, and turning the limit off allows the PWA to scale placed Hebrew rows more when needed. These preferences apply to the reading preview and printed page.

The browser renderer follows the native reader's text-derived column proportions, verse marker placement, and verse/continuous baseline alignment. Android still uses its native Rust glyph shaping and rasterization, so exact glyph extents and line breaks can vary by browser and device. The bundled font file hashes are listed in [fonts/SHA256SUMS](./fonts/SHA256SUMS); their separate upstream notices and licenses are in [FONT-LICENSES.txt](./FONT-LICENSES.txt). The PWA's own MIT OR Apache-2.0 license does not apply to those font files.

The PWA launcher icon is copied from the Android app's `ic_launcher.png` asset so both launchers use the same mark.

The PWA remains in continuous reading mode. Its screen line assignments come from the same Rust reading planner used by Android, through the local [`layout-wasm`](./layout-wasm/README.md) module. The PWA renders those placements as selectable HTML text, so browser glyph rasterization and the final glyph extents can still vary. Ezra SIL SR and Ezra SIL match the planner's Hebrew font inputs. Trope Sans and Trope Serif are byte-for-byte the same pinned files used by the planner; Regular, Reader Sans, and Reader Serif also map to the corresponding planner fonts. The older Noto Hebrew Sans and Serif choices have no matching Rust font input and are disabled and hidden; saved selections from older PWA versions fall back to Ezra SIL SR so they cannot withhold a passage. Font hashes are in [fonts/SHA256SUMS](./fonts/SHA256SUMS), and upstream attribution and licenses are in [FONT-LICENSES.txt](./FONT-LICENSES.txt).

## Printing

Use **Print settings** in the reading menu to choose the current section, a verse or paragraph range, a section range, or the whole work. Set Letter, Legal, Tabloid, A3, A4, A5, B5, Executive, or custom paper dimensions; portrait or landscape orientation; top, bottom, inside, and outside margins; left or right binding and a spine gutter. Margins and gutter accept values through 254 mm, while page geometry validation stops layouts that leave less than 50 mm for text. Set a default print text size and optional per-page size overrides. Saved print presets can be created, applied, and deleted. **Print / Save PDF** opens the browser or device print sheet, where you can choose a printer or **Save as PDF**.

The print output hides the reading menu, navigation, and screen controls. It uses continuous spacing, includes the section heading, and uses the Rust screen planner for row assignments while the PWA uses its JavaScript/browser pagination and commentary-footer layout. Each planned transliteration row receives its aligned English row; wrapping and hyphenation do not add unmatched lines. If a complete one-to-one Hebrew/transliteration word map is unavailable, the PWA withholds that verse from screen reading with a notice and refuses the print. If an English phrase needs more compression than the selected limit allows, the screen keeps the full phrase visible and shows a notice; printing stops safely. The native `src/print.rs::paginate` path is separate, and the PWA print path does not use or claim parity with that native PDF paginator.

Before measuring print pages, the PWA waits for the document's active fonts to finish loading. If they do not settle within 15 seconds, it stops before opening the print sheet so fallback-font measurements cannot silently replace the selected reading fonts.

The drawer's Commentary section reads link metadata from `/api/related/<section-ref>`, then resolves selected sources through the matching pinned metadata and exact-edition text route. Selected notes are placed in a footer at the bottom of each app-laid-out page, alongside that page's verses. Notes that are too long for a verse page continue on footer-only pages; commentary is never inserted between verses. Printing stops with a message when the chosen paper geometry cannot safely fit a verse row or commentary fragment, or when alignment, shared-plan, font, or compression validation fails. Match the paper size and orientation in the browser print sheet to the drawer settings and keep scale at 100%; printer drivers can still affect pagination.

The scoped browser regression fixture (`python3 -B tests/pwa_reader_print_reflow.py`) checks the actual local Rust WASM screen planner, plan-to-DOM row/track/reference/text/x/baseline/scale mapping, Hebrew/transliteration row pairing, English compression, missing or malformed WASM failure, font hashes, hidden print controls, bottom-page commentary and long-note continuation, font readiness, and restoration of the reading view after the print call. It stubs the browser print call and creates no PDF, so device print-sheet and printer-driver pagination still need a manual check.

## Shared layout module

`layout-wasm/reader_layout_wasm.wasm` is a bounded C-ABI wrapper around `reader_gpu::reading::build_comments`. The PWA loads and initializes it before opening a passage, then uses its placements for both continuous screen reading and the existing PWA print-page flow. A missing or invalid module, invalid plan, or plan/source mismatch clears the passage and leaves a reader status message; there is no JavaScript wrapping fallback. The module exposes screen placements only. PWA page fitting and bottom commentary remain browser code, and the native PDF paginator remains a separate Rust path.

## Local transliteration

`transliteration.wasm` is built from the small Rust wrapper in [`transliteration-wasm`](./transliteration-wasm/README.md). It uses the vendored `sefaria-transliteration` crate, the checked-in variant table, and the native source-syllable cantillation rules. The browser loads this local asset when a passage opens; no external transliteration request is made.

The WASM build and its three unit tests passed on Modal with Rust 1.100.1 (LLVM 23.1.5). The checked artifact SHA-256 is `9fa46b39fbaad866c46d8c7738ed772c3f46d422287fd9892a911541c50d32ec`. The PWA verifies native per-word transliteration proof records against pinned edition metadata and record hashes. If a verified record is unavailable, it generates transliteration locally once per Hebrew source word and keeps that one-to-one word map for line pairing. Printing stops if any requested Hebrew/transliteration pair is incomplete.

The app uses the HTTPS origin it was opened from by default, so an ordinary reader should not need to install Tailscale or enter a server address. A different API origin is an advanced support setting.

## Everyday use

The first-use experience is one HTTPS link from the person who invited the reader. A link can carry its one-time code in the URL fragment (`/reader/#invite=<code>`); the browser removes that fragment immediately and submits the code in a same-origin POST. A reader can also paste the code into the invitation field. Later visits check the browser session and open the library without asking for a server address or network setup. If access expires or is revoked, the app asks for a fresh browser invitation. Connection errors give a clear next step instead of asking readers to diagnose relays, ports, or network settings.

The PWA client uses this browser-session API contract:

- `GET /api/private-reader/web/session` returns `204` for an active browser or `401` when an invitation is needed.
- `POST /api/private-reader/web/session` accepts `{ invitation, session_id, session_secret }`. The browser creates a random 128-bit session ID and 256-bit secret in memory, sends them with the one-time invitation, and expects a `204` response that sets a secure, HttpOnly, same-origin cookie.
- `POST /api/private-reader/web/session/logout` revokes the current browser and clears its cookie.

The PWA client implements the invitation form, fragment cleanup, same-origin cookie requests, recovery copy, and sign-out. The Hermit backend in this repository implements the matching invitation/session routes and private-route gate. The isolated v14 smoke covers session exchange, invite replay rejection, authenticated pinned-library reads, and the same synthetic browser session surviving a guest stop/start with authenticated catalog, library, and passage reads afterward. An opt-in Chrome probe confirmed that the backend's session cookie is stored and sent on an authenticated follow-up request while remaining hidden from page JavaScript. That probe used synthetic state, a loopback HTTPS proxy, and a test certificate accepted by a disposable Chrome profile; it does not validate the live Tailscale certificate chain or the PWA's authenticated screens. Host reboot and volume restore, revocation, Android enrollment, and production-state recovery still need their own acceptance evidence; see the [Hermit backend guide](../../reader-hermit-pilot/deploy/hermit/reader-backend.md).

## Tailnet access gate

For current phone testing, the HTTPS front end is Tailscale Serve on Debian, outside the Hermit guest. The v20 pilot route has been verified over HTTPS through the host-to-guest Unix-socket proxy, and the normal HTTPS `/reader/` path forwards to the same pilot while leaving the root and `:28443` route on v9. It serves the current shell, while unauthenticated browser-session and PDF requests return 401. The Hermit service gates private routes, including config, pins, metadata, catalog, passages, route profile, and PDF rendering, behind its browser session. The OnePlus is currently offline from Debian and no authenticated live browser session is available, so authenticated reading, real print preview, and phone installation remain unverified. The earlier Android 16 emulator install exercised the anonymous v14 route; it is historical evidence only. The isolated Chrome cookie probe uses loopback TLS and synthetic state, so it does not test the live route's certificate chain or authenticated screens. A same-cookie guest-process restart passed in the isolated lab; host reboot and production-state recovery remain open. Keep the invitation and administration site and APK downloads on their private host. Treat any later public Funnel as a separate deployment gate; it must expose only the reader service.

The PWA implements browser invitation exchange and the same-origin cookie session contract above. The current tailnet pilot proves anonymous denial on the session and PDF routes; authenticated browser sessions and guest-process restart were exercised only against synthetic state in the isolated lab. Revocation, host reboot, and production-state recovery remain unverified. Keep private routes behind the gate and require the real-browser, restart, revocation, and denial checks described in the backend guide before public deployment.

The catalog and text API should share the PWA origin. If the API uses a separate HTTPS origin, set it in Reader settings and enable CORS for that origin.

The matching service is in this repository's Hermit backend. The exporter packages `web/private-reader` into the immutable snapshot along with pins and work metadata from its operator-configured asset directory; follow the [backend build and snapshot guide](../../reader-hermit-pilot/deploy/hermit/reader-backend.md). The PWA source subtree contains no deployment credentials or private pin/work metadata. Tailnet HTTPS currently terminates at Tailscale Serve on Debian, outside the Hermit guest.

## Local preview

Run a static server from this directory, then open its localhost URL. The browser can install the shell on localhost, but reading requires the private routes above. A synthetic end-to-end preview can be run from the Debian task workspace without using private library content.
