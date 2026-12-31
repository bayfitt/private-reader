#!/usr/bin/env python3
"""Headless Chromium regression for the real pinned Shabbat 2a PWA rows.

Run with HTTPS or a Tailscale IPv4 HTTP endpoint for pinned API fixtures:
    READER_SHABBAT_TEST_BASE_URL=http://100.64.0.1:18789 \
        python3 -B tests/pwa_reader_shabbat_2a_browser.py

Run the real PWA catalog, pinned passage, related links, and commentary requests
through a same-origin local proxy to the live endpoint:
    READER_SHABBAT_TEST_PROXY_BASE_URL=http://100.64.0.1:18789 \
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
import ipaddress
import json
import os
from pathlib import Path
import shutil
import selectors
import subprocess
import sys
import tempfile
import threading
import urllib.error
import urllib.request
from urllib.parse import urlsplit


sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
PWA = ROOT / "web" / "private-reader"
sys.path.insert(0, str(ROOT / "tests"))
import shabbat_2a_pinned_pair_regression as pinned  # noqa: E402


APP_HOOK = r"""
window.__shabbatBrowserFixture = {
  state,
  defaultPrintSettings: {
    textSizePt: DEFAULT_PRINT_SETTINGS.textSizePt,
    trackSizesPt: [...DEFAULT_PRINT_SETTINGS.trackSizesPt]
  },
  renderPassage,
  printPassage,
  loadLayoutPlanner,
  loadTransliterator,
  loadMetadata,
  fetchVerifiedSection,
  transliterateVerse,
  sourceWordParts,
  sourceWordValue,
  hasValidWordPair,
  alignCompanionRows,
  matchingCommentaryAnchorReferences,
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
    let rows;
    let activePin;
    let activeMetadata;
    let sectionIndex = 0;
    let pinnedTextDigestsVerified = source.pinned_text_digests_verified === true;
    let relatedLinkCount = 0;
    let selectableCommentaryCount = 0;
    let commentaryTitle = "";
    if (source.mode === "snapshot" || source.mode === "live_api_proxy") {
      mark("snapshot_catalog_ready");
      while ((!reader.state.catalogReady || !reader.state.byTitle.has("Shabbat")) && Date.now() - started < 45000) await wait(50);
      activePin = reader.state.byTitle.get("Shabbat");
      if (!reader.state.catalogReady || !activePin) throw new Error("verified catalog unavailable");
      mark("snapshot_metadata_load");
      activeMetadata = await reader.loadMetadata(activePin);
      mark("snapshot_metadata_loaded");
      sectionIndex = activeMetadata.sections.findIndex(section => clean(section.ref) === "Shabbat 2a");
      if (sectionIndex < 0) throw new Error("section unavailable");
      mark("snapshot_section_ready");
      mark("snapshot_verified_text");
      rows = await reader.fetchVerifiedSection(activeMetadata, sectionIndex);
      if (!Array.isArray(rows) || !rows.length) throw new Error("verified section unavailable");
      pinnedTextDigestsVerified = true;
      const related = await fetch(`/api/related/${encodeURIComponent(activeMetadata.sections[sectionIndex].ref.replaceAll(" ", "_"))}`, { cache: "no-store" })
        .then(response => { if (!response.ok) throw new Error("related metadata unavailable"); return response.json(); });
      const expectedReferences = new Set(rows.map(row => row.reference));
      const commentaryTitles = [...new Set((related.links || []).filter(link =>
        link && link.type === "commentary" && typeof link.index_title === "string" &&
        typeof link.sourceRef === "string" && reader.state.byTitle.has(link.index_title) &&
        (link.sourceRef.startsWith(`${link.index_title} `) || link.sourceRef.startsWith(`${link.index_title}, `)) &&
        reader.matchingCommentaryAnchorReferences(link.anchorRef, expectedReferences).length > 0)
        .map(link => link.index_title))].sort((left, right) => left.localeCompare(right));
      relatedLinkCount = (related.links || []).length;
      selectableCommentaryCount = commentaryTitles.length;
      commentaryTitle = commentaryTitles[0] || "";
      if (!commentaryTitle) throw new Error("pinned commentary unavailable");
      reader.state.commentary.ref = activeMetadata.sections[sectionIndex].ref;
      reader.state.commentary.selected = new Set([commentaryTitle]);
      reader.state.commentary.notes = [];
      reader.state.activeWork = { pin: activePin, metadata: activeMetadata };
    } else {
      mark("pinned_pair_generation");
      const sourceRows = source.rows.map(row => ({ reference: row.reference, hebrew: row.hebrew, english: row.english }));
      const companionRows = new Map(source.rows.map(row => [row.reference, row.companion]));
      const aligned = reader.alignCompanionRows(sourceRows, companionRows);
      if (!aligned) throw new Error("companion alignment rejected");
      rows = await Promise.all(sourceRows.map(async row => {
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
      activePin = { title: "Shabbat" };
      activeMetadata = { title: "Shabbat", sections: [{ ref: "Shabbat 2a" }] };
    }
    const expectedRefs = rows.map(row => row.reference);
    const allExpectedPairsValid = rows.every(row => !row.hebrew.trim() ||
      reader.hasValidWordPair(reader.sourceWordParts(row.hebrew), row.transliterationWords || []));
    if (!allExpectedPairsValid) throw new Error("verified one-to-one pair gate rejected");

    mark("screen_render");
    reader.state.catalogReady = true;
    reader.state.activeSectionIndex = sectionIndex;
    reader.state.activeWork = { pin: activePin, metadata: activeMetadata };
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
    const screen = inspectRows(reader, doc.getElementById("passageContent"), rows);
    const screenRefs = screen.details.map(row => row.reference);
    const screenRowsExact = screen.count === expectedRefs.length &&
      JSON.stringify(screenRefs) === JSON.stringify(expectedRefs) && screen.details.every(row => row.row_ok);
    const screenPlan = englishPlanMatchesDom(doc.getElementById("passageContent"), reader.getLastLayoutPlan());

    mark("print_control_check");
    const printReduceButton = doc.getElementById("printTextSizeSmaller");
    const defaultPrintTextSizePt = reader.defaultPrintSettings.textSizePt;
    const defaultPrintTrackSizesPt = [...reader.defaultPrintSettings.trackSizesPt];
    reader.state.printSettings = {
      ...reader.state.printSettings,
      textSizePt: 12,
      trackSizesPt: [13, 12, 10]
    };
    const printControlBefore = [...reader.state.printSettings.trackSizesPt];
    printReduceButton?.click();
    const printControlAfter = [...reader.state.printSettings.trackSizesPt];
    const reduceAllPrintTextWorks = Boolean(printReduceButton &&
      printReduceButton.getAttribute("aria-label") === "Make all print text smaller" &&
      reader.state.printSettings.textSizePt === 11 &&
      printControlAfter.length === 3 && printControlAfter.every((size, index) => size < printControlBefore[index]) &&
      doc.getElementById("printTextSize").value === "11");
    const printControlsReady = defaultPrintTextSizePt === 12 &&
      JSON.stringify(defaultPrintTrackSizesPt) === JSON.stringify([12, 12, 12]) &&
      reduceAllPrintTextWorks;
    if (!printControlsReady) throw new Error("print text controls failed their default or reduce-all check");

    mark("commentary_setup");
    if (source.mode === "pinned_api_fixture") {
      const notes = rows.map(row => ({
        anchorRef: row.reference,
        sourceTitle: "Synthetic Commentary",
        sourceRef: "Synthetic Commentary 1:1",
        rows: [{ english: "Synthetic footer note." }]
      }));
      reader.setPrintCommentaryLoader(async () => notes);
      reader.state.commentary.selected = new Set(["Synthetic Commentary"]);
    }
    mark("print_settings_setup");
    reader.state.printSettings = {
      scope: "section",
      paper: "letter",
      orientation: "portrait",
      customWidth: 200,
      customHeight: 150,
      margins: { top: 12, bottom: 12, inside: 10, outside: 10 },
      binding: "left",
      gutterMm: 6,
      textSizePt: 12,
      trackSizesPt: [12, 12, 12],
      columnMask: 7,
      fontFamily: "sans",
      pageSizeOverrides: ""
    };
    mark("print_stub_setup");
    let printCalls = 0;
    let printPages = [];
    let commentaryNotesOnlyInFooter = false;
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
        const notes = [...(footer?.querySelectorAll(".print-commentary-note") || [])];
        const noteAnchors = notes.map(note => {
          const reference = note.querySelector(".print-commentary-reference")?.textContent || "";
          return reference.split(" · ", 1)[0].trim();
        });
        let pageAnchorRefs = [];
        try {
          const parsedAnchors = JSON.parse(page.dataset.printReferenceAnchors || "[]");
          if (Array.isArray(parsedAnchors) && parsedAnchors.every(reference => typeof reference === "string")) {
            pageAnchorRefs = parsedAnchors;
          }
        } catch { /* Invalid test metadata fails the page-reference gate below. */ }
        const pageReferenceSet = new Set(pageAnchorRefs);
        const expectedReferenceSet = new Set(expectedRefs);
        const pageAnchorsValid = printed.count > 0
          ? JSON.stringify(pageAnchorRefs) === JSON.stringify(references)
          : pageAnchorRefs.length > 0 && pageAnchorRefs.every(reference =>
            reader.matchingCommentaryAnchorReferences(reference, expectedReferenceSet).length > 0);
        const noteAnchorsMatchRows = pageAnchorsValid && noteAnchors.every(anchor =>
          reader.matchingCommentaryAnchorReferences(anchor, pageReferenceSet).length > 0);
        const footerBottomDelta = footerRect ? Number((pageRect.bottom - footerRect.bottom).toFixed(2)) : null;
        return {
          row_count: printed.count,
          row_refs: references,
          page_reference_anchors: pageAnchorRefs,
          row_word_counts: printed.details.map(row => ({ reference: row.reference, word_count: row.paired_words })),
          rows_exact: printed.count === references.length && printed.details.every(row => row.row_ok),
          footer_visible: Boolean(footer && !footer.hidden),
          commentary_anchors_match_page_rows: noteAnchorsMatchRows,
          commentary_note_count: notes.length,
          page_height_px: Number(pageRect.height.toFixed(2)),
          footer_height_px: footerRect ? Number(footerRect.height.toFixed(2)) : null,
          footer_bottom_delta_px: footerBottomDelta,
          footer_at_bottom: Boolean(footerRect && Math.abs(footerBottomDelta) <= 2),
          footer_overflow: Boolean(footer && footer.scrollHeight > footer.clientHeight + 2)
        };
      });
      commentaryNotesOnlyInFooter = [...root.querySelectorAll(".print-commentary-note")].every(note =>
        Boolean(note.closest(".print-commentary-footer")) && !note.closest(".print-page-body"));
      frame.contentWindow.dispatchEvent(new Event("afterprint"));
    };
    mark("print_call");
    await reader.printPassage();
    mark("print_result_check");
    const printedRefs = printPages.flatMap(page => page.row_refs);
    const printRowsExact = printCalls === 1 && JSON.stringify(printedRefs) === JSON.stringify(expectedRefs) &&
      printPages.filter(page => page.row_count > 0).every(page => page.rows_exact);
    const footers = printPages.filter(page => page.footer_visible);
    const commentaryNoteCount = printPages.reduce((count, page) => count + page.commentary_note_count, 0);
    const commentaryPages = printPages.filter(page => page.commentary_note_count > 0);
    const printFootersAtBottom = footers.length > 0 && footers.every(page =>
      page.footer_at_bottom && !page.footer_overflow);
    const commentaryAnchorsMatchPageRows = commentaryPages.length > 0 && commentaryPages.every(page =>
      page.commentary_anchors_match_page_rows);
    const printDocumentClean = doc.getElementById("printDocument").hidden &&
      doc.getElementById("printDocument").children.length === 0;
    const result = {
      ok: pinnedTextDigestsVerified && allExpectedPairsValid && screenRowsExact && screenPlan.matches &&
        printControlsReady && printRowsExact && commentaryNoteCount > 0 && printFootersAtBottom && commentaryAnchorsMatchPageRows &&
        commentaryNotesOnlyInFooter && printDocumentClean,
      section: "Shabbat 2a",
      mode: source.mode === "live_api_proxy" ? "live_api_proxy" : source.mode === "snapshot" ? "v26_snapshot" : "pinned_api_fixture",
      pinned_text_digests_verified: pinnedTextDigestsVerified,
      row_count: expectedRefs.length,
      row_refs: expectedRefs,
      screen: {
        rendered_row_count: screen.count,
        row_refs_exact: JSON.stringify(screenRefs) === JSON.stringify(expectedRefs),
        one_to_one_word_map: screenRowsExact,
        source_pairs_valid: allExpectedPairsValid,
        paired_word_counts: screen.details.map(row => ({ reference: row.reference, word_count: row.paired_words })),
        english_fits: screen.details.every(row => row.english_fits),
        english_scale_valid: screen.details.every(row => row.english_scale_valid),
        english_scale_matches_wasm_plan: screenPlan.matches,
        english_compression_observed: screenPlan.compressed
      },
      print_controls: {
        default_text_size_pt: defaultPrintTextSizePt,
        default_track_sizes_pt: defaultPrintTrackSizesPt,
        reduce_all_button_works: reduceAllPrintTextWorks
      },
      print: {
        print_calls: printCalls,
        page_count: printPages.length,
        printed_row_count: printedRefs.length,
        row_refs_exact: JSON.stringify(printedRefs) === JSON.stringify(expectedRefs),
        one_to_one_word_map: printRowsExact,
        paired_word_counts: printPages.flatMap(page => page.row_word_counts),
        english_fits: printPages.filter(page => page.row_count > 0).every(page => page.rows_exact),
        visible_footer_page_count: footers.length,
        commentary_pages_with_notes: commentaryPages.length,
        commentary_note_count: commentaryNoteCount,
        commentary_anchors_match_page_rows: commentaryAnchorsMatchPageRows,
        footer_at_page_bottom: printFootersAtBottom,
        no_footer_overflow: footers.length > 0 && footers.every(page => !page.footer_overflow),
        commentary_notes_only_in_footer: commentaryNotesOnlyInFooter,
        page_layouts: printPages.map(page => ({
          row_refs: page.row_refs,
          page_reference_anchors: page.page_reference_anchors,
          row_count: page.row_count,
          commentary_note_count: page.commentary_note_count,
          footer_visible: page.footer_visible,
          page_height_px: page.page_height_px,
          footer_height_px: page.footer_height_px,
          footer_bottom_delta_px: page.footer_bottom_delta_px,
          footer_at_bottom: page.footer_at_bottom,
          commentary_anchors_match_page_rows: page.commentary_anchors_match_page_rows,
          footer_overflow: page.footer_overflow
        })),
        print_document_clean: printDocumentClean
      },
      related_link_count: relatedLinkCount,
      selectable_commentary_count: selectableCommentaryCount,
      synthetic_commentary: source.mode === "pinned_api_fixture",
      passage_text_emitted: false,
      pdf_created: false
    };
    output.textContent = JSON.stringify(result);
    document.body.dataset.result = result.ok ? "pass" : "fail";
  } catch (error) {
    const failure = safeFail(stage);
    failure.error_type = String(error?.name || "Error");
    if (failure.error_type === "ReaderError" && typeof error?.message === "string") {
      failure.reader_error = error.message.slice(0, 160);
    }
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


def start_snapshot_adapter(snapshot_dir: str) -> tuple[subprocess.Popen[str], str]:
    target_dir = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if not target_dir:
        raise RuntimeError("snapshot_target_missing")
    if not Path(snapshot_dir).is_dir():
        raise RuntimeError("snapshot_unavailable")
    manifest = ROOT / "tests" / "pwa_snapshot_api_helper" / "Cargo.toml"
    build_env = os.environ.copy()
    build_env["CARGO_TARGET_DIR"] = target_dir
    build_env.pop("CARGO_BUILD_TARGET", None)
    try:
        built = subprocess.run(
            ["cargo", "build", "--offline", "--manifest-path", str(manifest)],
            env=build_env,
            capture_output=True,
            timeout=600,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise RuntimeError("snapshot_helper_build_failed") from error
    if built.returncode != 0:
        raise RuntimeError("snapshot_helper_build_failed")

    executable = Path(target_dir) / "debug" / "pwa-snapshot-api-helper"
    if not executable.is_file() or not os.access(executable, os.X_OK):
        raise RuntimeError("snapshot_helper_missing")
    helper_env = os.environ.copy()
    helper_env["READER_SHABBAT_TEST_SNAPSHOT_DIR"] = snapshot_dir
    process = subprocess.Popen(
        [str(executable)],
        env=helper_env,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        bufsize=1,
    )
    assert process.stdout is not None
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ)
    try:
        ready = selector.select(timeout=300)
        line = process.stdout.readline().strip() if ready else ""
    finally:
        selector.close()
    if not line.startswith("PORT="):
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
        process.stdout.close()
        raise RuntimeError("snapshot_adapter_start_failed")
    try:
        port = int(line.removeprefix("PORT="))
    except ValueError as error:
        process.terminate()
        process.wait(timeout=5)
        process.stdout.close()
        raise RuntimeError("snapshot_adapter_start_failed") from error
    return process, f"http://127.0.0.1:{port}"


def stop_snapshot_adapter(process: subprocess.Popen[str] | None) -> None:
    if process is None:
        return
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
    if process.stdout is not None:
        process.stdout.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chrome", help="Headless Chrome/Chromium executable")
    args = parser.parse_args()
    snapshot_dir = os.environ.get("READER_SHABBAT_TEST_SNAPSHOT_DIR", "").strip()
    snapshot_mode = bool(snapshot_dir)
    proxy_base_url = os.environ.get("READER_SHABBAT_TEST_PROXY_BASE_URL", "").strip().rstrip("/")
    live_proxy_mode = bool(proxy_base_url)
    if snapshot_mode and live_proxy_mode:
        print(json.dumps({"ok": False, "stage": "snapshot_and_live_proxy_are_mutually_exclusive", "passage_text_emitted": False, "pdf_created": False}))
        return 2
    base_url = os.environ.get("READER_SHABBAT_TEST_BASE_URL", "").strip()
    parsed = urlsplit(base_url) if base_url else None
    tailnet_http = False
    if parsed and parsed.scheme == "http" and parsed.hostname:
        try:
            tailnet_http = ipaddress.IPv4Address(parsed.hostname) in ipaddress.IPv4Network("100.64.0.0/10")
        except ipaddress.AddressValueError:
            tailnet_http = False
    if live_proxy_mode:
        proxy_parsed = urlsplit(proxy_base_url)
        proxy_tailnet_http = False
        if proxy_parsed.scheme == "http" and proxy_parsed.hostname:
            try:
                proxy_tailnet_http = ipaddress.IPv4Address(proxy_parsed.hostname) in ipaddress.IPv4Network("100.64.0.0/10")
            except ipaddress.AddressValueError:
                proxy_tailnet_http = False
        if (proxy_parsed.scheme != "https" and not proxy_tailnet_http) or not proxy_parsed.netloc or proxy_parsed.username or proxy_parsed.password or proxy_parsed.path not in ("", "/") or proxy_parsed.query or proxy_parsed.fragment:
            print(json.dumps({"ok": False, "stage": "https_or_tailnet_http_proxy_origin_required", "passage_text_emitted": False, "pdf_created": False}))
            return 2
    elif not snapshot_mode and (parsed is None or (parsed.scheme != "https" and not tailnet_http) or not parsed.netloc or parsed.username or parsed.password):
        print(json.dumps({"ok": False, "stage": "https_or_tailnet_http_origin_required", "passage_text_emitted": False, "pdf_created": False}))
        return 2
    try:
        chrome = find_chrome(args.chrome)
        rows = [] if snapshot_mode or live_proxy_mode else pinned_rows(base_url)
    except Exception:
        print(json.dumps({"ok": False, "stage": "pinned_source_or_chrome_unavailable", "passage_text_emitted": False, "pdf_created": False}))
        return 2

    fixture = {"mode": "live_api_proxy" if live_proxy_mode else "snapshot"} if snapshot_mode or live_proxy_mode else {"pinned_text_digests_verified": True, "rows": rows}
    data = json.dumps(fixture, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    app_js = (PWA / "app.js").read_text(encoding="utf-8") + "\n" + APP_HOOK
    adapter_process: subprocess.Popen[str] | None = None
    adapter_url = ""
    if snapshot_mode:
        try:
            adapter_process, adapter_url = start_snapshot_adapter(snapshot_dir)
        except Exception:
            print(json.dumps({"ok": False, "stage": "snapshot_adapter_unavailable", "passage_text_emitted": False, "pdf_created": False}))
            return 2
    elif live_proxy_mode:
        adapter_url = proxy_base_url

    completed: subprocess.CompletedProcess[str] | None = None
    try:
        with tempfile.TemporaryDirectory(prefix="reader-shabbat-browser-") as temporary:
            root = Path(temporary)
            (root / "reader").symlink_to(PWA, target_is_directory=True)

            class Handler(http.server.SimpleHTTPRequestHandler):
                def log_message(self, _format: str, *_args: object) -> None:
                    pass

                def reply(self, body: bytes, content_type: str, status: int = 200) -> None:
                    self.send_response(status)
                    self.send_header("Content-Type", content_type)
                    self.send_header("Content-Length", str(len(body)))
                    self.send_header("Cache-Control", "no-store")
                    self.end_headers()
                    if body:
                        self.wfile.write(body)

                def proxy_api(self) -> None:
                    try:
                        request = urllib.request.Request(f"{adapter_url}{self.path}", headers={"Accept": self.headers.get("Accept", "*/*")})
                        with urllib.request.urlopen(request, timeout=60) as response:
                            body = response.read()
                            status = response.status
                            content_type = response.headers.get("Content-Type", "application/octet-stream")
                    except urllib.error.HTTPError as response:
                        body = response.read()
                        status = response.code
                        content_type = response.headers.get("Content-Type", "application/octet-stream")
                    except (OSError, urllib.error.URLError):
                        self.reply(b"", "text/plain; charset=utf-8", 502)
                        return
                    self.reply(body, content_type, status)

                def do_GET(self) -> None:
                    path = urlsplit(self.path).path
                    if path == "/fixture.html":
                        self.reply(FIXTURE_HTML.encode("utf-8"), "text/html; charset=utf-8")
                    elif path == "/fixture-data.json":
                        self.reply(data, "application/json; charset=utf-8")
                    elif path == "/reader/app.js":
                        self.reply(app_js.encode("utf-8"), "text/javascript; charset=utf-8")
                    elif (snapshot_mode or live_proxy_mode) and (path.startswith("/api/") or path.startswith("/reader-data/") or path == "/library-data.js" or path.startswith("/static/")):
                        self.proxy_api()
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
                    completed = subprocess.run(command, capture_output=True, text=True, timeout=180, check=False)
                except subprocess.TimeoutExpired:
                    completed = None
                finally:
                    server.shutdown()
                    thread.join(timeout=2)
    finally:
        stop_snapshot_adapter(adapter_process)

    if completed is None or completed.returncode != 0:
        mode = "live_api_proxy" if live_proxy_mode else "v26_snapshot" if snapshot_mode else "pinned_api_fixture"
        print(json.dumps({"ok": False, "stage": "headless_chromium_failed", "mode": mode, "passage_text_emitted": False, "pdf_created": False}))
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
