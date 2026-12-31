# Private Reader PWA

This browser reader is a cross-platform companion to the Android Private Reader. It uses the same pinned catalog, per-work metadata, and exact-edition text API. Over HTTPS the PWA shell can be installed and caches only its own static files. Passage text is fetched on demand and is not written to browser storage.

The web manifest declares 192×192 and 512×512 PNGs derived from the Android launcher artwork, and the service worker precaches both. Remote HTTP over Tailscale supports reading and browser printing but cannot install the service worker or work offline. The PWA uses a local SHA-256 implementation when the browser withholds Web Crypto from an insecure HTTP origin. The PWA regression checks the declared dimensions and cached icon paths; a real Android home-screen install still needs device verification.

The original PWA code is dual-licensed under MIT OR Apache-2.0. The licenses in this directory apply only to that code; the Android project keeps its existing license. The embedded CIE colour-matching data is separately licensed under CC BY-SA 4.0 and attributed in [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md). The private pin manifest and work metadata remain deployment data and are not part of this directory.

## Required routes

Serve this directory at `/reader/` over HTTPS, or on a tailnet-only Tailscale Serve HTTP route, and expose these routes on the PWA origin:

- `/reader-data/private-reader-config.json` — deployment-generated JSON with `schema: 1` and `library_pins_sha256`.
- `/reader-data/library-pins.json` — the matching Private Reader pin manifest.
- `/reader-data/library/<24-hex-key>.json` — the matching metadata file from `assets/library/`.
- `/library-data.js` — the catalog whose exact bytes match `catalog_sha256` in the pin manifest.
- `/api/related/<reference>` — commentary link metadata for a section; the route does not include linked text.
- `/api/v3/texts/<reference>` — exact edition text, with no fill from another edition.

The browser verifies the private config format, pin-file digest, catalog digest, metadata digest, and exact text tree digest. It rejects redirects and oversized or mismatched responses. HTTP origins are accepted only for loopback, Tailscale IPv4 addresses in `100.64.0.0/10`, or valid `*.ts.net` hostnames. Keep the pin manifest and metadata behind the Reader service.

## Android appearance

The PWA uses the Android Reader's default black-on-white palette and offers the same white-on-black and temperature-on-black themes. Its library and work screens use the Android app's bilingual title rows, plain lists, action labels, and section search. While reading, the PWA hides its own header and navigation, fills the dynamic viewport in portrait or landscape, and requests immersive fullscreen where the browser permits it. The passage takes the full reading area with balanced safe-area margins; the fixed toolbar and edge launcher stay invisible until keyboard focus or an open reading menu needs them. Triple-tap the passage on touch screens, or press Enter after focusing the passage, to open the reading menu for book and section navigation, A−/A+ text sizing, copy, print, details, commentary selection, and display preferences. The menu and controls do not take space from the passage and are hidden when printing. Triple-tap timing, per-tap limit, movement tolerance, and 55 dp radius match Android. The PWA starts in continuous reading layout with the same line and column spacing and Hebrew, English, and transliteration font choices as Android. Display preferences are saved locally in the browser and are not synced with Android. Hebrew column width can be set from 70–100% independently from the native-style **Limit Hebrew compression** toggle and its 0–65% maximum. This PWA-only extra applies horizontal scaling after the shared Rust planner places each row; it does not change the Rust line breaks or row assignments. A 0% maximum prevents additional squeeze, and turning the limit off allows the PWA to scale placed Hebrew rows more when needed. These preferences apply to the reading preview and printed page.

The browser renderer follows the native reader's text-derived column proportions, verse marker placement, and verse/continuous baseline alignment. Android still uses its native Rust glyph shaping and rasterization, so exact glyph extents and line breaks can vary by browser and device. The bundled font file hashes are listed in [fonts/SHA256SUMS](./fonts/SHA256SUMS); their separate upstream notices and licenses are in [FONT-LICENSES.txt](./FONT-LICENSES.txt). The PWA's own MIT OR Apache-2.0 license does not apply to those font files.

The PWA launcher icon is copied from the Android app's `ic_launcher.png` asset so both launchers use the same mark.

The PWA remains in continuous reading mode. Its screen line assignments come from the same Rust reading planner used by Android, through the local [`layout-wasm`](./layout-wasm/README.md) module. The PWA renders those placements as selectable HTML text, so browser glyph rasterization and the final glyph extents can still vary. Ezra SIL SR and Ezra SIL match the planner's Hebrew font inputs. Trope Sans and Trope Serif are byte-for-byte the same pinned files used by the planner; Regular, Reader Sans, and Reader Serif also map to the corresponding planner fonts. The older Noto Hebrew Sans and Serif choices have no matching Rust font input and are disabled and hidden; saved selections from older PWA versions fall back to Ezra SIL SR so they cannot withhold a passage. Font hashes are in [fonts/SHA256SUMS](./fonts/SHA256SUMS), and upstream attribution and licenses are in [FONT-LICENSES.txt](./FONT-LICENSES.txt).

## Printing

Use **Print settings** in the reading menu to choose the current section, a verse or paragraph range, a section range, or the whole work. Set Letter, Legal, Tabloid, A3, A4, A5, B5, Executive, or custom paper dimensions; portrait or landscape orientation; top, bottom, inside, and outside margins; left or right binding and a spine gutter. Margins and gutter accept values through 254 mm, while page geometry validation stops layouts that leave less than 50 mm for text. Set a default print text size and optional per-page size overrides. Saved print presets can be created, applied, and deleted. **Print / Save PDF** opens the browser or device print sheet, where you can choose a printer or **Save as PDF**.

The print output hides the reading menu, navigation, and screen controls. It uses continuous spacing, includes the section heading, and uses the Rust screen planner for row assignments while the PWA uses its JavaScript/browser pagination and commentary-footer layout. Each planned transliteration row receives its aligned English row; wrapping and hyphenation do not add unmatched lines. If a complete one-to-one Hebrew/transliteration word map is unavailable, the PWA withholds that verse from screen reading with a notice and refuses the print. If an English phrase needs more compression than the selected limit allows, the screen keeps the full phrase visible and shows a notice; printing stops safely. The native `src/print.rs::paginate` path is separate, and the PWA print path does not use or claim parity with that native PDF paginator.

Before measuring print pages, the PWA waits for the document's active fonts to finish loading. If they do not settle within 15 seconds, it stops before opening the print sheet so fallback-font measurements cannot silently replace the selected reading fonts.

The drawer's Commentary section reads link metadata from `/api/related/<section-ref>`, then resolves selected sources through the matching pinned metadata and exact-edition text route. Verse and verse-range anchors are matched to the affected rows. Selected notes are placed in a footer at the bottom of each app-laid-out page, alongside that page's verses. Notes that are too long for a verse page continue on footer-only pages; commentary is never inserted between verses. Printing stops with a message when the chosen paper geometry cannot safely fit a verse row or commentary fragment, or when alignment, shared-plan, font, or compression validation fails. Match the paper size and orientation in the browser print sheet to the drawer settings and keep scale at 100%; printer drivers can still affect pagination.

The pinned Reader link metadata includes source-backed commentary relationships from Sefaria's [`GET /api/links/{tref}`](https://developers.sefaria.org/reference/get-links) API. Those relationships are used under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/); Reader filters them to works already pinned in its local library and adds the missing Shabbat 2a anchors. Only reference and link-type metadata is included from this API; linked commentary text is fetched from the local pinned snapshot.

The scoped browser regression fixture (`python3 -B tests/pwa_reader_print_reflow.py`) checks the actual local Rust WASM screen planner, plan-to-DOM row/track/reference/text/x/baseline/scale mapping, Hebrew/transliteration row pairing, English compression, missing or malformed WASM failure, font hashes, hidden print controls, bottom-page commentary and long-note continuation, font readiness, and restoration of the reading view after the print call. It stubs the browser print call and creates no PDF, so device print-sheet and printer-driver pagination still need a manual check.

Set `READER_SHABBAT_TEST_BASE_URL` to a Reader HTTPS origin; the pinned Shabbat 2a row check uses the current candidate transliteration WASM against exact editions served by that Reader API:

```sh
READER_SHABBAT_TEST_BASE_URL='https://reader-host.example' python3 -B tests/shabbat_2a_pinned_pair_regression.py
```

It verifies the Hebrew, English, and vocalized-companion digests, exact Hebrew/companion word boundaries for all seven rows, and nonempty one-to-one WASM transliteration. It emits only row references and counts, keeps fetched text in memory, and creates no PDF. This check does not exercise browser pagination or the Android print sheet.

## Shared layout module

`layout-wasm/reader_layout_wasm.wasm` is a bounded C-ABI wrapper around `reader_gpu::reading::build_comments`. The PWA loads and initializes it before opening a passage, then uses its placements for both continuous screen reading and the existing PWA print-page flow. A missing or invalid module, invalid plan, or plan/source mismatch clears the passage and leaves a reader status message; there is no JavaScript wrapping fallback. The module exposes screen placements only. PWA page fitting and bottom commentary remain browser code, and the native PDF paginator remains a separate Rust path.

## Local transliteration

`transliteration.wasm` is built from the small Rust wrapper in [`transliteration-wasm`](./transliteration-wasm/README.md). It uses the vendored `sefaria-transliteration` crate, the checked-in variant table, and the native source-syllable cantillation rules. The browser loads this local asset when a passage opens; it does not call an external transliteration service.

For Shabbat 2a, the PWA can derive one-to-one transliteration for the selected unpointed Wikisource text from a pinned vocalized companion. It verifies the companion digest and exact ordered Hebrew word sequence in each row before use; the displayed Hebrew remains Wikisource. The companion’s Sefaria/Dicta attribution appears in the print footer. Pages without a pinned, fully aligned companion continue to fail closed when transliteration is incomplete.

The PWA verifies native per-word transliteration proof records against pinned edition metadata and record hashes. If a verified record is unavailable, it generates transliteration locally once per Hebrew source word and keeps that one-to-one word map for line pairing. Printing stops if any requested Hebrew/transliteration pair is incomplete.

The app uses the HTTPS origin it was opened from; readers do not enter a server address. The current Hermit pilot is tailnet-only. A public HTTPS endpoint would be a separate future deployment and is not configured by this project today.

## Everyday use

The current Hermit pilot runs in no-invite, read-only mode: a reader on the tailnet opens the HTTPS link and the library loads without a code or browser account. The route is reachable only from the tailnet; no-invite does not mean open to the public Internet. In this mode, the backend applies per-client-IP request limits and tighter print limits. Operator pages and state-changing controls remain outside the public Reader route. Deployments that do not enable public-reader mode can still use the invitation-gated browser flow described below.

The PWA client uses this browser-session API contract:

- In public-reader mode, GET /api/private-reader/web/session returns 204 with `X-Private-Reader-Access-Mode: public`; no invitation or browser cookie is needed.
- In invitation-gated mode, GET returns 204 for an active browser or 401 when an invitation is needed. POST /api/private-reader/web/session accepts an invitation and a random browser session ID and secret, then sets a Secure, HttpOnly, same-origin cookie.
- In invitation-gated mode, POST /api/private-reader/web/session/logout revokes the current browser and clears its cookie. It requires a JSON empty object.

Invitation redemption and logout require an HTTPS Origin and the request header X-Private-Reader-Request: same-origin. If Sec-Fetch-Site is present, it must equal same-origin. The backend does not enable cross-origin CORS. A 403 from these routes is a retryable origin-verification error; the client preserves the invitation attempt and does not claim a logout succeeded.

The session client and Hermit backend implement both modes. A current-source isolated guest test with disposable state passed invitation replay rejection, authenticated pinned-library and passage reads, secure cookie handling, and process-restart recovery for invitation-gated mode. The live pilot separately returned 204 without a cookie and served the PWA catalog and shell without an invitation; see the cutover runbook for route and limiter evidence.

## Tailnet and production status

The current pilot serves `/reader/` over tailnet-only HTTPS through one Serve hop directly to the Hermit backend. Its no-cookie session check returns 204 with the public access-mode header, while the PWA shell, catalog, and pins return 200. The public-reader limiter uses a per-client-IP general bucket with a 90-request burst and 1.5 requests per second refill, plus a print bucket with a 2-request burst and one print every 15 seconds; print requests also use the general bucket. The backend bounds active connections and PDF-render concurrency. The runbook records a 429 with `Retry-After` for one exhausted client while another tailnet client still received 204. There is no Funnel, public Internet ingress, or router forwarding. Keep operator pages and APK downloads on their existing private services.

The PWA's browser print path lays selected commentary at the bottom of each page and hides screen controls. The synthetic regression fixture validates that layout but stubs the browser print call and creates no PDF. The local source now includes a pinned, exact-word-aligned companion for Shabbat 2a; this change has not been deployed or verified in a real print preview. The separate server print endpoint does not currently carry the PWA-selected commentary.

The repository includes a Hermit backend guide and a cutover runbook. A build or pilot shell response alone is not production acceptance; confirm the production route and state owner, complete backup and restore, and rehearse the single-writer and rollback steps before any production route change.

## Local preview

Run a static server from this directory, then open its localhost URL. The
browser can install the shell on localhost, but reading requires the Reader
routes above. Remote HTTP is accepted only for a Tailscale IPv4 service address
in `100.64.0.0/10` or a valid `*.ts.net` host; browsers can read and print from that route but will not
install the service worker or cache the shell offline. A synthetic
end-to-end preview can be run from the Debian task workspace without using
private library content.
