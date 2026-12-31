#!/usr/bin/env python3
"""Run focused Private Reader PWA installability, reflow, and print checks.

Usage: python3 tests/pwa_reader_print_reflow.py [--chrome /path/to/chrome]
The harness copies the PWA into a temporary directory and never writes a PDF.
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import socketserver
import struct
import subprocess
import tempfile
import threading


ROOT = Path(__file__).resolve().parents[1]
PWA = ROOT / "web" / "private-reader"


FIXTURE = r'''<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Private Reader reflow and print regression</title>
<style>html,body{margin:0;font:14px sans-serif}iframe{display:block;width:480px;height:900px;border:0}pre{white-space:pre-wrap}</style></head>
<body><iframe id="reader" src="./reader/index.html" title="Synthetic Private Reader"></iframe><pre id="result">RUNNING</pre>
<script>
const frame = document.getElementById("reader");
const output = document.getElementById("result");
const app = () => frame.contentWindow.__fixtureApi;
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const normalized = value => String(value || "").replace(/\s+/g, " ").trim().normalize("NFC");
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
  const printBody = root.matches?.(".print-page-body") ? root.getBoundingClientRect() : null;
  const printSafeRight = printBody ? printBody.right - 14 * 96 / 72 : Number.POSITIVE_INFINITY;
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
        englishRight: bounds?.right || 0, columnRight: columnBounds?.right || 0,
        printSafeRight
      };
    });
    const trackText = selector => normalized([...verse.querySelectorAll(selector)].map(node => node.textContent).join(" "));
    return {
      reference: verse.dataset.reference,
      lines: lines.length,
      allTracksPaired: lineDetails.length > 0 && lineDetails.every(line => line.hebrew && line.latin && line.english),
      pairedWordCount: pairedWordCursor,
      linePairsExact: lineDetails.length > 0 && lineDetails.every(line => line.pairedWordsExact) && pairedWordCursor === heWords.length,
      englishFits: lineDetails.every(line => line.englishHeight <= line.lineHeight + 2 &&
        line.englishRight <= line.columnRight + 2 && line.englishRight <= line.printSafeRight + 2),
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

function exactPlanToDom(reader, content) {
  window.__planDomFailureReason = "";
  const fail = reason => { window.__planDomFailureReason = reason; return false; };
  const plan = reader.getLastLayoutPlan();
  const request = reader.getLastLayoutRequest();
  if (!plan || !request || !plan.rows.length) return fail("missing plan or rows");
  const unitsPerCssPixel = request.layout.density;
  for (const placement of plan.rows) {
    const verse = [...content.querySelectorAll(".verse-row")]
      .find(node => node.dataset.reference === placement.reference);
    const text = verse?.querySelector('.verse-line[data-plan-row="' + placement.row + '"] .verse-column[data-track="' + placement.track + '"] .verse-text');
    const wrapper = text?.parentElement;
    const line = wrapper?.parentElement;
    const verseScale = Number.parseFloat(text?.style.fontSize || "0");
    const lineTop = Number.parseFloat(line?.style.top || "NaN");
    const wrapperTop = Number.parseFloat(wrapper?.style.top || "NaN");
    const trackScale = request.options.track_scales[placement.track];
    const maxBaselineOffset = Math.max(...request.layout.columns.map((enabled, track) => enabled
      ? request.layout.size * request.options.track_scales[track] / unitsPerCssPixel * 0.79 : 0));
    const expectedWrapperTop = ((placement.baseline - Number(line?.dataset.nativeBaseline)) / unitsPerCssPixel) +
      maxBaselineOffset - (request.layout.size * trackScale / unitsPerCssPixel * 0.79);
    if (!text || !wrapper || text.dataset.planReference !== placement.reference ||
        text.dataset.planTrack !== String(placement.track) || text.dataset.planText !== placement.text ||
        Number(text.dataset.layoutX) !== placement.x || Number(text.dataset.layoutBaseline) !== placement.baseline ||
        Math.abs(Number.parseFloat(wrapper.style.left) - placement.x / unitsPerCssPixel) > 0.001 ||
        !Number.isFinite(verseScale) || Math.abs(verseScale - request.layout.size * trackScale / unitsPerCssPixel) > 0.000001 ||
        Math.abs(lineTop -
          (Number(line?.dataset.nativeBaseline) - Number(verse?.dataset.nativeFirstBaseline)) / unitsPerCssPixel) > 0.001 ||
        Math.abs(wrapperTop - expectedWrapperTop) > 0.001) return fail(JSON.stringify({
          reference: placement.reference, track: placement.track, row: placement.row,
          planX: placement.x, domLeft: wrapper?.style.left, lineTop, wrapperTop, expectedWrapperTop,
          baselineData: text?.dataset.layoutBaseline, planBaseline: placement.baseline
        }));
    const expectedScale = placement.scale * (placement.track === 0 ? Number(text.dataset.pwaHebrewScale || 1) : 1);
    if (Math.abs(Number(text.dataset.layoutScale) - expectedScale) > 0.000001) return fail("scale dataset mismatch");
    const body = text.querySelector(".line-body");
    if (body && Math.abs(Number(body.style.getPropertyValue("--line-scale-x")) - expectedScale) > 0.000001) return fail("body scale mismatch");
    if (normalized(text.textContent) !== normalized(placement.text)) return fail("mapped text mismatch");
  }
  return true;
}

async function run() {
  try {
    const started = Date.now();
    while (!app() && Date.now() - started < 8000) await wait(25);
    if (!app()) throw new Error("fixture API did not initialize");
    const reader = app();
    const win = frame.contentWindow;
    const doc = frame.contentDocument;
    const savedCatalogState = {
      byTitle: reader.state.byTitle,
      catalogToc: reader.state.catalogToc,
      catalogPinnedPresence: reader.state.catalogPinnedPresence
    };
    const catalogPinnedWork = { title: "Pinned catalog fixture" };
    const catalogTitleMap = new Map([[catalogPinnedWork.title, catalogPinnedWork]]);
    const originalCatalogHas = catalogTitleMap.has.bind(catalogTitleMap);
    let catalogPinLookups = 0;
    catalogTitleMap.has = title => { catalogPinLookups += 1; return originalCatalogHas(title); };
    const emptyCatalogLeaves = Array.from({ length: 6000 }, (_, index) => ({ title: `Unpinned fixture ${index}` }));
    const catalogFixture = [{
      category: "Talmud",
      contents: [{ category: "Deep fixture branch", contents: [...emptyCatalogLeaves, { title: catalogPinnedWork.title }] }]
    }, { category: "Empty fixture branch", contents: [] }];
    reader.state.byTitle = catalogTitleMap;
    reader.state.catalogToc = catalogFixture;
    reader.state.catalogPinnedPresence = null;
    const catalogPresenceBefore = reader.catalogPinnedPresenceMap();
    const catalogRootNodes = reader.pinnedCatalogNodes(catalogFixture);
    const catalogNestedNodes = reader.pinnedCatalogNodes(catalogFixture[0].contents);
    const catalogPinnedLeaves = reader.pinnedCatalogNodes(catalogFixture[0].contents[0].contents);
    const catalogPinLookupCountAfterFirstTraversal = catalogPinLookups;
    const catalogPresenceAfter = reader.catalogPinnedPresenceMap();
    const catalogCacheVerified = catalogPresenceBefore === catalogPresenceAfter &&
      catalogPinLookupCountAfterFirstTraversal === emptyCatalogLeaves.length + 1 &&
      catalogPinLookups === catalogPinLookupCountAfterFirstTraversal &&
      catalogRootNodes.length === 1 && catalogRootNodes[0].category === "Talmud" &&
      catalogNestedNodes.length === 1 && catalogNestedNodes[0].category === "Deep fixture branch" &&
      catalogPinnedLeaves.length === 1 && catalogPinnedLeaves[0].work === catalogPinnedWork &&
      !reader.catalogHasPinnedWork(catalogFixture[1].contents);
    reader.state.byTitle = savedCatalogState.byTitle;
    reader.state.catalogToc = savedCatalogState.catalogToc;
    reader.state.catalogPinnedPresence = savedCatalogState.catalogPinnedPresence;
    const tailnetHttpOrigin = reader.validateOrigin("http://100.64.1.2");
    const tailnetHttpPortOrigin = reader.validateOrigin("http://100.64.0.10:8080");
    const tailnetDnsHttpOrigin = reader.validateOrigin("http://reader.tailc4051b.ts.net");
    const tailnetDnsHttpPortOrigin = reader.validateOrigin("http://reader.tailc4051b.ts.net:8080");
    const loopbackHttpOrigin = reader.validateOrigin("http://127.0.0.1:8080");
    const httpsOrigin = reader.validateOrigin("https://reader.example.test");
    let publicLanHttpRejected = false;
    let publicDnsHttpRejected = false;
    let malformedTailnetDnsHttpRejected = false;
    try { reader.validateOrigin("http://192.168.4.10"); } catch { publicLanHttpRejected = true; }
    try { reader.validateOrigin("http://reader.example.test"); } catch { publicDnsHttpRejected = true; }
    try { reader.validateOrigin("http://reader.ts.net"); } catch { malformedTailnetDnsHttpRejected = true; }
    const readerOriginPolicy = tailnetHttpOrigin === "http://100.64.1.2" &&
      tailnetHttpPortOrigin === "http://100.64.0.10:8080" &&
      tailnetDnsHttpOrigin === "http://reader.tailc4051b.ts.net" &&
      tailnetDnsHttpPortOrigin === "http://reader.tailc4051b.ts.net:8080" &&
      loopbackHttpOrigin === "http://127.0.0.1:8080" &&
      httpsOrigin === "https://reader.example.test" &&
      publicLanHttpRejected && publicDnsHttpRejected && malformedTailnetDnsHttpRejected;
    const sha256Empty = await reader.sha256(new win.TextEncoder().encode(""), null);
    const sha256Abc = await reader.sha256(new win.TextEncoder().encode("abc"), null);
    const httpSha256FallbackWorks = sha256Empty === "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" &&
      sha256Abc === "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    await wait(150);
    const rangeAnchorReferences = reader.matchCommentaryAnchorReferences(
      "Fixture Work 1:2-3", new Set([rows[1].reference, rows[2].reference]));
    const rangeAnchorMapping = JSON.stringify(rangeAnchorReferences) ===
      JSON.stringify([rows[1].reference, rows[2].reference]);
    const reversedRangeRejected = reader.matchCommentaryAnchorReferences(
      "Fixture Work 1:3-2", new Set([rows[1].reference, rows[2].reference])).length === 0;
    const oversizedRangeRejected = reader.matchCommentaryAnchorReferences(
      "Fixture Work 1:1-9999", new Set(rows.map(row => row.reference))).length === 0;
    const sourceRangeRows = [
      { reference: "Fixture Commentary 1:11", english: "first" },
      { reference: "Fixture Commentary 1:12:1", english: "nested second" },
      { reference: "Fixture Commentary 1:13", english: "outside" }
    ];
    const sourceRangeMatches = reader.matchCommentarySourceRows("Fixture Commentary 1:11-12", sourceRangeRows);
    const sourceRangeExpansion = JSON.stringify(sourceRangeMatches.map(row => row.reference)) === JSON.stringify([
      "Fixture Commentary 1:11", "Fixture Commentary 1:12:1"
    ]);
    const rangeFooter = doc.createElement("footer");
    const rangeNote = {
      anchorRef: "Fixture Work 1:2-3", sourceTitle: "Synthetic Commentary", sourceRef: "Synthetic Commentary 1:2",
      rows: [{ english: "Range-anchored footer note." }]
    };
    reader.renderPrintCommentaryFooter(rangeFooter, [rows[2].reference], [rangeNote]);
    const rangeFooterMatchesCoveredRow = !rangeFooter.hidden &&
      rangeFooter.textContent.includes("Range-anchored footer note.");
    reader.renderPrintCommentaryFooter(rangeFooter, [rows[4].reference], [rangeNote]);
    const rangeFooterSkipsUncoveredRow = rangeFooter.hidden;
    const originalFetch = win.fetch;
    const invitationCode = doc.getElementById("invitationCode");
    invitationCode.value = "fixture-invitation";
    win.fetch = async () => new win.Response(null, { status: 403 });
    await reader.redeemInvitation(invitationCode.value);
    const invite403RemainsRetryable = reader.state.pendingBrowserExchange?.invitation === "fixture-invitation" &&
      invitationCode.value === "fixture-invitation" &&
      doc.getElementById("inviteStatus").textContent.includes("Reader HTTPS address");

    reader.state.browserSessionActive = true;
    doc.body.dataset.auth = "connected";
    const csrfSettingsDialog = doc.getElementById("settingsDialog");
    csrfSettingsDialog.showModal();
    await reader.signOutBrowser();
    const logout403DoesNotSignOutLocally = reader.state.browserSessionActive &&
      doc.body.dataset.auth === "connected" && csrfSettingsDialog.open &&
      doc.getElementById("settingsResult").textContent.includes("Reader HTTPS address");
    csrfSettingsDialog.close();
    reader.state.browserSessionActive = false;
    reader.state.pendingBrowserExchange = null;
    invitationCode.value = "";
    win.fetch = async () => new win.Response(null, {
      status: 204,
      headers: { "X-Private-Reader-Access-Mode": "public" }
    });
    const publicSessionActive = await reader.browserSessionIsActive();
    reader.state.browserSessionActive = publicSessionActive;
    reader.syncSessionControls();
    const publicReadOnlyHidesSignOut = publicSessionActive && reader.state.publicReader &&
      doc.getElementById("signOutButton").hidden;
    reader.openSettings();
    const publicSettingsHideSignOut = reader.state.publicReader &&
      doc.getElementById("settingsDialog").open && doc.getElementById("signOutButton").hidden;
    doc.getElementById("settingsDialog").close();
    win.fetch = async () => new win.Response(null, { status: 204 });
    const inviteSessionActive = await reader.browserSessionIsActive();
    reader.state.browserSessionActive = inviteSessionActive;
    reader.syncSessionControls();
    const inviteSessionKeepsSignOut = inviteSessionActive && !reader.state.publicReader &&
      !doc.getElementById("signOutButton").hidden;
    reader.openSettings();
    const inviteSettingsKeepSignOut = inviteSessionActive &&
      doc.getElementById("settingsDialog").open && !doc.getElementById("signOutButton").hidden;
    doc.getElementById("settingsDialog").close();
    reader.state.browserSessionActive = false;
    reader.syncSessionControls();
    win.fetch = originalFetch;
    const sessionCsrfUiErrorsPreserveState = invite403RemainsRetryable && logout403DoesNotSignOutLocally;
    const publicSessionControlsCorrect = publicReadOnlyHidesSignOut && publicSettingsHideSignOut &&
      inviteSessionKeepsSignOut && inviteSettingsKeepSignOut;

    const serviceWorkerSource = await fetch("./reader/sw.js").then(response => response.text());
    const serviceWorkerCacheRevised = /const CACHE = "private-reader-shell-v26-touchable-controls";/u.test(serviceWorkerSource) &&
      /\.\/layout-wasm\/reader_layout_wasm\.wasm/u.test(serviceWorkerSource) &&
      /\.\/icons\/reader-native-512\.png/u.test(serviceWorkerSource) &&
      /key\.startsWith\("private-reader-shell-"\)/u.test(serviceWorkerSource);
    let serviceWorkerActivate;
    const deletedWorkerCaches = [];
    const testWorkerSelf = {
      addEventListener(type, listener) {
        if (type === "activate") serviceWorkerActivate = listener;
      },
      clients: { claim: () => Promise.resolve() }
    };
    const testWorkerCaches = {
      keys: () => Promise.resolve([
        "private-reader-shell-v18-menu-size",
        "private-reader-shell-v19-immersive-reading",
        "private-reader-shell-v20-session-csrf",
        "private-reader-shell-v20-layout-995c62fb",
        "private-reader-shell-v21-installable-512-icon",
        "private-reader-shell-v22-public-read",
        "private-reader-shell-v23-shabbat-companion",
        "private-reader-shell-v24-maqaf-compound-pairing",
        "private-reader-shell-v25-library-search-startup",
        "other-app-shell-cache"
      ]),
      delete: name => {
        deletedWorkerCaches.push(name);
        return Promise.resolve(true);
      }
    };
    new win.Function("self", "caches", serviceWorkerSource)(testWorkerSelf, testWorkerCaches);
    let serviceWorkerActivation;
    serviceWorkerActivate({ waitUntil(promise) { serviceWorkerActivation = promise; } });
    await serviceWorkerActivation;
    const foreignSameOriginCachePreserved = deletedWorkerCaches.length === 9 &&
      deletedWorkerCaches.includes("private-reader-shell-v18-menu-size") &&
      deletedWorkerCaches.includes("private-reader-shell-v19-immersive-reading") &&
      deletedWorkerCaches.includes("private-reader-shell-v20-session-csrf") &&
      deletedWorkerCaches.includes("private-reader-shell-v20-layout-995c62fb") &&
      deletedWorkerCaches.includes("private-reader-shell-v21-installable-512-icon") &&
      deletedWorkerCaches.includes("private-reader-shell-v22-public-read") &&
      deletedWorkerCaches.includes("private-reader-shell-v23-shabbat-companion") &&
      deletedWorkerCaches.includes("private-reader-shell-v24-maqaf-compound-pairing") &&
      deletedWorkerCaches.includes("private-reader-shell-v25-library-search-startup") &&
      !deletedWorkerCaches.includes("private-reader-shell-v26-touchable-controls") &&
      !deletedWorkerCaches.includes("other-app-shell-cache");
    await doc.fonts.ready;
    doc.body.dataset.readerView = "reader";
    doc.body.dataset.readingLayout = "continuous";
    doc.body.dataset.auth = "connected";
    doc.getElementById("readerView").hidden = false;
    doc.getElementById("welcomeView").hidden = true;
    const controlsLauncher = doc.getElementById("readerControlsLauncher");
    const readerToolbar = doc.getElementById("readerToolbar");
    const passageContent = doc.getElementById("passageContent");
    const passageHeading = doc.querySelector(".passage-heading");
    const topbar = doc.querySelector(".topbar");
    const launcherDefaultStyle = win.getComputedStyle(controlsLauncher);
    const toolbarDefaultStyle = win.getComputedStyle(readerToolbar);
    const passageDefaultStyle = win.getComputedStyle(passageContent);
    const launcherInitiallyTouchAccessible = Number.parseFloat(launcherDefaultStyle.opacity) > 0 &&
      launcherDefaultStyle.pointerEvents === "auto";
    const readingChromeInitiallyHidden =
      toolbarDefaultStyle.position === "fixed" && toolbarDefaultStyle.opacity === "0" &&
      toolbarDefaultStyle.visibility === "hidden" &&
      win.getComputedStyle(topbar).display === "none" &&
      win.getComputedStyle(passageHeading).display === "none" &&
      Number.parseFloat(passageDefaultStyle.paddingLeft) <= 13 &&
      Number.parseFloat(passageDefaultStyle.paddingRight) <= 13;
    controlsLauncher.style.transition = "none";
    controlsLauncher.focus();
    const launcherHadFocus = doc.activeElement === controlsLauncher;
    const launcherFocusOpacity = win.getComputedStyle(controlsLauncher).opacity;
    const launcherFocusPointerEvents = win.getComputedStyle(controlsLauncher).pointerEvents;
    const launcherFocusReveals = launcherFocusOpacity === "1" && launcherFocusPointerEvents === "auto";
    controlsLauncher.blur();
    doc.getElementById("passageWork").textContent = "Fixture Work";
    doc.getElementById("passageReference").textContent = "Fixture Work 1";
    reader.state.activeRows = rows;
    reader.state.activeSectionIndex = 0;
    reader.state.activeWork = { pin: { title: "Fixture Work" }, metadata: { title: "Fixture Work", sections: [{ ref: "Fixture Work 1" }] } };
    const readerSettingsDialog = doc.getElementById("settingsDialog");
    for (let tap = 0; tap < 3; tap += 1) {
      const pointer = { bubbles: true, pointerId: 1, pointerType: "touch", isPrimary: true, clientX: 220, clientY: 260 };
      passageContent.dispatchEvent(new win.PointerEvent("pointerdown", pointer));
      passageContent.dispatchEvent(new win.PointerEvent("pointerup", pointer));
    }
    const touchMenuOpens = readerSettingsDialog.open && controlsLauncher.getAttribute("aria-expanded") === "true";
    const launcherExpandedOpacity = win.getComputedStyle(controlsLauncher).opacity;
    const launcherExpandedPointerEvents = win.getComputedStyle(controlsLauncher).pointerEvents;
    const launcherExpandedReveals = launcherExpandedOpacity === "1" && launcherExpandedPointerEvents === "auto";
    readerSettingsDialog.close();
    await wait(0);
    const touchMenuCloses = !readerSettingsDialog.open && controlsLauncher.getAttribute("aria-expanded") === "false";
    const missingPlanFailsClosed = reader.renderPassage() === false &&
      doc.getElementById("passageContent").querySelectorAll(".verse-row").length === 0 &&
      doc.getElementById("readerStatus").textContent.includes("shared Reader layout engine");
    let malformedWasmFailsClosed = false;
    try {
      await reader.instantiateLayoutPlannerForFixture(new Uint8Array([0, 1, 2]));
    } catch (error) {
      malformedWasmFailsClosed = String(error).includes("shared Reader layout engine");
    }
    await reader.loadLayoutPlanner();
    Object.assign(reader.state.settings, {
      layout: "continuous", columnMask: 7, columnSpacing: 10,
      trackScales: [1, 1, 1], englishCompressionEnabled: true,
      englishCompressionLimit: 50, englishHyphenation: false,
      transliterationCompressionEnabled: true, transliterationCompressionLimit: 0,
      transliterationCantillation: false, hebrewFont: "ezra", englishFont: "sans", transliterationFont: "trope-sans"
    });
    reader.renderPassage();
    if (!doc.querySelector("#passageContent .verse-row")) {
      throw new Error("shared planner render did not produce rows: " + doc.getElementById("readerStatus").textContent +
        " notice=" + doc.getElementById("readerNotice").textContent + " counts=" +
        JSON.stringify([0, 1, 2].map(track => reader.getLastLayoutPlan()?.rows?.filter(row => row.track === track).length)) +
        " request=" + JSON.stringify(reader.getLastLayoutRequest()?.layout) +
        " hebrewSource=" + JSON.stringify(rows[0].hebrew) + " hebrewPlan=" + JSON.stringify(reader.getLastLayoutPlan()?.rows?.filter(row => row.verse === 0 && row.track === 0).slice(0, 4).map(row => row.text)));
    }
    const sharedPlanToDomExact = exactPlanToDom(reader, doc.getElementById("passageContent"));
    const sharedPlanToDomFailureReason = window.__planDomFailureReason;
    const sharedRequestMapping = reader.getLastLayoutRequest()?.layout?.hebrew_font === 6 &&
      reader.getLastLayoutRequest()?.layout?.english_font === 1 &&
      reader.getLastLayoutRequest()?.layout?.trope === false &&
      reader.getLastLayoutRequest()?.options?.compression_limit === 50 &&
      reader.getLastLayoutRequest()?.options?.transliteration_compression_limit === 0 &&
      reader.getLastLayoutRequest()?.options?.line_scale === reader.state.settings.lineSpacing &&
      reader.getLastLayoutRequest()?.options?.column_gap_dp === reader.state.settings.columnSpacing;
    const overflowEnglish = "One calculated long translation with naturally separated words. ".repeat(20).trim();
    const overflowRow = { ...rows[0], reference: "Fixture Work 99:99", english: overflowEnglish };
    reader.state.activeRows = [overflowRow];
    reader.renderPassage();
    const overflowPlan = reader.getLastLayoutPlan();
    const overflowTrackRows = [0, 1, 2].map(track =>
      overflowPlan?.rows.filter(placement => placement.verse === 0 && placement.track === track) || []);
    const pairedRowCount = Math.max(overflowTrackRows[0].length, overflowTrackRows[1].length);
    const englishContinuationRows = overflowTrackRows[2].filter(placement => placement.row >= pairedRowCount);
    const overflowVerse = [...doc.querySelectorAll(".verse-row")].find(node => node.dataset.reference === overflowRow.reference);
    const overflowLines = [...(overflowVerse?.querySelectorAll(".verse-line") || [])];
    const pairedTracksStillOneToOne = pairedRowCount > 0 && overflowTrackRows[0].length === overflowTrackRows[1].length &&
      overflowTrackRows[0].every((placement, index) => placement.row === overflowTrackRows[1][index]?.row &&
        Math.abs(placement.baseline - overflowTrackRows[1][index].baseline) <= 0.02) &&
      normalized(overflowLines.filter(line => Number(line.dataset.planRow) < pairedRowCount)
        .map(line => line.querySelector(".hebrew-column .line-body")?.textContent || "").join(" ")) === normalized(overflowRow.hebrew) &&
      normalized(overflowLines.filter(line => Number(line.dataset.planRow) < pairedRowCount)
        .map(line => line.querySelector(".transliteration-column .line-body")?.textContent || "").join(" ")) === normalized(overflowRow.transliteration) &&
      overflowLines.filter(line => Number(line.dataset.planRow) < pairedRowCount).every(line => {
        const hebrewLine = line.querySelector(".hebrew-column .line-body")?.textContent.trim().split(/\s+/u) || [];
        const latinLine = line.querySelector(".transliteration-column .line-body")?.textContent.trim().split(/\s+/u) || [];
        return hebrewLine.length > 0 && hebrewLine.length === latinLine.length;
      });
    const continuationIsEnglishOnly = englishContinuationRows.length > 0 &&
      overflowLines.filter(line => Number(line.dataset.planRow) >= pairedRowCount).length > 0 &&
      overflowLines.filter(line => Number(line.dataset.planRow) >= pairedRowCount).every(line =>
        !line.querySelector(".hebrew-column .line-body") && !line.querySelector(".transliteration-column .line-body") &&
        Boolean(line.querySelector(".english-column .line-body")));
    const englishOverflowContinuationRenders = pairedTracksStillOneToOne && continuationIsEnglishOnly &&
      exactPlanToDom(reader, doc.getElementById("passageContent")) &&
      normalized([...overflowVerse.querySelectorAll(".english-column .line-body")].map(node => node.textContent).join(" ")) === normalized(overflowEnglish) &&
      doc.getElementById("readerStatus").hidden;
    reader.state.activeRows = rows;
    reader.renderPassage();
    const hebrewFontControl = doc.getElementById("hebrewFont");
    const unsupportedHebrewChoicesDisabled = ["sans", "serif"].every(value => {
      const option = [...hebrewFontControl.options].find(item => item.value === value);
      return option?.disabled && option.hidden;
    });
    reader.state.settings.hebrewFont = "sans";
    reader.applyReaderSettings();
    const staleHebrewChoiceRemapped = reader.state.settings.hebrewFont === "ezra" && hebrewFontControl.value === "ezra";
    Object.assign(reader.state.settings, { hebrewFont: "ezra", columnMask: 4 });
    reader.state.activeRows = [{ reference: "Fallback Fixture 1:1", hebrew: "אָב בֵּן", transliteration: "av ben", transliterationWords: ["av", "ben"], english: "" }];
    reader.renderPassage();
    const selectedEmptyTrackFallsBackToAvailable =
      JSON.stringify(reader.getLastLayoutRequest()?.layout?.columns) === JSON.stringify([true, true, false]) &&
      doc.getElementById("passageContent").querySelectorAll(".verse-row").length === 1;
    reader.state.settings.columnMask = 2;
    reader.state.activeRows = [
      { reference: "Fallback Fixture 1:1", hebrew: "אָב בֵּן", transliteration: "av ben", transliterationWords: ["av", "ben"], english: "" },
      { reference: "Fallback Fixture 1:2", hebrew: "גַּם בֵּן", transliteration: "", transliterationWords: [], english: "" }
    ];
    reader.renderPassage();
    const unavailableLatinFallbackWithheld =
      ![...doc.getElementById("passageContent").querySelectorAll(".verse-row")].some(row => row.dataset.reference === "Fallback Fixture 1:2") &&
      doc.getElementById("readerNotice").textContent.includes("instead of substituting Hebrew into a different language column");
    reader.state.settings.columnMask = 7;
    reader.state.activeRows = rows;
    reader.renderPassage();
    const printSpec = reader.layoutRequestForFixture(rows, 500, 12, {
      columnMask: 7, fontFamily: "serif", trackSizesPt: [12, 10, 8], baseSizePt: 12, contentHeightPt: 700
    });
    const printSpecSans = reader.layoutRequestForFixture(rows, 500, 12, {
      columnMask: 7, fontFamily: "sans", trackSizesPt: [12, 10, 8], baseSizePt: 12, contentHeightPt: 700
    });
    const printLayoutReservesClipMargin = Math.abs(printSpec.request.layout.width - 361) < 0.000001 &&
      printSpec.request.layout.density === 1 &&
      Math.abs(printSpecSans.request.layout.width - 361) < 0.000001 &&
      printSpecSans.request.layout.density === 1;
    const printColumnGapUsesPoints = Math.abs(printSpec.request.options.column_gap_dp - reader.state.settings.columnSpacing * 0.75) < 0.000001 &&
      Math.abs(printSpecSans.request.options.column_gap_dp - reader.state.settings.columnSpacing * 0.75) < 0.000001;
    const printFontPlannerMapping = printSpec.request.layout.face === 1 && printSpec.request.layout.english_font === 5 &&
      printSpecSans.request.layout.face === 0 && printSpecSans.request.layout.english_font === 1;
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

    const columnSpacingControl = doc.getElementById("columnSpacing");
    const columnSpacingRangeMatchesAndroid = columnSpacingControl.min === "0" &&
      columnSpacingControl.max === "32" && columnSpacingControl.step === "1";
    const previousColumnSpacing = reader.state.settings.columnSpacing;
    columnSpacingControl.value = "23";
    columnSpacingControl.dispatchEvent(new Event("input", { bubbles: true }));
    const columnSpacingPersistence = reader.state.settings.columnSpacing === 23 &&
      savedDisplaySettings().columnSpacing === 23 &&
      win.getComputedStyle(doc.documentElement).getPropertyValue("--column-gap").trim() === "23px" &&
      reader.getLastLayoutRequest()?.options?.column_gap_dp === 23;
    columnSpacingControl.value = String(previousColumnSpacing);
    columnSpacingControl.dispatchEvent(new Event("input", { bubbles: true }));

    const originalAppearance = JSON.parse(JSON.stringify(reader.state.settings.appearance));
    const originalDisplaySettingsJson = win.localStorage.getItem("private-reader.display-settings.v1");
    const appearancePalette = () => ["--background", "--ink", "--accent", "--marker"]
      .map(property => win.getComputedStyle(doc.documentElement).getPropertyValue(property).trim()).join("|");
    const originalAppearancePalette = appearancePalette();
    doc.getElementById("appearanceEnabled").checked = false;
    doc.getElementById("appearanceEnabled").dispatchEvent(new Event("change", { bubbles: true }));
    const appearanceProfileControl = doc.getElementById("appearanceProfile");
    appearanceProfileControl.value = "1";
    appearanceProfileControl.dispatchEvent(new Event("change", { bubbles: true }));
    const appearanceTextControl = doc.getElementById("appearanceText");
    appearanceTextControl.checked = true;
    appearanceTextControl.dispatchEvent(new Event("change", { bubbles: true }));
    const appearanceHueControl = doc.getElementById("appearanceHue");
    appearanceHueControl.value = "210";
    appearanceHueControl.dispatchEvent(new Event("input", { bubbles: true }));
    const appearanceWhitenessControl = doc.getElementById("appearanceWhiteness");
    appearanceWhitenessControl.value = "58.5";
    appearanceWhitenessControl.dispatchEvent(new Event("input", { bubbles: true }));
    const appearanceTemperatureControl = doc.getElementById("appearanceTemperature");
    appearanceTemperatureControl.value = "5000";
    appearanceTemperatureControl.dispatchEvent(new Event("input", { bubbles: true }));
    const storedAppearance = savedDisplaySettings().appearance;
    const storedNightProfile = storedAppearance?.profiles?.[1];
    const appearanceProfilePersists = storedAppearance?.selected === 1 &&
      storedAppearance?.enabled === false && storedNightProfile?.background === false &&
      storedNightProfile?.hue === 210 && storedNightProfile?.whiteness === 0.585 &&
      storedNightProfile?.position === reader.state.settings.appearance.profiles[1].position;
    const appearanceTextTargetApplied = reader.state.settings.theme === "dark" &&
      win.getComputedStyle(doc.documentElement).colorScheme === "dark" &&
      appearancePalette() !== originalAppearancePalette;
    const appearanceBackgroundControl = doc.getElementById("appearanceBackground");
    appearanceBackgroundControl.checked = true;
    appearanceBackgroundControl.dispatchEvent(new Event("change", { bubbles: true }));
    const appearanceBackgroundTargetApplied = reader.state.settings.appearance.profiles[1].background === true &&
      reader.state.settings.theme === "light" &&
      win.getComputedStyle(doc.documentElement).colorScheme === "light";
    reader.state.settings.appearance = originalAppearance;
    if (originalDisplaySettingsJson === null) win.localStorage.removeItem("private-reader.display-settings.v1");
    else win.localStorage.setItem("private-reader.display-settings.v1", originalDisplaySettingsJson);
    reader.applyReaderSettings();

    const menuSizeControl = doc.getElementById("menuSize");
    const menuSizeRangeMatchesAndroid = menuSizeControl.min === "85" &&
      menuSizeControl.max === "125" && menuSizeControl.step === "5";
    const previousMenuSize = reader.state.settings.menuSize;
    const previousReaderSize = reader.state.readerSize;
    const previousTrackScales = [...reader.state.settings.trackScales];
    const settingsDialog = doc.getElementById("settingsDialog");
    const settingsForm = settingsDialog.querySelector(".settings-form");
    const dialogWasOpen = settingsDialog.open;
    if (!dialogWasOpen) settingsDialog.showModal();
    menuSizeControl.value = "125";
    menuSizeControl.dispatchEvent(new Event("input", { bubbles: true }));
    const menuSizeUpperBoundPersists = reader.state.settings.menuSize === 125 &&
      savedDisplaySettings().menuSize === 125 &&
      doc.getElementById("menuSizeValue").value === "125%" &&
      menuSizeControl.getAttribute("aria-valuetext") === "125%" &&
      Math.abs(Number(win.getComputedStyle(settingsForm).zoom) - 1.25) < 0.001;
    const settingsFormWidthAtMaximum = settingsForm.getBoundingClientRect().width;
    const settingsFormHeightAtMaximum = settingsForm.getBoundingClientRect().height;
    const settingsDialogWidth = settingsDialog.clientWidth;
    const settingsDialogHeight = settingsDialog.clientHeight;
    const settingsFormFitsAtMaximum = Math.abs(settingsFormWidthAtMaximum * 1.25 - settingsDialogWidth) <= 2;
    const settingsFormHeightFitsAtMaximum = Math.abs(settingsFormHeightAtMaximum * 1.25 - settingsDialogHeight) <= 2;
    menuSizeControl.value = "120";
    menuSizeControl.dispatchEvent(new Event("input", { bubbles: true }));
    reader.state.settings.menuSize = 100;
    reader.readDisplaySettings();
    reader.applyReaderSettings();
    const menuSizeRestoresFromSaved = reader.state.settings.menuSize === 120 &&
      menuSizeControl.value === "120" &&
      Math.abs(Number(win.getComputedStyle(settingsForm).zoom) - 1.2) < 0.001;
    menuSizeControl.value = "85";
    menuSizeControl.dispatchEvent(new Event("input", { bubbles: true }));
    const menuSizeLowerBoundPersists = reader.state.settings.menuSize === 85 &&
      savedDisplaySettings().menuSize === 85 &&
      Math.abs(Number(win.getComputedStyle(settingsForm).zoom) - 0.85) < 0.001;
    const settingsFormWidthAtMinimum = settingsForm.getBoundingClientRect().width;
    const settingsFormFitsAtMinimum = Math.abs(settingsFormWidthAtMinimum * 0.85 - settingsDialogWidth) <= 2;
    const settingsFormHeightAtMinimum = settingsForm.getBoundingClientRect().height;
    const settingsFormHeightFitsAtMinimum = Math.abs(settingsFormHeightAtMinimum * 0.85 - settingsDialogHeight) <= 2;
    const menuSizeLeavesReaderTextUnchanged = reader.state.readerSize === previousReaderSize &&
      reader.state.settings.trackScales.every((value, index) => value === previousTrackScales[index]);
    menuSizeControl.value = String(previousMenuSize);
    menuSizeControl.dispatchEvent(new Event("input", { bubbles: true }));
    if (!dialogWasOpen) settingsDialog.close();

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
    const reflowStartedAt = Date.now();
    let wideWidth = passage.clientWidth;
    let anchorAfterRow;
    let anchorTopAfter = null;
    let wideLines = 0;
    let scrollAfterResize = win.scrollY;
    let currentAnchorAfterResize = reader.getReflowAnchor();
    while (Date.now() - reflowStartedAt < 1200) {
      await wait(25);
      wideWidth = passage.clientWidth;
      anchorAfterRow = [...passage.querySelectorAll(".verse-row")].find(row => row.dataset.reference === anchorReference);
      anchorTopAfter = anchorAfterRow?.getBoundingClientRect().top ?? null;
      wideLines = anchorAfterRow?.querySelectorAll(".verse-line").length || 0;
      scrollAfterResize = win.scrollY;
      currentAnchorAfterResize = reader.getReflowAnchor();
      if (anchorAfterRow && wideLines > 0 && wideLines !== narrowLines &&
          Math.abs(anchorTopAfter - anchorTopBefore) <= 2) break;
    }
    const reflowWaitMs = Date.now() - reflowStartedAt;
    const resizeLayoutDebug = {
      planHeight: reader.getLastLayoutPlan()?.height,
      scrollY: win.scrollY,
      documentHeight: doc.documentElement.scrollHeight,
      firstRowTop: passage.querySelector(".verse-row")?.getBoundingClientRect().top,
      firstRowHeight: passage.querySelector(".verse-row")?.getBoundingClientRect().height,
      anchorRowTop: anchorAfterRow?.getBoundingClientRect().top,
      anchorRowHeight: anchorAfterRow?.getBoundingClientRect().height,
      anchorNativeFirst: anchorAfterRow?.dataset.nativeFirstBaseline,
      anchorNativeLast: anchorAfterRow?.dataset.nativeLastBaseline
    };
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
    const zeroLimitPlan = JSON.stringify(reader.getLastLayoutPlan()?.rows || []);
    const zeroLimitSaved = readSavedSettings();
    const hebrewCompressionZeroLimitNoSqueeze = Math.abs(zeroLimitScale - 1) < 0.001;
    const hebrewCompressionZeroLimitPersisted = zeroLimitSaved.hebrewCompressionEnabled === true &&
      zeroLimitSaved.hebrewCompressionLimit === 0;

    hebrewCompressionLimit.value = "65";
    hebrewCompressionLimit.dispatchEvent(new Event("input", { bubbles: true }));
    const maximumLimitScale = renderedHebrewScale();
    const maximumLimitPlan = JSON.stringify(reader.getLastLayoutPlan()?.rows || []);
    const maximumLimitSaved = readSavedSettings();
    const hebrewCompressionMaximum65Capped = Math.abs(maximumLimitScale - 0.35) < 0.005 &&
      hebrewCompressionLimitValue.value === "65%";
    const hebrewCompressionMaximum65Persisted = maximumLimitSaved.hebrewCompressionEnabled === true &&
      maximumLimitSaved.hebrewCompressionLimit === 65;

    hebrewCompressionToggle.checked = false;
    hebrewCompressionToggle.dispatchEvent(new Event("change", { bubbles: true }));
    const unlimitedScale = renderedHebrewScale();
    const unlimitedPlan = JSON.stringify(reader.getLastLayoutPlan()?.rows || []);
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
    const hebrewCompressionDoesNotChangeRustBreakpoints =
      zeroLimitPlan === maximumLimitPlan && maximumLimitPlan === unlimitedPlan && reader.getLastLayoutPlan()?.rows?.length > 0;
    reader.state.activeRows = rows;
    reader.renderPassage();

    const previousTransliterationLimit = reader.state.settings.transliterationCompressionLimit;
    const previousTransliterationLimitEnabled = reader.state.settings.transliterationCompressionEnabled;
    reader.state.settings.columnMask = 3;
    reader.state.settings.transliterationCompressionEnabled = true;
    reader.state.settings.transliterationCompressionLimit = 0;
    reader.state.activeRows = [{
      reference: "Transliteration Limit 1:1", hebrew: "אָב", transliteration: "supercalifragilisticexpialidocious",
      transliterationWords: ["supercalifragilisticexpialidocious"], english: ""
    }];
    reader.renderPassage(false, 439);
    const transliterationEmergencyScale = reader.getLastLayoutPlan()?.rows?.find(row => row.track === 1)?.scale;
    const transliterationCompressionWarningVisible = Number.isFinite(transliterationEmergencyScale) &&
      transliterationEmergencyScale < 0.999 &&
      doc.getElementById("readerNotice").textContent.includes("exceeded its selected compression limit") &&
      doc.getElementById("readerNotice").dataset.transliterationCompressionWarning === "true";

    const previousEnglishHyphenation = reader.state.settings.englishHyphenation;
    reader.state.settings.columnMask = 7;
    reader.state.settings.englishHyphenation = true;
    reader.state.activeRows = [{
      ...rows[0], reference: "Hyphenation Fixture 1:1",
      english: "pneumonoultramicroscopicsilicovolcanoconiosis"
    }];
    reader.renderPassage(false, 439);
    const nativeHyphenationPlan = reader.getLastLayoutPlan();
    const nativeHyphenationMapped = nativeHyphenationPlan?.rows?.some(row => row.track === 2 && row.text.includes("-")) &&
      exactPlanToDom(reader, passage) && [...passage.querySelectorAll(".english-column .line-body")]
        .some(body => body.textContent.includes("-"));
    reader.state.activeRows = [{
      reference: "Markup Fixture 1:1", hebrew: "<strong>אָב</strong> בֵּן", transliteration: "av ben",
      transliterationWords: ["av", "ben"], english: "<em>first word</em>"
    }];
    reader.renderPassage(false, 439);
    const safeEmphasisMapped = Boolean(passage.querySelector(".hebrew-column .line-body strong")) &&
      Boolean(passage.querySelector(".english-column .line-body em")) && exactPlanToDom(reader, passage);
    reader.state.settings.englishHyphenation = previousEnglishHyphenation;
    reader.state.settings.transliterationCompressionLimit = previousTransliterationLimit;
    reader.state.settings.transliterationCompressionEnabled = previousTransliterationLimitEnabled;
    reader.state.activeRows = rows;
    reader.state.settings.columnMask = 7;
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
    const allPrintColumnsEnabledForAlignment = reader.state.printSettings.columnMask === 7 &&
      ["printHebrewColumn", "printTransliterationColumn", "printEnglishColumn"]
        .every(id => doc.getElementById(id)?.checked === true);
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
        const printedEnglishRowsLatinScript = printed.details.length > 0 && printed.details.every(verse =>
          /\p{Script=Latin}/u.test(verse.englishText) && !/\p{Script=Cyrillic}/u.test(verse.englishText));
        return {
          rowCount: printed.count,
          rowReferences: printed.details.map(verse => verse.reference),
          printedTracks,
          linePairsExact: printed.details.length > 0 && printed.details.every(verse => verse.linePairsExact),
          rowsPairedAndFitted: printed.details.every(verse => verse.allTracksPaired && verse.linePairsExact && verse.englishFits),
          printBodyEnglishSafe: printed.details.every(verse => verse.englishFits),
          printedRowsExact,
          printedEnglishRowsLatinScript,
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
    const successfulPrintPages = [...printPages];
    const printGood = successfulPrintCalls === 1 && printPages.length >= 2 &&
      printPages.every(page => page.rowCount > 0 && page.linePairsExact && page.rowsPairedAndFitted && page.printedRowsExact &&
        page.printedEnglishRowsLatinScript && page.footerVisible && page.footerAtBottom && page.footerMatchesPageRows);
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
    const companionSourceRows = [
      { reference: "Fixture Work 1:1", hebrew: "אָב בָּרָא" },
      { reference: "Fixture Work 1:2", hebrew: "אֵת הָאָרֶץ" }
    ];
    const companionHebrewRows = new Map([
      ["Fixture Work 1:1", "אָב — בָּרָא"],
      ["Fixture Work 1:2", "אֵת הָאָרֶץ"]
    ]);
    const companionAlignment = app().alignCompanionRows(companionSourceRows, companionHebrewRows);
    const verifiedCompanionWordRows = typeof companionAlignment?.get === "function" &&
      companionAlignment.get("Fixture Work 1:1")?.length === 2 &&
      companionAlignment.get("Fixture Work 1:2")?.length === 2;
    const companionMismatchRejected = app().alignCompanionRows(
      [{ reference: "Fixture Work 1:1", hebrew: "אָב אַחֵר" }], companionHebrewRows
    ) === null;
    const missingCompanionRowRejected = app().alignCompanionRows(
      [{ reference: "Fixture Work 1:3", hebrew: "אָב" }], companionHebrewRows
    ) === null;
    const gereshInput = "גְּמָ׳";
    const transliterator = await app().loadTransliterator();
    const gereshLatin = await app().transliterateVerse(transliterator, gereshInput);
    const gereshPairPassesOneToOne = gereshLatin === "gmo'" &&
      app().hasValidWordPair(app().sourceWordParts(gereshInput), [gereshLatin]);
    const maqafInput = "אָב־בֵּן";
    const maqafLatin = await app().transliterateVerse(transliterator, maqafInput);
    const maqafPairPassesOneToOne = app().hasValidWordPair(app().sourceWordParts(maqafInput), [maqafLatin]) &&
      maqafLatin.split(/[־\s]+/u).filter(Boolean).length === 2 &&
      !app().hasValidWordPair(app().sourceWordParts(maqafInput), ["one two three"]);
    const expectedPrimaryVersions = [
      "he|Wikisource Talmud Bavli",
      "en|William Davidson Edition - English"
    ];
    const primaryTextVersions = new URLSearchParams(app().textRequestPath(
      "Shabbat 2a", expectedPrimaryVersions
    ).split("?")[1]).getAll("version");
    const companionTextVersions = new URLSearchParams(app().textRequestPath(
      "Shabbat 2a", ["he|William Davidson Edition - Vocalized Aramaic"]
    ).split("?")[1]).getAll("version");
    const shabbatPrimaryVersionsPinned = primaryTextVersions.length === expectedPrimaryVersions.length &&
      expectedPrimaryVersions.every((version, index) => primaryTextVersions[index] === version) &&
      !primaryTextVersions.includes("en|Sefaria Community Translation");
    const shabbatCompanionVersionPinned = companionTextVersions.length === 1 &&
      companionTextVersions[0] === "he|William Davidson Edition - Vocalized Aramaic";
    const companionRequestSeparated = shabbatPrimaryVersionsPinned && shabbatCompanionVersionPinned &&
      !primaryTextVersions.includes(companionTextVersions[0]);
    const attributionFooter = doc.createElement("footer");
    app().renderPrintCommentaryFooter(attributionFooter, ["Shabbat 2a"], [], false, true);
    const attributionStaysAtPageBottom = !attributionFooter.hidden &&
      attributionFooter.querySelector(".print-transliteration-attribution")?.textContent.includes("Sefaria") &&
      attributionFooter.querySelector(".print-transliteration-attribution a")?.href.includes("sefaria.org/Shabbat.2a") &&
      !attributionFooter.querySelector(".print-commentary-footer-heading");
    reader.state.activeRows = rows;
    reader.renderPassage();
    frame.style.width = "860px";
    frame.style.height = "420px";
    win.dispatchEvent(new Event("resize"));
    await wait(50);
    const landscapeViewport = win.innerWidth > win.innerHeight;
    const landscapeFillsViewport = Number.parseFloat(win.getComputedStyle(doc.getElementById("readerView")).minHeight) >= win.innerHeight - 1 &&
      Number.parseFloat(win.getComputedStyle(passage).minHeight) >= win.innerHeight - 1;
    const landscapeLauncherStyle = win.getComputedStyle(controlsLauncher);
    const landscapeChromeHidden = win.getComputedStyle(topbar).display === "none" &&
      win.getComputedStyle(passageHeading).display === "none" &&
      win.getComputedStyle(readerToolbar).opacity === "0" &&
      Number.parseFloat(landscapeLauncherStyle.opacity) > 0 && landscapeLauncherStyle.pointerEvents === "auto";
    frame.style.width = "480px";
    frame.style.height = "900px";
    win.dispatchEvent(new Event("resize"));
    await wait(50);
    const portraitViewport = win.innerWidth < win.innerHeight;
    const portraitFillsViewport = Number.parseFloat(win.getComputedStyle(doc.getElementById("readerView")).minHeight) >= win.innerHeight - 1 &&
      Number.parseFloat(win.getComputedStyle(passage).minHeight) >= win.innerHeight - 1;
    const orientationReflow = landscapeViewport && landscapeFillsViewport && landscapeChromeHidden &&
      portraitViewport && portraitFillsViewport;

    const result = {
      ok: readingChromeInitiallyHidden && launcherInitiallyTouchAccessible && launcherHadFocus && launcherFocusReveals && launcherExpandedReveals &&
        readerOriginPolicy && httpSha256FallbackWorks &&
        touchMenuOpens && touchMenuCloses &&
        responsiveReflow && orientationReflow && anchorPreserved && screenRowsExact && englishCompressionApplied && printGood &&
        missingPlanFailsClosed && malformedWasmFailsClosed && sharedPlanToDomExact && sharedRequestMapping && englishOverflowContinuationRenders &&
        unsupportedHebrewChoicesDisabled && staleHebrewChoiceRemapped && selectedEmptyTrackFallsBackToAvailable &&
        unavailableLatinFallbackWithheld && printLayoutReservesClipMargin && printColumnGapUsesPoints &&
        printFontPlannerMapping &&
        screenLinePairsExact &&
        lineSpacingRangeMatchesAndroid && lineSpacingHundredthPersists &&
        columnSpacingRangeMatchesAndroid && columnSpacingPersistence &&
        appearanceProfilePersists && appearanceTextTargetApplied && appearanceBackgroundTargetApplied &&
        menuSizeRangeMatchesAndroid && menuSizeUpperBoundPersists && menuSizeLowerBoundPersists &&
        menuSizeRestoresFromSaved && menuSizeLeavesReaderTextUnchanged &&
        settingsFormFitsAtMaximum && settingsFormFitsAtMinimum &&
        settingsFormHeightFitsAtMaximum && settingsFormHeightFitsAtMinimum &&
        printPaperOptionsMatchAndroid && printPaperDimensionsMatchAndroid && printPaperSelectionPersists &&
        printBoundsMatchAndroid && margin254Persists && marginAbove254Rejected && gutter254Persists &&
        gutterAbove254Rejected && printSettingsClampAt254 && printGeometryStillFailsClosed &&
        hebrewCompressionControlsPresent && hebrewCompressionZeroLimitNoSqueeze &&
        hebrewCompressionMaximum65Capped && hebrewCompressionUncheckedUnlimited && hebrewCompressionChangesPersist &&
        hebrewCompressionDoesNotChangeRustBreakpoints &&
        transliterationCompressionWarningVisible && nativeHyphenationMapped &&
        safeEmphasisMapped &&
        sessionCsrfUiErrorsPreserveState && publicSessionControlsCorrect &&
        verifiedCompanionWordRows && companionMismatchRejected && missingCompanionRowRejected &&
        companionRequestSeparated && attributionStaysAtPageBottom && gereshPairPassesOneToOne && maqafPairPassesOneToOne &&
        printTrackSettingsApplied && printColumnMaskUpdates && allPrintColumnsCanBeRestored &&
        allPrintColumnsEnabledForAlignment &&
        sparseSelectionDoesNotPrintDisabledText &&
        printWaitedForFonts && fontReadyAtPrint && !beforePrintRebuilt && cssHidesControls &&
        serviceWorkerCacheRevised && foreignSameOriginCachePreserved && afterPrintClean && oversizedCommentaryContinued && sourceRowsRestored &&
        rangeAnchorMapping && reversedRangeRejected && oversizedRangeRejected && sourceRangeExpansion &&
        rangeFooterMatchesCoveredRow && rangeFooterSkipsUncoveredRow &&
        screenAlignmentRejected && printAlignmentRejected && catalogCacheVerified,
      reflow: { narrowWidth, wideWidth, narrowLines, wideLines, anchorReference, anchorTopBefore, anchorTopAfter, storedAnchorBeforeResize, scrollBeforeResize, scrollAfterResize, currentAnchor: currentAnchorAfterResize, reflowWaitMs, responsiveReflow, anchorPreserved },
      readingChrome: {
        initiallyHidden: readingChromeInitiallyHidden,
        launcherInitiallyTouchAccessible,
        launcherDefaultOpacity: launcherDefaultStyle.opacity,
        launcherDefaultPointerEvents: launcherDefaultStyle.pointerEvents,
        launcherFocusReveals,
        launcherFocusOpacity,
        launcherFocusPointerEvents,
        launcherHadFocus,
        launcherExpandedReveals,
        launcherExpandedOpacity,
        launcherExpandedPointerEvents,
        touchMenuOpens,
        touchMenuCloses,
        toolbarPosition: toolbarDefaultStyle.position,
        passagePaddingLeft: passageDefaultStyle.paddingLeft,
        passagePaddingRight: passageDefaultStyle.paddingRight
      },
      readerOriginPolicy: {
        tailnetHttpOrigin,
        tailnetHttpPortOrigin,
        tailnetDnsHttpOrigin,
        tailnetDnsHttpPortOrigin,
        loopbackHttpOrigin,
        httpsOrigin,
        publicLanHttpRejected,
        publicDnsHttpRejected,
        malformedTailnetDnsHttpRejected
      },
      httpSha256FallbackWorks,
      sha256FallbackVectors: { empty: sha256Empty, abc: sha256Abc },
      sessionCsrf: { invite403RemainsRetryable, logout403DoesNotSignOutLocally },
      publicSessionControls: {
        publicReadOnlyHidesSignOut, publicSettingsHideSignOut,
        inviteSessionKeepsSignOut, inviteSettingsKeepSignOut
      },
      orientation: {
        landscapeViewport,
        landscapeFillsViewport,
        landscapeChromeHidden,
        portraitViewport,
        portraitFillsViewport,
        orientationReflow
      },
      serviceWorkerCache: { serviceWorkerCacheRevised, foreignSameOriginCachePreserved, deletedWorkerCaches },
      catalogCache: { catalogCacheVerified, uniquePinnedLookups: catalogPinLookupCountAfterFirstTraversal, lookupCountAfterRepeat: catalogPinLookups },
      commentaryRanges: { rangeAnchorMapping, reversedRangeRejected, oversizedRangeRejected, sourceRangeExpansion, rangeFooterMatchesCoveredRow, rangeFooterSkipsUncoveredRow },
      screenRowsExact,
      screenLinePairsExact,
      englishCompressionApplied,
      sharedLayout: { missingPlanFailsClosed, malformedWasmFailsClosed, sharedPlanToDomExact, planDomFailureReason: sharedPlanToDomFailureReason, sharedRequestMapping, englishOverflowContinuationRenders, overflowPairedRowCount: pairedRowCount, englishContinuationRowCount: englishContinuationRows.length, pairedTracksStillOneToOne, continuationIsEnglishOnly, unsupportedHebrewChoicesDisabled, staleHebrewChoiceRemapped, selectedEmptyTrackFallsBackToAvailable, unavailableLatinFallbackWithheld, printLayoutReservesClipMargin, printColumnGapUsesPoints, printFontPlannerMapping },
      resizeLayoutDebug,
      plannerLimits: { transliterationEmergencyScale, transliterationCompressionWarningVisible, nativeHyphenationMapped, safeEmphasisMapped },
      controlParity: {
        lineSpacingRangeMatchesAndroid,
        lineSpacingHundredthPersists,
        columnSpacingRangeMatchesAndroid,
        columnSpacingPersistence,
        appearanceProfilePersists,
        appearanceTextTargetApplied,
        appearanceBackgroundTargetApplied,
        menuSizeRangeMatchesAndroid,
        menuSizeUpperBoundPersists,
        menuSizeRestoresFromSaved,
        menuSizeLowerBoundPersists,
        menuSizeLeavesReaderTextUnchanged,
        settingsFormFitsAtMaximum,
        settingsFormHeightFitsAtMaximum,
        settingsFormFitsAtMinimum,
        settingsFormHeightFitsAtMinimum,
        settingsFormWidthAtMaximum,
        settingsFormHeightAtMaximum,
        settingsFormWidthAtMinimum,
        settingsFormHeightAtMinimum,
        settingsDialogWidth,
        settingsDialogHeight,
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
        sameRustBreakpointsAcrossLimits: hebrewCompressionDoesNotChangeRustBreakpoints,
        uncheckedUnlimitedScale: unlimitedScale,
        uncheckedUnlimited: hebrewCompressionUncheckedUnlimited,
        uncheckedPersisted: hebrewCompressionUncheckedPersisted,
        enabledPersisted: hebrewCompressionEnabledPersisted,
        changesPersist: hebrewCompressionChangesPersist
      },
      printTrackSettingsApplied,
      printColumnMaskUpdates,
      allPrintColumnsCanBeRestored,
      allPrintColumnsEnabledForAlignment,
      sparseSelectionDoesNotPrintDisabledText,
      serviceWorkerCacheRevised,
      print: { successfulPrintCalls, successfulPageCount: successfulPrintPages.length, printedEnglishRowsLatinScript: successfulPrintPages.every(page => page.printedEnglishRowsLatinScript), oversizedPrintCalls, oversizedPageCount: oversizedPages.length, pages: oversizedPageSummary, oversizedCommentaryContinued, oversizedContinuationPages: oversizedContinuationPages.length, oversizedFooterComplete: oversizedFooterText === normalized(oversizedCommentary), oversizedFooterTextLength: oversizedFooterText.length, oversizedCommentaryLength: oversizedCommentary.length, printWaitedForFonts, fontReadyAtPrint, beforePrintRebuilt, cssHidesControls, afterPrintClean, sourceRowsRestored, screenAlignmentRejected, printAlignmentRejected },
      companion: { verifiedCompanionWordRows, companionMismatchRejected, missingCompanionRowRejected, shabbatPrimaryVersionsPinned, shabbatCompanionVersionPinned, companionRequestSeparated, attributionStaysAtPageBottom, gereshLatin, gereshPairPassesOneToOne, maqafLatin, maqafPairPassesOneToOne },
      pdfCreated: false
    };
    output.textContent = JSON.stringify(result, null, 2);
    document.body.dataset.result = result.ok ? "pass" : "fail";
  } catch (error) {
    output.textContent = JSON.stringify({ ok: false, error: String(error), cause: error.cause ? String(error.cause) : "", stack: error.stack }, null, 2);
    document.body.dataset.result = "fail";
  }
}

const scheduleRun = () => setTimeout(run, 100);
if (frame.contentDocument?.readyState === "complete") scheduleRun();
else frame.addEventListener("load", scheduleRun, { once: true });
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


def verify_shared_font_inputs() -> None:
    pairs = {
        "fonts/ezra-sil-sr.ttf": "assets/fonts/ezra-sil-sr.ttf",
        "fonts/ezra-sil.ttf": "assets/fonts/hebrew.ttf",
        "fonts/regular.ttf": "assets/fonts/regular.ttf",
        "fonts/latin-serif.ttf": "assets/fonts/latin-serif.ttf",
        "fonts/trope-sans.ttf": "assets/fonts/trope-sans.ttf",
        "fonts/trope-serif.ttf": "assets/fonts/trope-serif.ttf",
    }
    checksums = {}
    for line in (PWA / "fonts" / "SHA256SUMS").read_text(encoding="utf-8").splitlines():
        digest, name = line.split(maxsplit=1)
        checksums[name] = digest
    for browser_name, planner_name in pairs.items():
        browser_path = PWA / browser_name
        planner_path = ROOT / planner_name
        browser_digest = hashlib.sha256(browser_path.read_bytes()).hexdigest()
        planner_digest = hashlib.sha256(planner_path.read_bytes()).hexdigest()
        if browser_digest != planner_digest:
            raise SystemExit(f"PWA font does not match Rust planner input: {browser_name} != {planner_name}")
        if checksums.get(browser_name) != browser_digest:
            raise SystemExit(f"PWA font checksum is stale: {browser_name}")


def verify_shabbat_source_pins() -> dict[str, dict[str, str]]:
    pins = json.loads((ROOT / "assets" / "library-pins.json").read_text(encoding="utf-8"))
    matches = [
        work for work in pins.get("works", [])
        if work.get("title") == "Shabbat" and work.get("categories", [])[:2] == ["Talmud", "Bavli"]
    ]
    if len(matches) != 1:
        raise SystemExit(f"expected exactly one pinned Bavli Shabbat work, found {len(matches)}")
    editions = matches[0].get("editions", [])
    requested = {
        "hebrew": ("he", "Wikisource Talmud Bavli"),
        "english": ("en", "William Davidson Edition - English"),
        "vocalized_companion": ("he", "William Davidson Edition - Vocalized Aramaic"),
    }
    result: dict[str, dict[str, str]] = {}
    for label, (slot, edition_name) in requested.items():
        found = [
            edition for edition in editions
            if edition.get("slot") == slot and edition.get("edition") == edition_name
        ]
        if len(found) != 1:
            raise SystemExit(f"expected exactly one pinned {edition_name!r} edition, found {len(found)}")
        edition = found[0]
        if edition.get("language") != slot or edition.get("actual") != slot:
            raise SystemExit(f"pinned {edition_name!r} is not declared as {slot!r}")
        key = edition.get("key")
        digest = edition.get("sha256")
        if not isinstance(key, str) or not key or not isinstance(digest, str) or len(digest) != 64:
            raise SystemExit(f"pinned {edition_name!r} is missing a version key or SHA-256")
        result[label] = {"edition": edition_name, "key": key, "sha256": digest}
    return result


def verify_installable_manifest() -> None:
    manifest_path = PWA / "manifest.webmanifest"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if not (manifest.get("name") or manifest.get("short_name")):
        raise SystemExit("PWA manifest must provide a name or short_name")
    if not manifest.get("start_url") or not manifest.get("scope"):
        raise SystemExit("PWA manifest must provide start_url and scope")
    if manifest.get("display") not in {"fullscreen", "standalone", "minimal-ui", "window-controls-overlay"}:
        raise SystemExit("PWA manifest display mode is not installable")
    if manifest.get("prefer_related_applications") is True:
        raise SystemExit("PWA manifest must not prefer a related native application")

    declared_sizes = set()
    icon_sources = []
    for icon in manifest.get("icons", []):
        source = icon.get("src", "")
        if not source or source.startswith(("/", "\\")) or ":" in source:
            raise SystemExit(f"PWA icon must be a local relative asset: {source!r}")
        asset = (PWA / source).resolve()
        if PWA.resolve() not in asset.parents or not asset.is_file():
            raise SystemExit(f"PWA icon is missing or escapes the app directory: {source!r}")
        payload = asset.read_bytes()
        if payload[:8] != b"\x89PNG\r\n\x1a\n" or len(payload) < 24:
            raise SystemExit(f"PWA icon is not a valid PNG: {source!r}")
        width, height = struct.unpack(">II", payload[16:24])
        actual_size = f"{width}x{height}"
        if icon.get("sizes") != actual_size:
            raise SystemExit(f"PWA icon size metadata mismatch: {source!r} declares {icon.get('sizes')!r}, file is {actual_size}")
        declared_sizes.add(actual_size)
        icon_sources.append(source.removeprefix("./"))

    missing_sizes = {"192x192", "512x512"} - declared_sizes
    if missing_sizes:
        raise SystemExit(f"PWA manifest is missing required Chromium icon sizes: {', '.join(sorted(missing_sizes))}")
    service_worker = (PWA / "sw.js").read_text(encoding="utf-8")
    missing_cached_icons = [source for source in icon_sources if f'"./{source}"' not in service_worker]
    if missing_cached_icons:
        raise SystemExit(f"PWA service worker does not precache every manifest icon: {', '.join(missing_cached_icons)}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--chrome", help="Chrome/Chromium executable")
    args = parser.parse_args()
    verify_shared_font_inputs()
    verify_installable_manifest()
    shabbat_source_pins = verify_shabbat_source_pins()
    chrome = find_chrome(args.chrome)
    with tempfile.TemporaryDirectory(prefix="reader-pwa-reflow-print-") as temporary:
        temp = Path(temporary)
        reader_copy = temp / "reader"
        # The WASM wrapper crate lives under the PWA source tree. Never copy
        # its Cargo target cache into this short-lived browser fixture.
        shutil.copytree(PWA, reader_copy, ignore=shutil.ignore_patterns("target"))
        app_path = reader_copy / "app.js"
        app_path.write_text(app_path.read_text(encoding="utf-8") + "\nwindow.__fixtureApi = { state, readDisplaySettings, applyReaderSettings, renderPassage, printPassage, reflowPassageForViewport, redeemInvitation, signOutBrowser, browserSessionIsActive, syncSessionControls, openSettings, validateOrigin, sha256, getReflowAnchor: () => readerReflowAnchor, setPrintCommentaryLoader: loader => { loadPrintCommentary = loader; }, normalizePrintSettings, printDimensions, validatePrintLayout, syncPrintControls, layoutRequestForFixture: layoutRequest, loadLayoutPlanner, loadTransliterator, transliterateVerse, sourceWordParts, hasValidWordPair, instantiateLayoutPlannerForFixture: instantiateLayoutPlanner, alignCompanionRows, textRequestPath, renderPrintCommentaryFooter, pinnedCatalogNodes, catalogHasPinnedWork, catalogPinnedPresenceMap, matchCommentaryAnchorReferences: matchingCommentaryAnchorReferences, matchCommentarySourceRows: matchingCommentarySourceRows, getLastLayoutPlan: () => lastPassageLayoutPlan, getLastLayoutRequest: () => lastPassageLayoutRequest };\n", encoding="utf-8")
        (temp / "fixture.html").write_text(FIXTURE, encoding="utf-8")
        handler = lambda *args, **kwargs: QuietHandler(*args, directory=str(temp), **kwargs)
        with ReusableServer(("127.0.0.1", 0), handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            url = f"http://127.0.0.1:{server.server_address[1]}/fixture.html"
            command = [
                chrome, "--headless=new", "--no-sandbox", "--disable-gpu",
                "--disable-background-networking", "--disable-default-apps", "--no-first-run", "--no-default-browser-check",
                f"--user-data-dir={temp / 'chrome-profile'}", "--virtual-time-budget=60000", "--dump-dom", url
            ]
            try:
                completed = subprocess.run(command, capture_output=True, text=True, timeout=90, check=False)
            except subprocess.TimeoutExpired as error:
                def partial(value: str | bytes | None) -> str:
                    if isinstance(value, bytes):
                        return value.decode("utf-8", errors="replace")
                    return value or ""

                print("Browser fixture timed out; partial browser output follows:")
                print(partial(error.stdout)[-6000:])
                print(partial(error.stderr)[-4000:])
                return 124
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
            if completed.stderr:
                print("Browser stderr:")
                print(completed.stderr[-4000:])
            return 1
        start = completed.stdout.find('<pre id="result">')
        end = completed.stdout.find("</pre>", start)
        report = completed.stdout[start + len('<pre id="result">'):end]
        print(report)
        print("Shabbat source pins:", json.dumps(shabbat_source_pins, sort_keys=True))
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
