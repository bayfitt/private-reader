#!/usr/bin/env python3
"""Run focused Private Reader PWA reflow and print checks in local Chrome.

Usage: python3 tests/pwa_reader_print_reflow.py [--chrome /path/to/chrome]
The harness copies the PWA into a temporary directory and never writes a PDF.
"""

from __future__ import annotations

import argparse
import http.server
import os
from pathlib import Path
import shutil
import socketserver
import subprocess
import tempfile
import threading


ROOT = Path(__file__).resolve().parents[1]
PWA = ROOT / "web" / "private-reader"


FIXTURE = r'''<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Private Reader reflow and print regression</title>
<style>html,body{margin:0;font:14px sans-serif}iframe{display:block;width:320px;height:900px;border:0}pre{white-space:pre-wrap}</style></head>
<body><iframe id="reader" src="./reader/index.html" title="Synthetic Private Reader"></iframe><pre id="result">RUNNING</pre>
<script>
const frame = document.getElementById("reader");
const output = document.getElementById("result");
const app = () => frame.contentWindow.__fixtureApi;
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const normalized = value => String(value || "").replace(/\s+/g, " ").trim();
const heWords = ["אָב", "בָּרָא", "אֱלֹהִים", "אֵת", "הַשָּׁמַיִם", "וְאֵת", "הָאָרֶץ", "וַיֹּאמֶר", "יְהִי", "אוֹר", "וְהָיָה", "יוֹם"];
const latinWords = ["av", "bara", "elohim", "et", "hashamayim", "ve'et", "ha'aretz", "vayomer", "yehi", "or", "vehaya", "yom"];
const english = "At the very beginning of a remarkably quiet morning every small detail appeared to gather around the central work while distant clouds drifted slowly above the broad fields and bright rivers toward the far horizon.";
const rows = Array.from({length: 14}, (_, index) => ({
  reference: `Fixture Work 1:${index + 1}`,
  hebrew: heWords.join(" "),
  transliteration: latinWords.join(" "),
  transliterationWords: [...latinWords],
  english,
  alignmentSource: "deterministic-browser-fixture"
}));

function inspectPassage(root) {
  const verses = [...root.querySelectorAll(".verse-row")];
  const details = verses.map(verse => {
    const lines = [...verse.querySelectorAll(".verse-line")];
    let pairedWordCursor = 0;
    const lineDetails = lines.map(line => {
      const hebrew = line.querySelector(".hebrew-column .line-body");
      const latin = line.querySelector(".transliteration-column .line-body");
      const englishBody = line.querySelector(".english-column .line-body");
      const englishText = line.querySelector(".english-column .verse-text");
      const englishColumn = line.querySelector(".english-column");
      const bounds = englishBody?.getBoundingClientRect();
      const columnBounds = englishColumn?.getBoundingClientRect();
      const lineHeight = englishText ? parseFloat(frame.contentWindow.getComputedStyle(englishText).lineHeight) : 0;
      const hebrewText = normalized(hebrew?.textContent);
      const latinText = normalized(latin?.textContent);
      const hebrewWordsOnLine = hebrewText ? hebrewText.split(/\s+/u) : [];
      const latinWordsOnLine = latinText ? latinText.split(/\s+/u) : [];
      const hebrewWordCount = hebrewWordsOnLine.length;
      const latinWordCount = latinWordsOnLine.length;
      const expectedHebrewWords = heWords.slice(pairedWordCursor, pairedWordCursor + hebrewWordCount);
      const expectedLatinWords = latinWords.slice(pairedWordCursor, pairedWordCursor + latinWordCount);
      const pairedWordsExact = hebrewWordCount > 0 && hebrewWordCount === latinWordCount &&
        expectedHebrewWords.length === hebrewWordCount && expectedLatinWords.length === latinWordCount &&
        hebrewWordsOnLine.every((word, index) => word === expectedHebrewWords[index]) &&
        latinWordsOnLine.every((word, index) => word === expectedLatinWords[index]);
      if (pairedWordsExact) pairedWordCursor += hebrewWordCount;
      return {
        hebrew: Boolean(hebrew), latin: Boolean(latin), english: Boolean(englishBody),
        hebrewWordCount, latinWordCount,
        pairedWordCounts: hebrewWordCount > 0 && hebrewWordCount === latinWordCount,
        pairedWordsExact,
        englishScale: englishBody ? Number(englishBody.style.getPropertyValue("--line-scale-x")) : null,
        englishHeight: bounds?.height || 0, lineHeight,
        englishRight: bounds?.right || 0, columnRight: columnBounds?.right || 0
      };
    });
    const trackText = selector => normalized([...verse.querySelectorAll(selector)].map(node => node.textContent).join(" "));
    return {
      reference: verse.dataset.reference,
      lines: lines.length,
      allTracksPaired: lineDetails.length > 0 && lineDetails.every(line => line.hebrew && line.latin && line.english),
      pairedWordCount: pairedWordCursor,
      linePairsExact: lineDetails.length > 0 && lineDetails.every(line => line.pairedWordsExact) && pairedWordCursor === heWords.length,
      englishFits: lineDetails.every(line => line.englishHeight <= line.lineHeight + 2 && line.englishRight <= line.columnRight + 2),
      hebrewText: trackText(".hebrew-column .line-body"),
      latinText: trackText(".transliteration-column .line-body"),
      englishText: trackText(".english-column .line-body"),
      lineDetails
    };
  });
  return { count: verses.length, details };
}

function printControlsHiddenByCss(doc) {
  for (const sheet of [...doc.styleSheets]) {
    let rules;
    try { rules = [...sheet.cssRules]; } catch { continue; }
    for (const rule of rules) {
      if (rule.type !== frame.contentWindow.CSSRule.MEDIA_RULE || !rule.conditionText.includes("print")) continue;
      const text = [...rule.cssRules].map(nested => nested.cssText || "").join(" ");
      if (text.includes(".reader-toolbar") && text.includes(".settings-dialog") && text.includes(".reader-controls-launcher") && text.includes("display: none")) return true;
    }
  }
  return false;
}

async function run() {
  try {
    const started = Date.now();
    while (!app() && Date.now() - started < 8000) await wait(25);
    if (!app()) throw new Error("fixture API did not initialize");
    const reader = app();
    const win = frame.contentWindow;
    const doc = frame.contentDocument;
    const serviceWorkerSource = await fetch("./reader/sw.js").then(response => response.text());
    const serviceWorkerCacheRevised = /const CACHE = "private-reader-shell-v15-print-controls-parity";/u.test(serviceWorkerSource);
    await doc.fonts.ready;
    doc.body.dataset.readerView = "reader";
    doc.body.dataset.readingLayout = "continuous";
    doc.body.dataset.auth = "connected";
    doc.getElementById("readerView").hidden = false;
    doc.getElementById("welcomeView").hidden = true;
    doc.getElementById("passageWork").textContent = "Fixture Work";
    doc.getElementById("passageReference").textContent = "Fixture Work 1";
    reader.state.activeRows = rows;
    reader.state.activeSectionIndex = 0;
    reader.state.activeWork = { pin: { title: "Fixture Work" }, metadata: { title: "Fixture Work", sections: [{ ref: "Fixture Work 1" }] } };
    Object.assign(reader.state.settings, {
      layout: "continuous", columnMask: 7, columnSpacing: 10,
      trackScales: [1, 1, 1], englishCompressionEnabled: true,
      englishCompressionLimit: 50, englishHyphenation: false,
      transliterationCompressionEnabled: true, transliterationCompressionLimit: 0,
      transliterationCantillation: false
    });
    reader.renderPassage();
    const lineSpacingControl = doc.getElementById("lineSpacing");
    const lineSpacingRangeMatchesAndroid = lineSpacingControl.min === "1.25" &&
      lineSpacingControl.max === "2.65" && lineSpacingControl.step === "0.01";
    const previousLineSpacing = reader.state.settings.lineSpacing;
    const savedDisplaySettings = () => JSON.parse(win.localStorage.getItem("private-reader.display-settings.v1") || "{}");
    lineSpacingControl.value = "1.26";
    lineSpacingControl.dispatchEvent(new Event("input", { bubbles: true }));
    const lineSpacingHundredthPersists = Math.abs(reader.state.settings.lineSpacing - 1.26) < 0.0001 &&
      Math.abs(savedDisplaySettings().lineSpacing - 1.26) < 0.0001;
    lineSpacingControl.value = String(previousLineSpacing);
    lineSpacingControl.dispatchEvent(new Event("input", { bubbles: true }));

    const androidPaperSizes = {
      letter: [215.9, 279.4], legal: [215.9, 355.6], tabloid: [279.4, 431.8],
      a3: [297, 420], a4: [210, 297], a5: [148, 210], b5: [176, 250], executive: [184.15, 266.7]
    };
    const printPaperControl = doc.getElementById("printPaper");
    const paperOptions = [...printPaperControl.options].map(option => option.value);
    const printPaperOptionsMatchAndroid = JSON.stringify(paperOptions) ===
      JSON.stringify(["letter", "legal", "tabloid", "a3", "a4", "a5", "b5", "executive", "custom"]);
    const printPaperDimensionsMatchAndroid = Object.entries(androidPaperSizes).every(([paper, expected]) => {
      const dimensions = reader.printDimensions({ ...reader.state.printSettings, paper, orientation: "portrait" });
      return Math.abs(dimensions.width - expected[0]) < 0.05 && Math.abs(dimensions.height - expected[1]) < 0.05;
    });
    const savedPrintSettings = () => JSON.parse(win.localStorage.getItem("private-reader.print-settings.v1") || "{}");
    printPaperControl.value = "tabloid";
    printPaperControl.dispatchEvent(new Event("change", { bubbles: true }));
    const printPaperSelectionPersists = reader.state.printSettings.paper === "tabloid" && savedPrintSettings().paper === "tabloid";
    printPaperControl.value = "letter";
    printPaperControl.dispatchEvent(new Event("change", { bubbles: true }));

    const marginControls = ["printMarginTop", "printMarginBottom", "printMarginInside", "printMarginOutside"]
      .map(id => doc.getElementById(id));
    const printBoundsMatchAndroid = marginControls.every(control => control.max === "254") &&
      doc.getElementById("printGutter").max === "254";
    const topMarginControl = doc.getElementById("printMarginTop");
    topMarginControl.value = "254";
    topMarginControl.dispatchEvent(new Event("change", { bubbles: true }));
    const margin254Persists = reader.state.printSettings.margins.top === 254 && savedPrintSettings().margins.top === 254;
    topMarginControl.value = "12";
    topMarginControl.dispatchEvent(new Event("change", { bubbles: true }));
    topMarginControl.value = "255";
    topMarginControl.dispatchEvent(new Event("change", { bubbles: true }));
    const marginAbove254Rejected = reader.state.printSettings.margins.top === 12 && topMarginControl.value === "12" &&
      doc.getElementById("toast").textContent.includes("0–254 mm");

    const gutterControl = doc.getElementById("printGutter");
    gutterControl.value = "254";
    gutterControl.dispatchEvent(new Event("change", { bubbles: true }));
    const gutter254Persists = reader.state.printSettings.gutterMm === 254 && savedPrintSettings().gutterMm === 254;
    gutterControl.value = "0";
    gutterControl.dispatchEvent(new Event("change", { bubbles: true }));
    gutterControl.value = "255";
    gutterControl.dispatchEvent(new Event("change", { bubbles: true }));
    const gutterAbove254Rejected = reader.state.printSettings.gutterMm === 0 && gutterControl.value === "0" &&
      doc.getElementById("toast").textContent.includes("0–254 mm");

    const clampedPrintSettings = reader.normalizePrintSettings({
      paper: "a3", margins: { top: 500, bottom: 300, inside: 255, outside: 254 }, gutterMm: 999
    });
    const printSettingsClampAt254 = Object.values(clampedPrintSettings.margins).every(value => value === 254) &&
      clampedPrintSettings.gutterMm === 254;
    const restorablePrintSettings = JSON.parse(JSON.stringify(reader.state.printSettings));
    reader.state.printSettings = reader.normalizePrintSettings({
      ...restorablePrintSettings, paper: "custom", customWidth: 100, customHeight: 100,
      margins: { top: 30, bottom: 30, inside: 20, outside: 20 }, gutterMm: 10
    });
    const printGeometryStillFailsClosed = reader.validatePrintLayout().error?.includes("leave at least 50 mm") === true;
    reader.state.printSettings = restorablePrintSettings;
    reader.syncPrintControls();

    const passage = doc.getElementById("passageContent");
    const narrowWidth = passage.clientWidth;
    const anchorBeforeRow = passage.querySelectorAll(".verse-row")[4];
    win.scrollTo(0, Math.max(0, anchorBeforeRow.getBoundingClientRect().top - 140));
    await wait(150);
    const storedAnchorBeforeResize = reader.getReflowAnchor();
    const anchorReference = storedAnchorBeforeResize?.reference || anchorBeforeRow.dataset.reference;
    const trackedBeforeRow = [...passage.querySelectorAll(".verse-row")]
      .find(row => row.dataset.reference === anchorReference);
    const anchorTopBefore = trackedBeforeRow?.getBoundingClientRect().top ?? null;
    const narrowLines = trackedBeforeRow?.querySelectorAll(".verse-line").length || 0;
    const scrollBeforeResize = win.scrollY;

    frame.style.width = "860px";
    win.dispatchEvent(new Event("resize"));
    await wait(300);
    const wideWidth = passage.clientWidth;
    const anchorAfterRow = [...passage.querySelectorAll(".verse-row")].find(row => row.dataset.reference === anchorReference);
    const anchorTopAfter = anchorAfterRow?.getBoundingClientRect().top ?? null;
    const wideLines = anchorAfterRow?.querySelectorAll(".verse-line").length || 0;
    const responsiveReflow = wideWidth > narrowWidth + 200 && wideLines > 0 && wideLines !== narrowLines;
    const anchorPreserved = anchorAfterRow && Math.abs(anchorTopAfter - anchorTopBefore) <= 2;
    const screen = inspectPassage(passage);
    const screenLinePairsExact = screen.details.length === rows.length && screen.details.every(verse => verse.linePairsExact);
    const screenRowsExact = screen.details.length === rows.length && screen.details.every((verse, index) =>
      verse.reference === rows[index].reference && verse.allTracksPaired && verse.linePairsExact && verse.englishFits &&
      verse.hebrewText === normalized(rows[index].hebrew) &&
      verse.latinText === normalized(rows[index].transliteration) &&
      verse.englishText === normalized(rows[index].english));
    const englishCompressionApplied = screen.details.some(verse => verse.lineDetails.some(line =>
      line.englishScale !== null && line.englishScale < 0.999));

    const hebrewCompressionToggle = doc.getElementById("hebrewCompressionEnabled");
    const hebrewCompressionLimit = doc.getElementById("hebrewCompressionLimit");
    const hebrewCompressionLimitValue = doc.getElementById("hebrewCompressionLimitValue");
    const hebrewCompressionControlsPresent = hebrewCompressionToggle?.type === "checkbox" &&
      hebrewCompressionLimit?.type === "range" && hebrewCompressionLimit.min === "0" &&
      hebrewCompressionLimit.max === "65" && Boolean(hebrewCompressionLimitValue);
    const compressionProbeRow = {
      ...rows[0],
      reference: "Fixture Work 99:1",
      hebrew: "אבגדהוזחטיכלמנסעפצקרשת".repeat(24),
      transliteration: "longword",
      transliterationWords: ["longword"],
      english: "A long Hebrew word compression probe.",
      alignmentSource: "deterministic-compression-fixture"
    };
    const readSavedSettings = () => JSON.parse(win.localStorage.getItem("private-reader.display-settings.v1") || "{}");
    const renderedHebrewScale = () => Number(passage.querySelector(".hebrew-column .line-body")?.style.getPropertyValue("--line-scale-x"));
    reader.state.activeRows = [compressionProbeRow];
    hebrewCompressionToggle.checked = true;
    hebrewCompressionToggle.dispatchEvent(new Event("change", { bubbles: true }));
    hebrewCompressionLimit.value = "0";
    hebrewCompressionLimit.dispatchEvent(new Event("input", { bubbles: true }));
    const zeroLimitScale = renderedHebrewScale();
    const zeroLimitSaved = readSavedSettings();
    const hebrewCompressionZeroLimitNoSqueeze = Math.abs(zeroLimitScale - 1) < 0.001;
    const hebrewCompressionZeroLimitPersisted = zeroLimitSaved.hebrewCompressionEnabled === true &&
      zeroLimitSaved.hebrewCompressionLimit === 0;

    hebrewCompressionLimit.value = "65";
    hebrewCompressionLimit.dispatchEvent(new Event("input", { bubbles: true }));
    const maximumLimitScale = renderedHebrewScale();
    const maximumLimitSaved = readSavedSettings();
    const hebrewCompressionMaximum65Capped = Math.abs(maximumLimitScale - 0.35) < 0.005 &&
      hebrewCompressionLimitValue.value === "65%";
    const hebrewCompressionMaximum65Persisted = maximumLimitSaved.hebrewCompressionEnabled === true &&
      maximumLimitSaved.hebrewCompressionLimit === 65;

    hebrewCompressionToggle.checked = false;
    hebrewCompressionToggle.dispatchEvent(new Event("change", { bubbles: true }));
    const unlimitedScale = renderedHebrewScale();
    const unlimitedSaved = readSavedSettings();
    const hebrewCompressionUncheckedUnlimited = unlimitedScale > 0 && unlimitedScale < 0.35 &&
      hebrewCompressionLimit.disabled && hebrewCompressionLimitValue.value === "Unlimited";
    const hebrewCompressionUncheckedPersisted = unlimitedSaved.hebrewCompressionEnabled === false &&
      unlimitedSaved.hebrewCompressionLimit === 65;

    hebrewCompressionToggle.checked = true;
    hebrewCompressionToggle.dispatchEvent(new Event("change", { bubbles: true }));
    const enabledSaved = readSavedSettings();
    const hebrewCompressionEnabledPersisted = enabledSaved.hebrewCompressionEnabled === true &&
      enabledSaved.hebrewCompressionLimit === 65 && !hebrewCompressionLimit.disabled;
    const hebrewCompressionChangesPersist = hebrewCompressionZeroLimitPersisted &&
      hebrewCompressionMaximum65Persisted && hebrewCompressionUncheckedPersisted && hebrewCompressionEnabledPersisted;
    reader.state.activeRows = rows;
    reader.renderPassage();

    const notes = rows.map(row => ({
      anchorRef: row.reference, sourceTitle: "Synthetic Commentary", sourceRef: "Synthetic Commentary 1:1",
      rows: [{ hebrew: "הערת בדיקה", english: `Commentary footer for ${row.reference}.` }]
    }));
    reader.setPrintCommentaryLoader(async () => notes);
    reader.state.commentary.selected = new Set(["Synthetic Commentary"]);
    reader.state.printSettings = {
      scope: "section", paper: "custom", orientation: "portrait", customWidth: 200, customHeight: 150,
      margins: { top: 12, bottom: 12, inside: 10, outside: 10 }, binding: "left", gutterMm: 0,
      textSizePt: 14, trackSizesPt: [16, 12, 9], columnMask: 7, fontFamily: "serif",
      pageSizeOverrides: ""
    };
    const transliterationColumnControl = doc.getElementById("printTransliterationColumn");
    transliterationColumnControl.checked = false;
    transliterationColumnControl.dispatchEvent(new Event("change", { bubbles: true }));
    const printColumnMaskUpdates = reader.state.printSettings.columnMask === 5;
    transliterationColumnControl.checked = true;
    transliterationColumnControl.dispatchEvent(new Event("change", { bubbles: true }));
    const allPrintColumnsCanBeRestored = reader.state.printSettings.columnMask === 7;
    let printCalls = 0;
    let printPages = [];
    let fontReadyAtPrint = false;
    let beforePrintRebuilt = false;
    win.print = () => {
      printCalls += 1;
      const root = doc.getElementById("printDocument");
      const preparedFirstPage = root.firstElementChild;
      win.dispatchEvent(new Event("beforeprint"));
      beforePrintRebuilt = root.firstElementChild !== preparedFirstPage;
      fontReadyAtPrint = fontGateResolved;
      root.style.display = "block";
      root.style.position = "static";
      root.style.left = "auto";
      root.style.visibility = "visible";
      printPages = [...root.querySelectorAll(".print-commentary-page")].map(page => {
        const footer = page.querySelector(".print-commentary-footer");
        const pageBounds = page.getBoundingClientRect();
        const footerBounds = footer?.getBoundingClientRect();
        const printed = inspectPassage(page.querySelector(".print-page-body"));
        const printedTracks = ["hebrew", "transliteration", "english"].map(track => {
          const text = page.querySelector(`.${track}-column .verse-text`);
          return text ? {
            fontSizePt: Number.parseFloat(frame.contentWindow.getComputedStyle(text).fontSize) * 72 / 96,
            fontFamily: frame.contentWindow.getComputedStyle(text).fontFamily
          } : null;
        });
        const printedRowsExact = printed.details.every(verse => {
          const expected = rows.find(row => row.reference === verse.reference);
          return expected && verse.hebrewText === normalized(expected.hebrew) &&
            verse.latinText === normalized(expected.transliteration) &&
            verse.englishText === normalized(expected.english);
        });
        return {
          rowCount: printed.count,
          rowReferences: printed.details.map(verse => verse.reference),
          printedTracks,
          linePairsExact: printed.details.length > 0 && printed.details.every(verse => verse.linePairsExact),
          rowsPairedAndFitted: printed.details.every(verse => verse.allTracksPaired && verse.linePairsExact && verse.englishFits),
          printedRowsExact,
          footerVisible: Boolean(footer && !footer.hidden && footer.textContent.includes("Synthetic Commentary")),
          footerAtBottom: Boolean(footerBounds && Math.abs(pageBounds.bottom - footerBounds.bottom) <= 2),
          footerOverflow: Boolean(footer && footer.scrollHeight > footer.clientHeight + 2),
          footerMatchesPageRows: Boolean(footer && printed.details.every(verse => footer.textContent.includes(verse.reference))),
          footerText: footer?.textContent || "",
          footerEnglish: normalized([...page.querySelectorAll(".print-commentary-english")].map(node => node.textContent).join(" "))
        };
      });
      win.dispatchEvent(new Event("afterprint"));
    };
    let releaseFontGate;
    let fontGateResolved = false;
    let fontReadyRequested = false;
    const delayedFontReady = new Promise(resolve => {
      releaseFontGate = () => {
        fontGateResolved = true;
        resolve({});
      };
    });
    Object.defineProperty(doc, "fonts", {
      configurable: true,
      value: { get ready() { fontReadyRequested = true; return delayedFontReady; } }
    });
    const pendingPrint = reader.printPassage();
    await wait(50);
    const printWaitedForFonts = fontReadyRequested && printCalls === 0;
    releaseFontGate();
    await pendingPrint;
    const cssHidesControls = printControlsHiddenByCss(doc);
    const successfulPrintCalls = printCalls;
    const printGood = successfulPrintCalls === 1 && printPages.length >= 2 &&
      printPages.every(page => page.rowCount > 0 && page.linePairsExact && page.rowsPairedAndFitted && page.printedRowsExact &&
        page.footerVisible && page.footerAtBottom && page.footerMatchesPageRows);
    const printTrackSettingsApplied = printPages.every(page =>
      page.printedTracks.length === 3 &&
      [16, 12, 9].every((size, index) => page.printedTracks[index] &&
        Math.abs(page.printedTracks[index].fontSizePt - size) < 0.15) &&
      page.printedTracks.every(track => track.fontFamily.includes("Serif")));
    const afterPrintClean = doc.getElementById("printDocument").hidden &&
      doc.getElementById("printDocument").children.length === 0 && !doc.getElementById("printPageRule") &&
      !doc.getElementById("readerView").hasAttribute("data-print-pages");

    const printCallsBeforeSparse = printCalls;
    const sparseRow = {
      ...rows[0], reference: "Sparse Fixture 1:1", english: "",
      hebrew: "Disabled Hebrew content", transliteration: "Disabled transliteration",
      transliterationWords: ["Disabled", "transliteration"]
    };
    reader.state.activeRows = [sparseRow];
    reader.state.commentary.selected = new Set();
    reader.renderPassage();
    const hebrewPrintColumn = doc.getElementById("printHebrewColumn");
    const transliterationPrintColumn = doc.getElementById("printTransliterationColumn");
    hebrewPrintColumn.checked = false;
    hebrewPrintColumn.dispatchEvent(new Event("change", { bubbles: true }));
    transliterationPrintColumn.checked = false;
    transliterationPrintColumn.dispatchEvent(new Event("change", { bubbles: true }));
    await reader.printPassage();
    const sparseSelectionDoesNotPrintDisabledText = printCalls === printCallsBeforeSparse &&
      doc.getElementById("printDocument").hidden && doc.getElementById("printDocument").textContent.trim() === "" &&
      doc.getElementById("toast").textContent.includes("selected print columns contain no text");
    hebrewPrintColumn.checked = true;
    hebrewPrintColumn.dispatchEvent(new Event("change", { bubbles: true }));
    transliterationPrintColumn.checked = true;
    transliterationPrintColumn.dispatchEvent(new Event("change", { bubbles: true }));
    reader.state.activeRows = rows;
    reader.state.commentary.selected = new Set(["Synthetic Commentary"]);
    reader.renderPassage();

    reader.state.printSettings.customHeight = 120;
    reader.state.printSettings.margins = { top: 20, bottom: 20, inside: 10, outside: 10 };
    const oversizedCommentary = "A deliberately oversized commentary footer. ".repeat(120).trim();
    reader.setPrintCommentaryLoader(async entries => [{
      anchorRef: entries[0].row.reference, sourceTitle: "Synthetic Commentary", sourceRef: "Synthetic Commentary 1:1",
      rows: [{ hebrew: "הערת בדיקה", english: oversizedCommentary }]
    }]);
    await reader.printPassage();
    const oversizedPrintCalls = printCalls;
    const oversizedPages = printPages;
    const oversizedContinuationPages = oversizedPages.filter(page => page.rowCount === 0 && page.footerVisible);
    const oversizedFooterText = normalized(oversizedPages.map(page => page.footerEnglish).filter(Boolean).join(" "));
    const oversizedPageSummary = oversizedPages.map(page => ({
      rowCount: page.rowCount,
      rowReferences: page.rowReferences,
      footerVisible: page.footerVisible,
      footerAtBottom: page.footerAtBottom,
      footerOverflow: page.footerOverflow,
      footerEnglishLength: page.footerEnglish.length
    }));
    const oversizedCommentaryContinued = oversizedPrintCalls === successfulPrintCalls + 1 &&
      oversizedPages.length > 1 && oversizedContinuationPages.length > 0 &&
      oversizedPages.some(page => page.rowCount > 0) &&
      oversizedContinuationPages.every(page => page.footerVisible && page.footerAtBottom && !page.footerOverflow) &&
      oversizedPages.every(page => !page.footerVisible || (page.footerAtBottom && !page.footerOverflow)) &&
      oversizedFooterText === normalized(oversizedCommentary);
    const sourceRowsRestored = [...passage.querySelectorAll(".verse-row")].length === rows.length &&
      doc.getElementById("printDocument").hidden && doc.getElementById("printDocument").children.length === 0 &&
      !doc.getElementById("printPageRule") && !doc.getElementById("readerView").hasAttribute("data-print-pages");

    const unpairedRow = { ...rows[0], transliteration: "av", transliterationWords: ["av"] };
    reader.state.activeRows = [unpairedRow];
    reader.renderPassage();
    const screenAlignmentRejected = passage.querySelectorAll(".verse-row").length === 0 &&
      !doc.getElementById("readerNotice").hidden &&
      doc.getElementById("readerNotice").textContent.includes("One-to-one Hebrew/transliteration alignment");
    await reader.printPassage();
    const printAlignmentRejected = printCalls === oversizedPrintCalls &&
      doc.getElementById("printAlignmentWarning")?.textContent.includes("complete one-to-one Hebrew and transliteration word map");
    reader.state.activeRows = rows;
    reader.renderPassage();

    const result = {
      ok: responsiveReflow && anchorPreserved && screenRowsExact && englishCompressionApplied && printGood &&
        screenLinePairsExact &&
        lineSpacingRangeMatchesAndroid && lineSpacingHundredthPersists &&
        printPaperOptionsMatchAndroid && printPaperDimensionsMatchAndroid && printPaperSelectionPersists &&
        printBoundsMatchAndroid && margin254Persists && marginAbove254Rejected && gutter254Persists &&
        gutterAbove254Rejected && printSettingsClampAt254 && printGeometryStillFailsClosed &&
        hebrewCompressionControlsPresent && hebrewCompressionZeroLimitNoSqueeze &&
        hebrewCompressionMaximum65Capped && hebrewCompressionUncheckedUnlimited && hebrewCompressionChangesPersist &&
        printTrackSettingsApplied && printColumnMaskUpdates && allPrintColumnsCanBeRestored &&
        sparseSelectionDoesNotPrintDisabledText &&
        printWaitedForFonts && fontReadyAtPrint && !beforePrintRebuilt && cssHidesControls &&
        serviceWorkerCacheRevised && afterPrintClean && oversizedCommentaryContinued && sourceRowsRestored &&
        screenAlignmentRejected && printAlignmentRejected,
      reflow: { narrowWidth, wideWidth, narrowLines, wideLines, anchorReference, anchorTopBefore, anchorTopAfter, storedAnchorBeforeResize, scrollBeforeResize, scrollAfterResize: win.scrollY, currentAnchor: reader.getReflowAnchor(), responsiveReflow, anchorPreserved },
      screenRowsExact,
      screenLinePairsExact,
      englishCompressionApplied,
      controlParity: {
        lineSpacingRangeMatchesAndroid,
        lineSpacingHundredthPersists,
        printPaperOptionsMatchAndroid,
        printPaperDimensionsMatchAndroid,
        printPaperSelectionPersists,
        printBoundsMatchAndroid,
        margin254Persists,
        marginAbove254Rejected,
        gutter254Persists,
        gutterAbove254Rejected,
        printSettingsClampAt254,
        printGeometryStillFailsClosed
      },
      hebrewCompression: {
        controlsPresent: hebrewCompressionControlsPresent,
        zeroLimitScale: zeroLimitScale,
        zeroLimitNoSqueeze: hebrewCompressionZeroLimitNoSqueeze,
        zeroLimitPersisted: hebrewCompressionZeroLimitPersisted,
        maximum65Scale: maximumLimitScale,
        maximum65Capped: hebrewCompressionMaximum65Capped,
        maximum65Persisted: hebrewCompressionMaximum65Persisted,
        uncheckedUnlimitedScale: unlimitedScale,
        uncheckedUnlimited: hebrewCompressionUncheckedUnlimited,
        uncheckedPersisted: hebrewCompressionUncheckedPersisted,
        enabledPersisted: hebrewCompressionEnabledPersisted,
        changesPersist: hebrewCompressionChangesPersist
      },
      printTrackSettingsApplied,
      printColumnMaskUpdates,
      allPrintColumnsCanBeRestored,
      sparseSelectionDoesNotPrintDisabledText,
      serviceWorkerCacheRevised,
      print: { successfulPrintCalls, oversizedPrintCalls, oversizedPageCount: oversizedPages.length, pages: oversizedPageSummary, oversizedCommentaryContinued, oversizedContinuationPages: oversizedContinuationPages.length, oversizedFooterComplete: oversizedFooterText === normalized(oversizedCommentary), oversizedFooterTextLength: oversizedFooterText.length, oversizedCommentaryLength: oversizedCommentary.length, printWaitedForFonts, fontReadyAtPrint, beforePrintRebuilt, cssHidesControls, afterPrintClean, sourceRowsRestored, screenAlignmentRejected, printAlignmentRejected },
      pdfCreated: false
    };
    output.textContent = JSON.stringify(result, null, 2);
    document.body.dataset.result = result.ok ? "pass" : "fail";
  } catch (error) {
    output.textContent = JSON.stringify({ ok: false, error: String(error), stack: error.stack }, null, 2);
    document.body.dataset.result = "fail";
  }
}

frame.addEventListener("load", () => setTimeout(run, 100));
</script></body></html>'''


def find_chrome(explicit: str | None) -> str:
    candidates = [explicit, os.environ.get("CHROME_BIN")]
    candidates.extend(shutil.which(name) for name in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser"))
    for candidate in candidates:
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise SystemExit("Chrome not found; pass --chrome or set CHROME_BIN.")


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, _format: str, *_args: object) -> None:
        pass


class ReusableServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chrome", help="Chrome/Chromium executable")
    args = parser.parse_args()
    chrome = find_chrome(args.chrome)
    with tempfile.TemporaryDirectory(prefix="reader-pwa-reflow-print-") as temporary:
        temp = Path(temporary)
        reader_copy = temp / "reader"
        shutil.copytree(PWA, reader_copy)
        app_path = reader_copy / "app.js"
        app_path.write_text(app_path.read_text(encoding="utf-8") + "\nwindow.__fixtureApi = { state, renderPassage, printPassage, reflowPassageForViewport, getReflowAnchor: () => readerReflowAnchor, setPrintCommentaryLoader: loader => { loadPrintCommentary = loader; }, normalizePrintSettings, printDimensions, validatePrintLayout, syncPrintControls };\n", encoding="utf-8")
        (temp / "fixture.html").write_text(FIXTURE, encoding="utf-8")
        handler = lambda *args, **kwargs: QuietHandler(*args, directory=str(temp), **kwargs)
        with ReusableServer(("127.0.0.1", 0), handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            url = f"http://127.0.0.1:{server.server_address[1]}/fixture.html"
            command = [
                chrome, "--headless=new", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
                "--disable-background-networking", "--disable-default-apps", "--no-first-run", "--no-default-browser-check",
                f"--user-data-dir={temp / 'chrome-profile'}", "--virtual-time-budget=15000", "--dump-dom", url
            ]
            try:
                completed = subprocess.run(command, capture_output=True, text=True, timeout=45, check=False)
            finally:
                server.shutdown()
                thread.join(timeout=2)
        if completed.returncode != 0:
            print(completed.stderr[-4000:])
            return completed.returncode or 1
        marker = '<body data-result="pass">'
        if marker not in completed.stdout:
            print("Browser fixture failed or timed out:")
            start = completed.stdout.find('<pre id="result">')
            end = completed.stdout.find("</pre>", start)
            if start >= 0 and end >= 0:
                print(completed.stdout[start:end + 6])
            else:
                print(completed.stdout[-2500:])
            return 1
        start = completed.stdout.find('<pre id="result">')
        end = completed.stdout.find("</pre>", start)
        report = completed.stdout[start + len('<pre id="result">'):end]
        print(report)
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
