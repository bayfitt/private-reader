#!/usr/bin/env python3
"""Build the reading faces from Noto and the Ezra SIL SR cantillation outlines."""

import json
from hashlib import sha256
from pathlib import Path

from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

ASSETS = Path(__file__).resolve().parents[1] / "assets"
FONTS = ASSETS / "fonts"
CANTILLATION = {*range(0x0591, 0x05AF), 0x05BD}


def bounds(glyphs, name):
    pen = BoundsPen(glyphs)
    glyphs[name].draw(pen)
    if pen.bounds is None:
        raise ValueError(f"{name} has no outline")
    return pen.bounds


def add_outline(glyphs, name, pen, scale=1, x=0, y=0):
    outline = DecomposingRecordingPen(glyphs)
    glyphs[name].draw(outline)
    outline.replay(TransformPen(pen, (scale, 0, 0, scale, x, y)))


def rename(font, family):
    names = font["name"]
    copyright_text = names.getDebugName(0)
    postscript = family.replace(" ", "")
    for identifier in (1, 2, 3, 4, 6, 16, 17, 18, 21, 22, 25):
        names.removeNames(nameID=identifier)
    for identifier, value in {
        0: copyright_text + " Cantillation outlines copyright (c) 1997–2007, SIL International.",
        1: family,
        2: "Regular",
        3: postscript + "-Regular:1.000",
        4: family + " Regular",
        6: postscript + "-Regular",
    }.items():
        names.setName(value, identifier, 3, 1, 0x409)


def build_hebrew(source, family, ezra, destination):
    with TTFont(source, recalcTimestamp=False) as font:
        cmap = font.getBestCmap()
        glyphs = font.getGlyphSet()
        ezra_glyphs = ezra.getGlyphSet()
        ezra_cmap = ezra.getBestCmap()
        scale = font["head"].unitsPerEm / ezra["head"].unitsPerEm
        for codepoint in sorted(CANTILLATION):
            name, ezra_name = cmap[codepoint], ezra_cmap[codepoint]
            left, bottom, right, top = bounds(glyphs, name)
            x0, y0, x1, y1 = bounds(ezra_glyphs, ezra_name)
            x = (left + right - (x0 + x1) * scale) / 2
            # Keep the edge closest to the letters at the existing Noto anchor.
            y = bottom - y0 * scale if bottom > 0 else top - y1 * scale
            pen = TTGlyphPen(None)
            add_outline(ezra_glyphs, ezra_name, pen, scale, x, y)
            font["glyf"][name] = pen.glyph()
            advance, _ = font["hmtx"][name]
            font["hmtx"][name] = advance, round(x0 * scale + x)
        rename(font, family)
        font.save(destination)


def build_latin(source, family, ezra, variants, destination):
    with TTFont(source, recalcTimestamp=False) as font:
        cmap = font.getBestCmap()
        ezra_cmap = ezra.getBestCmap()
        glyphs = font.getGlyphSet()
        ezra_glyphs = ezra.getGlyphSet()
        em = font["head"].unitsPerEm
        scale = em / ezra["head"].unitsPerEm
        for sequence, character in sorted(variants.items(), key=lambda item: item[1]):
            base, = [c for c in sequence if ord(c) not in CANTILLATION]
            base_name = cmap[ord(base)]
            left, bottom, right, top = bounds(glyphs, base_name)
            pen = TTGlyphPen(None)
            add_outline(glyphs, base_name, pen)
            for mark in (c for c in sequence if ord(c) in CANTILLATION):
                mark_name = ezra_cmap[ord(mark)]
                x0, y0, x1, y1 = bounds(ezra_glyphs, mark_name)
                x = (left + right - (x0 + x1) * scale) / 2
                gap = em * 0.07
                if y0 > 0:
                    y = top + gap - y0 * scale
                    top = y + y1 * scale
                else:
                    y = bottom - gap - y1 * scale
                    bottom = y + y0 * scale
                add_outline(ezra_glyphs, mark_name, pen, scale, x, y)
            codepoint = ord(character)
            name = f"uni{codepoint:04X}"
            if codepoint in cmap:
                raise ValueError(f"U+{codepoint:04X} is already present in the Latin source")
            glyph = pen.glyph()
            font["glyf"][name] = glyph
            glyph.recalcBounds(font["glyf"])
            font["hmtx"][name] = font["hmtx"][base_name][0], glyph.xMin
            for table in font["cmap"].tables:
                if table.isUnicode():
                    table.cmap[codepoint] = name
        rename(font, family)
        font.save(destination)


def main():
    variants = json.loads((ASSETS / "variants.json").read_text())
    pins_path = ASSETS / "fonts.json"
    pins = json.loads(pins_path.read_text())
    sources = {
        "hebrew": ASSETS / "font-sources" / "NotoSansHebrew-Regular.ttf",
        "hebrew-serif": ASSETS / "font-sources" / "NotoSerifHebrew-Regular.ttf",
        "trope-sans": FONTS / "regular.ttf",
        "trope-serif": FONTS / "latin-serif.ttf",
    }
    ezra_source = FONTS / "ezra-sil-sr.ttf"
    with TTFont(ezra_source) as ezra:
        for name, family in [("hebrew", "Reader Sans Hebrew"), ("hebrew-serif", "Reader Serif Hebrew")]:
            build_hebrew(sources[name], family, ezra, FONTS / f"{name}.ttf")
        for name, family in [("trope-sans", "Reader Sans Cantillation"), ("trope-serif", "Reader Serif Cantillation")]:
            build_latin(sources[name], family, ezra, variants, FONTS / f"{name}.ttf")
    for pin in pins:
        name = pin["id"]
        if name in sources:
            data = (FONTS / f"{name}.ttf").read_bytes()
            pin.pop("source_woff2_sha256", None)
            pin.update(
                sha256=sha256(data).hexdigest(),
                bytes=len(data),
                sources=[str(path.relative_to(ASSETS)) for path in (sources[name], ezra_source)],
            )
    pins_path.write_text(json.dumps(pins, indent=2) + "\n")


if __name__ == "__main__":
    main()
