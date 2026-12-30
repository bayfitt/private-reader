#!/usr/bin/env python3
"""Headless Chromium regression for the real pinned Shabbat 2a PWA rows.

Run with:
    READER_SHABBAT_TEST_BASE_URL=https://<reader-origin> \
        python3 -B tests/pwa_reader_shabbat_2a_browser.py

The three source editions are fetched and digest-checked by the sibling
``shabbat_2a_pinned_pair_regression.py`` helper. Source rows are passed to
Chromium in memory, never written to disk or included in command output. The
candidate PWA's layout/transliteration WASM and print-page code run unchanged.
"""

from __future__ import annotations

import argparse
import html.parser
import http.server
import json
import os
from pathlib import Path
import shutil
import socketserver
import subprocess
import sys
import tempfile
import threading
from urllib.parse import urlsplit


sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
PWA = ROOT / "web" / "private-reader"
sys.path.insert(0, str(ROOT / "tests"))
import shabbat_2a_pinned_pair_regression as pinned  # noqa: E402


APP_HOOK = r"""
window.__shabbatBrowserFixture = {
  state,
  renderPassage,
  printPassage,
  loadLayoutPlanner,
  loadTransliterator,
  transliterateVerse,
  sourceWordParts,
  sourceWordValue,
  hasValidWordPair,
  alignCompanionRows,
  setPrintCommentaryLoader: loader => { loadPrintCommentary = loader; },
  getLastLayoutPlan: () => lastPassageLayoutPlan
};
"""


FIXTURE_HTML = r'''<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Shabbat 2a browser regression</title>
<style>html,body{margin:0;background:#fff}iframe{display:block;width:680px;height:920px;border:0}pre{white-space:pre-wrap}</style></head>
<body><iframe id="reader" src="/reader/index.html" title="Reader fixture"></iframe><pre id="result">RUNNING</pre>
<script>
const frame = document.getElementById("reader");
const output = document.getElementById("result");
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const clean = value => String(value || "").replace(/\s+/gu, " ").trim();
const sameWords = (left, right) => left.length === right.length && left.every((word, index) => word === right[index]);
const safeFail = stage => ({ ok: false, stage, passage_text_emitted: false, pdf_created: false });

function resultWordText(reader, source) {
  return reader.sourceWordParts(source).map(reader.sourceWordValue);
}

function lineWords(line, track) {
  const body = line.querySelector(`.${track}-column .line-body`);
  const value = clean(body?.textContent || "");
  return value ? value.split(/\s+/u) : [];
}

function inspectRows(reader, root, expectedRows) {
  const nodes = [...root.querySelectorAll(".verse-row")];
  const details = nodes.map(node => {
    const reference = node.dataset.reference || "";
    const expected = expectedRows.find(row => row.reference === reference);
    if (!expected) return { reference, row_ok: false, paired_words: 0, english_fits: false };
    const expectedHebrew = resultWordText(reader, expected.hebrew);
    const expectedLatin = expected.transliterationWords;
    const expectedEnglish = clean(resultWordText(reader, expected.english).join(" "));
    const lines = [...node.querySelectorAll(".verse-line")];
    const actualHebrew = [];
    const actualLatin = [];
    let linePairsExact = lines.length > 0;
    let englishFits = true;
    let englishScaleValid = true;
    for (const line of lines) {
      const hebrewWords = lineWords(line, "hebrew");
      const latinWords = lineWords(line, "transliteration");
      if ((hebrewWords.length > 0) !== (latinWords.length > 0) || hebrewWords.length !== latinWords.length) {
        linePairsExact = false;
      }
      actualHebrew.push(...hebrewWords);
      actualLatin.push(...latinWords);
      const englishBody = line.querySelector(".english-column .line-body");
      const englishColumn = line.querySelector(".english-column");
      if (englishBody && englishColumn && clean(englishBody.textContent)) {
        const bodyRect = englishBody.getBoundingClientRect();
        const columnRect = englishColumn.getBoundingClientRect();
        if (bodyRect.left < columnRect.left - 2 || bodyRect.right > columnRect.right + 2) englishFits = false;
        const scale = Number(englishBody.style.getPropertyValue("--line-scale-x") || "1");
        if (!Number.isFinite(scale) || scale <= 0 || scale > 1.001) englishScaleValid = false;
      }
    }
    const pairsExact = linePairsExact && sameWords(actualHebrew, expectedHebrew) &&
      sameWords(actualLatin, expectedLatin) && actualHebrew.length === actualLatin.length;
    const actualEnglish = clean([...node.querySelectorAll(".english-column .line-body")]
      .map(body => body.textContent).join(" "));
    return {
      reference,
      row_ok: pairsExact && actualEnglish === expectedEnglish && englishFits && englishScaleValid,
      paired_words: actualHebrew.length,
      exact_hebrew_words: sameWords(actualHebrew, expectedHebrew),
      exact_transliteration_words: sameWords(actualLatin, expectedLatin),
      english_exact: actualEnglish === expectedEnglish,
      english_fits: englishFits,
      english_scale_valid: englishScaleValid
    };
  });
  return { count: nodes.length, details };
}

function englishPlanMatchesDom(root, plan) {
  const placements = plan?.rows?.filter(row => row.track === 2) || [];
  if (!placements.length) return { matches: false, compressed: false };
  let matches = true;
  for (const placement of placements) {
    const verse = [...root.querySelectorAll(".verse-row")]
      .find(node => node.dataset.reference === placement.reference);
    const line = [...(verse?.querySelectorAll(".verse-line") || [])]
      .find(node => Number(node.dataset.planRow) === placement.row);
    const text = line?.querySelector('.verse-column[data-track="2"] .verse-text');
    const body = text?.querySelector(".line-body");
    const layoutScale = Number(text?.dataset.layoutScale);
    const bodyScale = Number(body?.style.getPropertyValue("--line-scale-x"));
    if (!text || !body || Math.abs(layoutScale - placement.scale) > 0.00001 ||
        Math.abs(bodyScale - placement.scale) > 0.00001) matches = false;
  }
  return { matches, compressed: placements.some(row => row.scale < 0.999) };
}

async function run() {
  let stage = "fixture_data";
  const mark = value => {
    stage = value;
    output.textContent = JSON.stringify(safeFail(stage));
  };
  try {
    const source = await fetch("/fixture-data.json", { cache: "no-store" }).then(response => {
      if (!response.ok) throw new Error("source unavailable");
      return response.json();
    });
    const started = Date.now();
    mark("pwa_ready");
    while (!frame.contentWindow.__shabbatBrowserFixture && Date.now() - started < 15000) await wait(25);
    const reader = frame.contentWindow.__shabbatBrowserFixture;
    if (!reader) throw new Error("app hook unavailable");
    const doc = frame.contentDocument;
    mark("layout_wasm_load");
    await reader.loadLayoutPlanner();
    mark("transliteration_wasm_load");
    const transliterator = await reader.loadTransliterator();
    mark("pinned_pair_generation");
    const sourceRows = source.rows.map(row => ({ reference: row.reference, hebrew: row.hebrew, english: row.english }));
    const companionRows = new Map(source.rows.map(row => [row.reference, row.companion]));
    const aligned = reader.alignCompanionRows(sourceRows, companionRows);
    if (!aligned) throw new Error("companion alignment rejected");
    const rows = await Promise.all(sourceRows.map(async row => {
      const hebrewParts = reader.sourceWordParts(row.hebrew);
      const companionParts = aligned.get(row.reference) || [];
      const latin = await Promise.all(companionParts.map(parts =>
        reader.transliterateVerse(transliterator,
          reader.sourceWordValue(parts).replace(/[\u0591-\u05af\u05bd]/gu, ""))));
      if (!reader.hasValidWordPair(hebrewParts, latin)) throw new Error("pair gate rejected");
      return {
        ...row,
        transliteration: latin.join(" "),
        transliterationWords: latin,
        transliterationCantillationWords: [...latin],
        alignmentSource: "verified-vocalized-companion"
      };
    }));

    mark("screen_render");
    reader.state.catalogReady = true;
    reader.state.activeSectionIndex = 0;
    reader.state.activeWork = {
      pin: { title: "Shabbat" },
      metadata: { title: "Shabbat", sections: [{ ref: "Shabbat 2a" }] }
    };
    Object.assign(reader.state.settings, {
      layout: "continuous",
      columnMask: 7,
      englishCompressionEnabled: true,
      englishCompressionLimit: 50,
      englishHyphenation: false,
      transliterationCompressionEnabled: true,
      transliterationCompressionLimit: 0,
      transliterationCantillation: false
    });
    reader.state.activeRows = rows;
    doc.body.dataset.readerView = "reader";
    doc.body.dataset.readingLayout = "continuous";
    doc.body.dataset.auth = "connected";
    doc.getElementById("readerView").hidden = false;
    doc.getElementById("welcomeView").hidden = true;
    doc.getElementById("passageWork").textContent = "Shabbat";
    doc.getElementById("passageReference").textContent = "Shabbat 2a";
    reader.renderPassage();
    await wait(100);
    const expectedRefs = source.rows.map(row => row.reference);
    const screen = inspectRows(reader, doc.getElementById("passageContent"), rows);
    const screenRefs = screen.details.map(row => row.reference);
    const screenRowsExact = screen.count === expectedRefs.length &&
      JSON.stringify(screenRefs) === JSON.stringify(expectedRefs) && screen.details.every(row => row.row_ok);
    const screenPlan = englishPlanMatchesDom(doc.getElementById("passageContent"), reader.getLastLayoutPlan());

    mark("commentary_setup");
    const notes = rows.map(row => ({
      anchorRef: row.reference,
      sourceTitle: "Synthetic Commentary",
      sourceRef: "Synthetic Commentary 1:1",
      rows: [{ english: "Synthetic footer note." }]
    }));
    reader.setPrintCommentaryLoader(async () => notes);
    reader.state.commentary.selected = new Set(["Synthetic Commentary"]);
    mark("print_settings_setup");
    reader.state.printSettings = {
      scope: "section",
      paper: "custom",
      orientation: "portrait",
      customWidth: 200,
      customHeight: 150,
      margins: { top: 8, bottom: 8, inside: 8, outside: 8 },
      binding: "left",
      gutterMm: 0,
      textSizePt: 14,
      trackSizesPt: [16, 12, 9],
      columnMask: 7,
      fontFamily: "serif",
      pageSizeOverrides: ""
    };
    mark("print_stub_setup");
    let printCalls = 0;
    let printPages = [];
    frame.contentWindow.print = () => {
      printCalls += 1;
      const root = doc.getElementById("printDocument");
      frame.contentWindow.dispatchEvent(new Event("beforeprint"));
      root.style.display = "block";
      root.style.position = "static";
      root.style.left = "auto";
      root.style.visibility = "visible";
      printPages = [...root.querySelectorAll(".print-commentary-page")].map(page => {
        const footer = page.querySelector(".print-commentary-footer");
        const pageRect = page.getBoundingClientRect();
        const footerRect = footer?.getBoundingClientRect();
        const printed = inspectRows(reader, page.querySelector(".print-page-body"), rows);
        const references = printed.details.map(row => row.reference);
        return {
          row_count: printed.count,
          row_refs: references,
          row_word_counts: printed.details.map(row => ({ reference: row.reference, word_count: row.paired_words })),
          rows_exact: printed.count === references.length && printed.details.every(row => row.row_ok),
          footer_visible: Boolean(footer && !footer.hidden),
          footer_matches_rows: Boolean(footer && references.every(reference => footer.textContent.includes(reference))),
          footer_at_bottom: Boolean(footerRect && Math.abs(pageRect.bottom - footerRect.bottom) <= 2),
          footer_overflow: Boolean(footer && footer.scrollHeight > footer.clientHeight + 2)
        };
      });
      frame.contentWindow.dispatchEvent(new Event("afterprint"));
    };
    mark("print_call");
    await reader.printPassage();
    mark("print_result_check");
    const printedRefs = printPages.flatMap(page => page.row_refs);
    const printRowsExact = printCalls === 1 && JSON.stringify(printedRefs) === JSON.stringify(expectedRefs) &&
      printPages.filter(page => page.row_count > 0).every(page => page.rows_exact);
    const footers = printPages.filter(page => page.footer_visible);
    const printFootersAtBottom = footers.length > 0 && footers.every(page =>
      page.footer_matches_rows && page.footer_at_bottom && !page.footer_overflow);
    const printDocumentClean = doc.getElementById("printDocument").hidden &&
      doc.getElementById("printDocument").children.length === 0;
    const result = {
      ok: source.source_digests_verified === true && screenRowsExact && screenPlan.matches &&
        printRowsExact && printFootersAtBottom && printDocumentClean,
      section: "Shabbat 2a",
      source_digests_verified: source.source_digests_verified === true,
      row_count: expectedRefs.length,
      row_refs: expectedRefs,
      screen: {
        rendered_row_count: screen.count,
        row_refs_exact: JSON.stringify(screenRefs) === JSON.stringify(expectedRefs),
        one_to_one_word_map: screenRowsExact,
        paired_word_counts: screen.details.map(row => ({ reference: row.reference, word_count: row.paired_words })),
        english_fits: screen.details.every(row => row.english_fits),
        english_scale_valid: screen.details.every(row => row.english_scale_valid),
        english_scale_matches_wasm_plan: screenPlan.matches,
        english_compression_observed: screenPlan.compressed
      },
      print: {
        print_calls: printCalls,
        page_count: printPages.length,
        printed_row_count: printedRefs.length,
        row_refs_exact: JSON.stringify(printedRefs) === JSON.stringify(expectedRefs),
        one_to_one_word_map: printRowsExact,
        paired_word_counts: printPages.flatMap(page => page.row_word_counts),
        english_fits: printPages.filter(page => page.row_count > 0).every(page => page.rows_exact),
        commentary_footer_count: footers.length,
        footer_matches_page_rows: footers.length > 0 && footers.every(page => page.footer_matches_rows),
        footer_at_page_bottom: printFootersAtBottom,
        no_footer_overflow: footers.length > 0 && footers.every(page => !page.footer_overflow),
        print_document_clean: printDocumentClean
      },
      synthetic_commentary: true,
      passage_text_emitted: false,
      pdf_created: false
    };
    output.textContent = JSON.stringify(result);
    document.body.dataset.result = result.ok ? "pass" : "fail";
  } catch (error) {
    const failure = safeFail(stage);
    failure.error_type = String(error?.name || "Error");
    output.textContent = JSON.stringify(failure);
    document.body.dataset.result = "fail";
  }
}
setTimeout(run, 100);
</script></body></html>'''


class ResultParser(html.parser.HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.in_result = False
        self.result: list[str] = []
        self.body_result = ""

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attributes = dict(attrs)
        if tag == "body":
            self.body_result = attributes.get("data-result", "") or ""
        if tag == "pre" and attributes.get("id") == "result":
            self.in_result = True

    def handle_endtag(self, tag: str) -> None:
        if tag == "pre" and self.in_result:
            self.in_result = False

    def handle_data(self, data: str) -> None:
        if self.in_result:
            self.result.append(data)


class QuietServer(http.server.ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def pinned_rows(base_url: str) -> list[dict[str, str]]:
    hebrew_tree = pinned.fetch_edition(base_url, *pinned.EDITIONS["hebrew"][:2])
    english_tree = pinned.fetch_edition(base_url, *pinned.EDITIONS["english"][:2])
    companion_tree = pinned.fetch_edition(base_url, *pinned.EDITIONS["companion"][:2])
    hebrew: dict[str, str] = {}
    english: dict[str, str] = {}
    companion: dict[str, str] = {}
    pinned.flatten_text(hebrew_tree, pinned.SECTION, hebrew)
    pinned.flatten_text(english_tree, pinned.SECTION, english)
    pinned.flatten_text(companion_tree, pinned.SECTION, companion)
    refs = sorted(set(hebrew) | set(english))
    if refs != pinned.EXPECTED_REFS or any(reference not in companion for reference in refs):
        raise pinned.RegressionError("Pinned source rows did not match the seven-row section.")
    return [
        {
            "reference": reference,
            "hebrew": hebrew.get(reference, ""),
            "english": english.get(reference, ""),
            "companion": companion[reference],
        }
        for reference in refs
    ]


def find_chrome(explicit: str | None) -> str:
    candidates = [explicit, os.environ.get("CHROME_BIN")]
    candidates.extend(shutil.which(name) for name in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser"))
    for candidate in candidates:
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise RuntimeError("chrome_missing")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chrome", help="Headless Chrome/Chromium executable")
    args = parser.parse_args()
    base_url = os.environ.get("READER_SHABBAT_TEST_BASE_URL", "").strip()
    parsed = urlsplit(base_url)
    if parsed.scheme != "https" or not parsed.netloc or parsed.username or parsed.password:
        print(json.dumps({"ok": False, "stage": "https_origin_required", "passage_text_emitted": False, "pdf_created": False}))
        return 2
    try:
        rows = pinned_rows(base_url)
        chrome = find_chrome(args.chrome)
    except Exception:
        print(json.dumps({"ok": False, "stage": "pinned_source_or_chrome_unavailable", "passage_text_emitted": False, "pdf_created": False}))
        return 2

    data = json.dumps({"source_digests_verified": True, "rows": rows}, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    app_js = (PWA / "app.js").read_text(encoding="utf-8") + "\n" + APP_HOOK
    with tempfile.TemporaryDirectory(prefix="reader-shabbat-browser-") as temporary:
        root = Path(temporary)
        (root / "reader").symlink_to(PWA, target_is_directory=True)

        class Handler(http.server.SimpleHTTPRequestHandler):
            def log_message(self, _format: str, *_args: object) -> None:
                pass

            def reply(self, body: bytes, content_type: str) -> None:
                self.send_response(200)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                path = urlsplit(self.path).path
                if path == "/fixture.html":
                    self.reply(FIXTURE_HTML.encode("utf-8"), "text/html; charset=utf-8")
                elif path == "/fixture-data.json":
                    self.reply(data, "application/json; charset=utf-8")
                elif path == "/reader/app.js":
                    self.reply(app_js.encode("utf-8"), "text/javascript; charset=utf-8")
                else:
                    super().do_GET()

        handler = lambda *server_args, **server_kwargs: Handler(*server_args, directory=str(root), **server_kwargs)
        with QuietServer(("127.0.0.1", 0), handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            url = f"http://127.0.0.1:{server.server_address[1]}/fixture.html"
            command = [
                chrome,
                "--headless=new",
                "--no-sandbox",
                "--disable-gpu",
                "--disable-dev-shm-usage",
                "--disable-background-networking",
                "--disable-default-apps",
                "--disable-service-worker",
                "--disable-cache",
                "--no-first-run",
                "--no-default-browser-check",
                f"--user-data-dir={root / 'chrome-profile'}",
                "--window-size=1280,1000",
                "--virtual-time-budget=60000",
                "--dump-dom",
                url,
            ]
            try:
                completed = subprocess.run(command, capture_output=True, text=True, timeout=90, check=False)
            except subprocess.TimeoutExpired:
                completed = None
            finally:
                server.shutdown()
                thread.join(timeout=2)

    if completed is None or completed.returncode != 0:
        print(json.dumps({"ok": False, "stage": "headless_chromium_failed", "passage_text_emitted": False, "pdf_created": False}))
        return 1
    parsed_dom = ResultParser()
    parsed_dom.feed(completed.stdout)
    try:
        result = json.loads("".join(parsed_dom.result))
    except json.JSONDecodeError:
        result = {
            "ok": False,
            "stage": "browser_result_missing",
            "body_result": parsed_dom.body_result,
            "result_present": bool(parsed_dom.result),
            "result_length": sum(len(part) for part in parsed_dom.result),
            "passage_text_emitted": False,
            "pdf_created": False,
        }
    print(json.dumps(result, separators=(",", ":")))
    return 0 if parsed_dom.body_result == "pass" and result.get("ok") is True else 1


if __name__ == "__main__":
    raise SystemExit(main())
