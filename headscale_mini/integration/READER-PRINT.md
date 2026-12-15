# Printing from Android

Choose **Print / Save PDF**, select a range and build a preview. Use **Print / Save PDF** in the preview to open Android’s system dialog. The phone can select a printer or save the document. For a tighter Hebrew column on an installation with an older saved preset, set the inside and outside margins to 24 points each and the extra spine gutter to 0. The app preserves saved settings. On continuing Hebrew lines the renderer distributes spare width across word spaces within a limit. Short final lines stay right aligned.

## Where the PDF comes from

1. Reader uses the current authenticated WireGuard connection to post `reader-print-v1` jobs to `/api/print/v1/render`. Each job identifies one book, the selected range, pinned section parts, editions, layout settings and optionally a list of pages.
2. The HermitOS hub checks access and forwards the job to the private Rust worker on the server. The broker handles enrollment. The renderer has a read-only copy of the same pinned library and no invitation or signing keys. Keep its connection private. The isolated emulator test uses a Unix socket in place of the private guest link.
3. The worker validates the manifest and section hashes, resolves the references, and runs the same Rust layout engine as the fallback. A child process renders each job in a temporary directory. Limits include 128 sections, 20 KiB per request, 12,000,000 bytes of PDF and 80 seconds per job.
4. Android displays the returned PDF. Changing media size in the system dialog can request new layout metadata. The system adapter asks for a PDF containing the requested pages. Orientation changes and selected-page writes are separate from the initial preview.
5. For an unsupported range, unavailable server or invalid response, Reader falls back to the local Rust renderer and shows a notice. Local generation still needs the selected passages, either cached or accessible. Canceling a job stops it. No separate switch is required for server printing.

## Check a build

Keep the broker, test keys and app signing inputs private. Use a new disposable fixture and a fresh output path. Run from the workspace root with the Android SDK, build tools and Rust targets configured. The `HUB` here is the native test build of the Reader hub. The live deployment runs the HermitOS build.

```sh
python3 -B tests/asterinas/android_kit.py "$KIT" "$BUILD" "$MINT" "$GOLDEN" "$APP/mint-reader-apk.sh"
"$APP/tests/wire-android/build.sh" "$GOLDEN" "$KIT/check.apk"
install -m 700 "$READER_PROOF" "$KIT/reader-proof"
READER_PRINT_WORKER="$WORKER" tests/asterinas/live-net.sh \
  "$CANDIDATE" "$BUILD" "$HUB" "$RUN" --android-lab "$SNAPSHOT" "$PIN" "$KIT" "$SDK" full
```

Check the following evidence together.

- `reader-print-server.log` should identify a remote result. `print-worker.log` should record a metadata response (kind 1) and PDF bytes (kind 2).
- On an emulator with a print spooler, check the system preview, media change, and actual PDF save. Android can reuse already spooled pages for the final save.
- `reader-print-fallback.log` should show local rendering after the test disconnects the worker. No additional successful worker response should appear for that job.
- Keep raw logs, device identities, invites, APKs and signing files outside published reports. A successful enrollment alone says nothing about PDF generation.

## Preparing the library

Use `reader-vowels SNAPSHOT PIN INDEX INDEX_PIN CACHE.redb REFERENCE.json BASE_DIR` followed by `reader-vowels editions BASE_DIR BASE_PIN EDITIONS_SOURCE CACHE.redb NEW_DIR`. Supply a fresh destination for each pass. The second pin is the first pass’s output manifest digest. Keep the cache between runs. It stores vowel eligibility independently of the transliteration algorithm. The app consumes prefiltered entries and hides empty transliteration columns.

The retained Hebrew text needs at least 80% pointed words. A passage also fails if both opening Hebrew words lack vowels. The check counts Hebrew words, not cantillation or consonant marks. The annotated editions carry their own transliterations and source footnotes.
