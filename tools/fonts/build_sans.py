#!/usr/bin/env python3
"""Build Cinnangles Sans from original pixel art and a hash-checked Unifont OTF."""

import argparse
import hashlib
import json
import unicodedata
from io import BytesIO
from pathlib import Path

import numpy as np
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.reverseContourPen import ReverseContourPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont, newTable

import build_faces as faces
import design_faces
import letterforms
import letterforms_art

UNIFONT_URL = "https://unifoundry.com/pub/unifont/unifont-16.0.04/font-builds/unifont-16.0.04.otf"
UNIFONT_SHA256 = "0e3981ab552231b5a2a870f2b61741903a4bf25c23ef5aeb05fdced1b3c7af4d"
SANS = dict(family="Cinnangles Sans", style="Regular", file="CinnanglesSans.ttf",
            ps="CinnanglesSans-Regular", full="Cinnangles Sans Regular")
T = faces.T
DESCENT = 2 * T
EM = faces.CAP + 2 * DESCENT
STAMP = 3850070400  # 2026-01-01 in seconds since 1904.


def repertoire():
    """Keep the client's assigned BMP pages, excluding controls, private use and page 08."""
    return [cp for cp in range(0x10000)
            if cp >> 8 != 0x08 and unicodedata.category(chr(cp)) not in {"Cc", "Cn", "Co", "Cs"}]


def original(ch):
    """Fit Seven's cells to Sans's cap and baseline with one texel on either side."""
    if ch in letterforms_art.SANS:
        top, rows = letterforms_art.SANS[ch]
        ink = faces.pixel_rows(rows)
        return faces.glyph_from_bitmap(faces.placed(ink, top, left=1)), (ink.shape[1] + 2) * T
    bm = letterforms.glyph("seven", "-" if ch == "\u00ad" else ch).trimmed()
    width = min(bm.width * faces.DESIGN, EM // T - 2)
    top = min(bm.top * faces.DESIGN, faces.CAP // T)
    ink = faces.fit_drawing(bm.cells, width, top - bm.bottom * faces.DESIGN)
    # Cut opposite corners of long terminals, keeping isolated dots square.
    if len(ink) >= 2 and width >= 2:
        for edge in (ink, ink[::-1, ::-1]):
            x = np.flatnonzero(edge[0])[0]
            long_stem = len(edge) > 2 and edge[2, x]
            long_bar = x + 2 < width and edge[0, x + 2]
            if (long_stem or long_bar) and edge[:2, x:x + 2].all():
                edge[0, x] = False
    return faces.glyph_from_bitmap(faces.placed(ink, top, left=1)), (width + 2) * T


def fallback(source, cp):
    """Convert Unifont's four-unit pixels to Sans texels and reverse CFF winding."""
    tile = faces.TILES[0] <= cp <= faces.TILES[1]
    pen = TTGlyphPen(None)
    scale = T // 4
    source.draw(TransformPen(ReverseContourPen(pen), (scale, 0, 0, scale, 0, 0)))
    glyph = pen.glyph()
    glyph.recalcBounds(None)
    if tile:
        # Fit boxes and block fractions to a full cap-wide cell, with no side bearings.
        for i, (x, y) in enumerate(glyph.coordinates):
            glyph.coordinates[i] = (round(x * faces.CAP / (source.width * scale * T)) * T, y)
        glyph.recalcBounds(None)
        return glyph, faces.CAP
    if not source.width or not glyph.numberOfContours:
        return glyph, source.width * scale
    width = glyph.xMax - glyph.xMin
    glyph.coordinates.translate((T - glyph.xMin, 0))
    glyph.recalcBounds(None)
    return glyph, width + 2 * T


def build(unifont, out, manifests):
    """Create a new TrueType font without reading any previous Cinnangles binaries."""
    data = unifont.read_bytes()
    if hashlib.sha256(data).hexdigest() != UNIFONT_SHA256:
        raise ValueError(f"expected {UNIFONT_URL} with SHA-256 {UNIFONT_SHA256}")
    upstream = TTFont(BytesIO(data))
    sources = upstream.getGlyphSet()
    mapping = upstream.getBestCmap()
    authored = set(map(int, design_faces.read_design("seven")["glyphs"]))
    authored.update(range(0xA1, 0x180))
    authored.update(map(ord, "Ȇȇ"))
    cmap = {cp: f"uni{cp:04X}" for cp in repertoire()}
    glyphs, metrics = {}, {}
    for cp, name in cmap.items():
        if cp == 0x20:
            glyph, advance = TTGlyphPen(None).glyph(), 8 * T
        elif unicodedata.category(chr(cp)) == "Zs":
            # The atlas distinguishes non-ASCII separator cells from blank space.
            glyph, advance = original("␣")
        elif cp in authored:
            glyph, advance = original(chr(cp))
        elif 0xFE00 <= cp <= 0xFE0F:
            # Standard variation selectors have no standalone ink or advance.
            glyph, advance = TTGlyphPen(None).glyph(), 0
        else:
            glyph, advance = fallback(sources[mapping[cp]], cp)
        glyphs[name] = glyph
        metrics[name] = (advance, getattr(glyph, "xMin", 0))

    glyphs[".notdef"] = glyphs[cmap[0xFFFD]]
    metrics[".notdef"] = metrics[cmap[0xFFFD]]
    fb = FontBuilder(EM)
    fb.setupGlyphOrder([".notdef", *cmap.values()])
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyphs, calcGlyphBounds=False)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=faces.CAP, descent=-DESCENT, lineGap=DESCENT)
    fb.setupOS2(version=4, achVendID="NONE", fsSelection=0xC0, fsType=0, sTypoAscender=faces.CAP,
                sTypoDescender=-DESCENT, sTypoLineGap=DESCENT, usWinAscent=faces.CAP,
                usWinDescent=DESCENT, sxHeight=10 * T, sCapHeight=faces.CAP)
    fb.setupPost(keepGlyphNames=False, underlinePosition=-DESCENT, underlineThickness=DESCENT)
    fb.setupNameTable({})
    faces.set_names(fb.font, SANS)
    fb.font["head"].created = fb.font["head"].modified = STAMP
    fb.font["gasp"] = newTable("gasp")
    fb.font["gasp"].gaspRange = {0xFFFF: 10}
    path = out / SANS["file"]
    fb.save(path)
    data = path.read_bytes()
    doc = dict(schema=1, family=SANS["family"], style=SANS["style"], font_file=path.name,
               font_size_bytes=len(data), font_sha256=hashlib.sha256(data).hexdigest(),
               license_file="Unifont-OFL-1.1.txt",
               glyph_source=dict(url=UNIFONT_URL, sha256=UNIFONT_SHA256))
    (manifests / "cinnangles-sans-source.json").write_text(json.dumps(doc, indent=2) + "\n")
    print(f"{path}: {len(cmap)} codepoints, {len(data)} bytes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--unifont", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--manifests", type=Path, required=True)
    args = parser.parse_args()
    if unicodedata.unidata_version != "16.0.0":
        parser.error("regeneration requires Unicode 16.0.0 (Python 3.14)")
    build(args.unifont, args.out, args.manifests)
