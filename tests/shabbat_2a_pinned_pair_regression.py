#!/usr/bin/env python3
"""Validate real pinned Shabbat 2a Hebrew/transliteration pairs.

The test fetches the exact immutable text editions from a Reader API supplied
through READER_SHABBAT_TEST_BASE_URL. It stores and prints no source text. The
local candidate PWA transliteration WASM is run against the fetched, digest
checked source rows, so the test can run against a private candidate route
without adding the text to this repository.

Run:
    READER_SHABBAT_TEST_BASE_URL=https://<reader-host> \
        python3 -B tests/shabbat_2a_pinned_pair_regression.py
"""

from __future__ import annotations

import hashlib
from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import unicodedata
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode, urlsplit
from urllib.request import Request, urlopen


ROOT = Path(__file__).resolve().parents[1]
PWA = ROOT / "web" / "private-reader"
SECTION = "Shabbat 2a"
EXPECTED_REFS = [f"{SECTION}:{verse}" for verse in range(1, 8)]
WORK_KEY = "3928ec2dd5f0a16c65ecf689"
EDITIONS = {
    "hebrew": (
        "he",
        "Wikisource Talmud Bavli",
        "52683168c649126bcd68cda20ca89c93c6d109550917343bd2332a8a4cb0b5c8",
    ),
    "english": (
        "en",
        "William Davidson Edition - English",
        "09d2ba1108632af72d1c6cdb7b21fbb13d9b46be8fe30ea1ef0c5b287dc471f9",
    ),
    "companion": (
        "he",
        "William Davidson Edition - Vocalized Aramaic",
        "82a81cd4d0048d97df577199d48291e53e84c68ebbe38bb50ceda6871cdda962",
    ),
}


class RegressionError(RuntimeError):
    pass


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def tree_digest(value: object) -> bytes:
    """Match the PWA's recursive source-tree digest without writing source text."""
    if isinstance(value, str):
        body = value.encode("utf-8")
        return hashlib.sha256(b"S" + struct.pack(">Q", len(body)) + body).digest()
    if isinstance(value, list):
        children = b"".join(tree_digest(child) for child in value)
        return hashlib.sha256(b"A" + struct.pack(">Q", len(value)) + children).digest()
    if value is None:
        return hashlib.sha256(b"N").digest()
    if isinstance(value, (bool, int, float)):
        encoded = json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
        return hashlib.sha256(b"J" + encoded).digest()
    raise RegressionError("Pinned source tree contains an unsupported value type.")


def request_json(base_url: str, path: str) -> dict[str, object]:
    request = Request(
        base_url.rstrip("/") + path,
        headers={"Accept": "application/json"},
        method="GET",
    )
    try:
        with urlopen(request, timeout=20) as response:
            if response.status != 200:
                raise RegressionError(f"Reader API returned HTTP {response.status}.")
            value = json.loads(response.read())
    except HTTPError as error:
        raise RegressionError(f"Reader API returned HTTP {error.code}.") from None
    except (OSError, URLError, json.JSONDecodeError):
        raise RegressionError("Could not read a valid pinned Reader response.") from None
    if not isinstance(value, dict):
        raise RegressionError("Reader response root is not an object.")
    return value


def fetch_edition(base_url: str, language: str, edition: str) -> object:
    query = urlencode(
        [
            ("fill_in_missing_segments", "0"),
            ("version", f"{language}|{edition}"),
        ]
    )
    response = request_json(base_url, f"/api/v3/texts/Shabbat_2a?{query}")
    if (
        response.get("ref") != SECTION
        or response.get("indexTitle") != "Shabbat"
        or response.get("isSpanning") is not False
    ):
        raise RegressionError(f"Text response did not match {SECTION}.")
    versions = response.get("versions")
    if not isinstance(versions, list) or len(versions) != 1:
        raise RegressionError(f"Expected one exact edition for {SECTION}.")
    version = versions[0]
    if not isinstance(version, dict):
        raise RegressionError("Edition response is not an object.")
    if (
        version.get("versionTitle") != edition
        or version.get("language") != language
        or version.get("actualLanguage", version.get("language")) != language
    ):
        raise RegressionError("Reader returned a different source edition.")
    text = version.get("text")
    if not isinstance(text, (str, list)):
        raise RegressionError("Pinned edition text has an unsupported root value.")
    actual = tree_digest(text).hex()
    expected = EDITIONS[
        "companion" if edition == EDITIONS["companion"][1]
        else "english" if edition == EDITIONS["english"][1]
        else "hebrew"
    ][2]
    if actual != expected:
        raise RegressionError("Pinned source digest does not match the candidate.")
    return text


def flatten_text(value: object, reference: str, output: dict[str, str]) -> None:
    if isinstance(value, list):
        for index, child in enumerate(value, 1):
            flatten_text(child, f"{reference}:{index}", output)
    elif value is not None:
        if not isinstance(value, (str, int, float, bool)):
            raise RegressionError("Pinned source contains an unsupported row value.")
        output[reference] = str(value)


class SourceWordParser(HTMLParser):
    """Return the same whitespace-delimited word values as the PWA parser."""

    _BLOCKED = {"SCRIPT", "STYLE", "IFRAME", "OBJECT", "EMBED", "SVG", "MATH", "TEMPLATE"}

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.words: list[str] = []
        self.current: list[str] = []
        self.blocked: list[str] = []

    def _finish(self) -> None:
        if self.current:
            self.words.append("".join(self.current))
            self.current.clear()

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        upper = tag.upper()
        if upper in self._BLOCKED:
            self.blocked.append(upper)
        elif upper == "BR" and not self.blocked:
            self._finish()

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        self.handle_starttag(tag, attrs)
        self.handle_endtag(tag)

    def handle_endtag(self, tag: str) -> None:
        upper = tag.upper()
        if upper in self.blocked:
            for index in range(len(self.blocked) - 1, -1, -1):
                if self.blocked[index] == upper:
                    del self.blocked[index:]
                    break

    def handle_data(self, data: str) -> None:
        if self.blocked:
            return
        for token in re.findall(r"\u00a0|[^\s\u00a0]+|\s+", data):
            if token.isspace():
                self._finish()
            else:
                self.current.append(token)

    def finish(self) -> list[str]:
        self._finish()
        return self.words


def source_words(source: str) -> list[str]:
    parser = SourceWordParser()
    parser.feed(source)
    parser.close()
    return parser.finish()


def normalize_hebrew_word(value: str) -> str:
    normalized = unicodedata.normalize("NFD", value)
    normalized = re.sub(r"[\u0591-\u05c7]", "", normalized)
    return re.sub(r"[^\u05d0-\u05ea]", "", normalized)


NODE_WASM_CHECK = r"""
const fs = require("fs");
(async () => {
  const input = JSON.parse(fs.readFileSync(0, "utf8"));
  const wasm = fs.readFileSync(process.argv[1]);
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const api = instance.exports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  function transliterate(source) {
    const bytes = encoder.encode(source);
    if (!bytes.length) return "";
    const pointer = api.reader_alloc(bytes.length);
    if (!pointer) throw new Error("allocation");
    let packed;
    try {
      new Uint8Array(api.memory.buffer, pointer, bytes.length).set(bytes);
      packed = api.reader_transliterate(pointer, bytes.length);
    } finally {
      api.reader_dealloc(pointer, bytes.length);
    }
    if (!packed) return "";
    const result = BigInt(packed);
    const resultPointer = Number(result & 0xffffffffn);
    const resultLength = Number(result >> 32n);
    if (!resultPointer || !resultLength) return "";
    try {
      return decoder.decode(new Uint8Array(api.memory.buffer, resultPointer, resultLength));
    } finally {
      api.reader_dealloc(resultPointer, resultLength);
    }
  }
  const results = input.rows.map(row => {
    const latin = row.companionWords.map(word => transliterate(
      word.replace(/[\u0591-\u05af\u05bd]/gu, "")
    ));
    const valid = row.hebrewWords.length > 0 &&
      row.hebrewWords.length === latin.length &&
      row.hebrewWords.every((source, index) => {
        const value = String(latin[index] || "").trim();
        return Boolean(String(source || "").trim() && value) &&
          !/\s/u.test(value) && !/[\u0590-\u05ff]/u.test(value);
      });
    return {
      ref: row.ref,
      hebrew_words: row.hebrewWords.length,
      companion_words: row.companionWords.length,
      generated_words: latin.length,
      valid
    };
  });
  process.stdout.write(JSON.stringify(results));
})().catch(() => process.exit(2));
"""


def run_wasm(rows: list[dict[str, object]]) -> list[dict[str, object]]:
    configured_node = os.environ.get("NODE", "node")
    node = shutil.which(configured_node)
    if node is None and Path(configured_node).is_file():
        node = configured_node
    if node is None:
        raise RegressionError("Node.js is required to run the candidate transliteration WASM.")
    wasm = PWA / "transliteration.wasm"
    if not wasm.is_file():
        raise RegressionError("Candidate PWA transliteration WASM is missing.")
    process = subprocess.run(
        [node, "-e", NODE_WASM_CHECK, str(wasm)],
        input=json.dumps({"rows": rows}, ensure_ascii=False),
        text=True,
        capture_output=True,
        timeout=30,
        check=False,
    )
    if process.returncode != 0:
        raise RegressionError("Candidate transliteration WASM did not complete.")
    try:
        result = json.loads(process.stdout)
    except json.JSONDecodeError:
        raise RegressionError("Candidate transliteration WASM returned invalid metadata.") from None
    if not isinstance(result, list):
        raise RegressionError("Candidate transliteration WASM result is not a list.")
    return result


def main() -> int:
    base_url = os.environ.get("READER_SHABBAT_TEST_BASE_URL", "").strip()
    parsed = urlsplit(base_url)
    if parsed.scheme != "https" or not parsed.netloc or parsed.username or parsed.password:
        raise RegressionError("Set READER_SHABBAT_TEST_BASE_URL to the HTTPS Reader origin.")

    app_source = (PWA / "app.js").read_text(encoding="utf-8")
    if EDITIONS["companion"][2] not in app_source or "companionPinFor" not in app_source:
        raise RegressionError("Current PWA source no longer pins the vocalized companion.")

    pins = request_json(base_url, "/reader-data/library-pins.json")
    works = pins.get("works")
    if not isinstance(works, list):
        raise RegressionError("Reader library pins are missing.")
    if not any(isinstance(work, dict) and work.get("key") == WORK_KEY for work in works):
        raise RegressionError("Pinned Shabbat work is missing from the Reader catalog.")

    hebrew_tree = fetch_edition(base_url, *EDITIONS["hebrew"][:2])
    english_tree = fetch_edition(base_url, *EDITIONS["english"][:2])
    companion_tree = fetch_edition(base_url, *EDITIONS["companion"][:2])
    hebrew: dict[str, str] = {}
    english: dict[str, str] = {}
    companion: dict[str, str] = {}
    flatten_text(hebrew_tree, SECTION, hebrew)
    flatten_text(english_tree, SECTION, english)
    flatten_text(companion_tree, SECTION, companion)

    refs = sorted(set(hebrew) | set(english))
    if refs != EXPECTED_REFS:
        raise RegressionError("Pinned Shabbat 2a did not contain exactly its seven expected rows.")
    input_rows: list[dict[str, object]] = []
    for ref in refs:
        hebrew_words = source_words(hebrew.get(ref, ""))
        companion_words = [
            word for word in source_words(companion.get(ref, ""))
            if normalize_hebrew_word(word)
        ]
        primary_projection = [
            normalize_hebrew_word(word) for word in hebrew_words
            if normalize_hebrew_word(word)
        ]
        companion_projection = [normalize_hebrew_word(word) for word in companion_words]
        if primary_projection != companion_projection:
            raise RegressionError(
                f"Companion Hebrew pairing differs at {ref}: "
                f"{len(primary_projection)} versus {len(companion_projection)} words."
            )
        input_rows.append(
            {"ref": ref, "hebrewWords": hebrew_words, "companionWords": companion_words}
        )

    result = run_wasm(input_rows)
    if len(result) != len(input_rows):
        raise RegressionError("Candidate transliteration result omitted pinned rows.")
    invalid = [row.get("ref") for row in result if row.get("valid") is not True]
    if invalid:
        raise RegressionError("One-to-one transliteration failed at: " + ", ".join(map(str, invalid)))

    print(
        json.dumps(
            {
                "ok": True,
                "section": SECTION,
                "row_count": len(result),
                "source_digests": "matched",
                "rows": result,
                "text_emitted": False,
                "pdf_created": False,
            },
            separators=(",", ":"),
        )
    )
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except RegressionError as error:
        print(f"FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)
