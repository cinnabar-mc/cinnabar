"""Check shipped faces against their committed pixel designs and spacing."""
import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from fontTools.ttLib import TTFont

import build_faces as build
import build_sans
import design_faces as design
import native_subset

ROOT = Path(__file__).resolve().parents[2]


class FaceTests(unittest.TestCase):
    """Verify the generated assets' coverage, grid dimensions and pair spacing."""

    @classmethod
    def setUpClass(cls):
        """Open the shipped faces and their pinned fallback once."""
        cls.source = TTFont(ROOT / 'assets/fonts/CinnanglesSans.ttf')
        cls.faces = {face: TTFont(ROOT / 'assets/fonts' / cfg['file'])
                     for face, cfg in {**build.FACES, 'seven': build.SEVEN}.items()}

    @classmethod
    def tearDownClass(cls):
        """Release the font files."""
        cls.source.close()
        for font in cls.faces.values():
            font.close()

    def test_unpinned_input_cannot_create_a_font(self):
        """A substituted download must fail before writing either output."""
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            with self.assertRaisesRegex(ValueError, build_sans.UNIFONT_SHA256):
                build_sans.build(ROOT / "assets/fonts/CinnanglesSans.ttf", out, out)
            self.assertEqual(list(out.iterdir()), [])

    def test_shipped_sources_and_notices(self):
        """The carrier manifests and both name encodings identify the shipped fonts."""
        assets = ROOT / "assets"
        sans = json.loads((assets / "cinnangles-sans-source.json").read_text())
        self.assertEqual(sans["glyph_source"], dict(url=build_sans.UNIFONT_URL,
                                                    sha256=build_sans.UNIFONT_SHA256))
        license_file = assets / "licenses" / sans["license_file"]
        self.assertEqual(hashlib.sha256(license_file.read_bytes()).hexdigest(),
                         "869692af094c57fb7258c57fe26820c759319603321d0ffeb278de3651763ded")
        for face, font in {"sans": self.source, **self.faces}.items():
            doc = json.loads((assets / f"cinnangles-{face}-source.json").read_text())
            data = (assets / "fonts" / doc["font_file"]).read_bytes()
            with self.subTest(face=face):
                self.assertEqual(doc["font_size_bytes"], len(data))
                self.assertEqual(doc["font_sha256"], hashlib.sha256(data).hexdigest())
                if face != "sans":
                    self.assertEqual(doc["glyph_source"]["font_sha256"], sans["font_sha256"])
                self.assertEqual(font["OS/2"].fsType, 0)
                for platform in [(1, 0, 0), (3, 1, 0x409)]:
                    for key, expected in [(0, build.COPYRIGHT), (1, doc["family"]),
                                          (2, doc["style"]), (13, build.LICENSE)]:
                        self.assertEqual(font["name"].getName(key, *platform).toUnicode(), expected)

    def test_sans_drawings_and_atlas_metrics(self):
        """Sans uses the authored Latin grids and the character advances the atlas expects."""
        font = self.source
        cmap = font.getBestCmap()
        self.assertEqual(font["head"].unitsPerEm, 1152)
        hhea = font["hhea"]
        self.assertEqual((hhea.ascent, hhea.descent, hhea.lineGap), (896, -128, 128))
        for ch, texels in [("W", 12), ("i", 4), (" ", 8)]:
            self.assertEqual(font["hmtx"][cmap[ord(ch)]][0], texels * build.T)
        for ch in "世한אش\u00a0\u2002\ufffd":
            self.assertGreater(font["glyf"][cmap[ord(ch)]].numberOfContours, 0)
        for cp in [*range(33, 127), *range(161, 384), 0x206, 0x207]:
            with self.subTest(ch=chr(cp)):
                glyph, advance = build_sans.original(chr(cp))
                actual = font["glyf"][cmap[cp]]
                self.assertEqual(actual.coordinates, glyph.coordinates)
                self.assertEqual(actual.endPtsOfContours, glyph.endPtsOfContours)
                self.assertEqual(font["hmtx"][cmap[cp]], (advance, glyph.xMin))

    def test_face_and_sans_cover_every_scalar(self):
        """Each face maps exactly the Sans scalars in its native ranges; Sans draws the rest."""
        sans = self.source.getBestCmap().keys()
        for face, font in self.faces.items():
            with self.subTest(face=face):
                self.assertEqual(set(font.getBestCmap()), {cp for cp in sans if native_subset.native(cp)})
                self.assertEqual(len(set(font.getBestCmap()) | set(sans)), 55352)
                self.assertEqual(font['head'].unitsPerEm, design.UNITS_PER_EM)

    def test_pixel_dimensions_and_advances_are_shipped(self):
        """Generated ink boxes and pen widths retain the declared pixel measurements."""
        for face, font in self.faces.items():
            cmap = font.getBestCmap()
            for cp, record in design.read_design(face)['glyphs'].items():
                cp = int(cp)
                if cp not in cmap:
                    continue
                glyph = font['glyf'][cmap[cp]]
                with self.subTest(face=face, cp=cp):
                    self.assertEqual(font['hmtx'][cmap[cp]], (record['advance'], record['x']))
                    if record['rows']:
                        self.assertEqual((glyph.xMin, glyph.yMin, glyph.xMax, glyph.yMax),
                                         (record['x'], record['y'], record['x'] + sum(record['columns']),
                                          record['y'] + sum(record['heights'])))
                        self.assertTrue(all(len(row) == len(record['columns']) for row in record['rows']))
                        self.assertEqual(len(record['heights']), len(record['rows']))
                    else:
                        self.assertEqual(glyph.numberOfContours, 0)

    def test_fallback_drawings_retain_their_pixel_pitch(self):
        """Unreplaced fallback edges remain on the scaled Sans grid."""
        pitch = build.T * design.UNITS_PER_EM // build.UPEM
        for face, font in self.faces.items():
            native = {int(cp) for cp in design.read_design(face)['glyphs']}
            names = {name for cp, name in font.getBestCmap().items() if cp not in native}
            for name in names:
                glyph = font['glyf'][name]
                if glyph.numberOfContours > 0:
                    with self.subTest(face=face, glyph=name):
                        self.assertTrue(all(x % pitch == y % pitch == 0 for x, y in glyph.coordinates))

    def test_generated_kerning_matches_spacing_sources(self):
        """The shipped kern table is exactly the pairs generated from the design silhouettes."""
        for face, font in self.faces.items():
            cmap = font.getBestCmap()
            pairs = font['kern'].kernTables[0].kernTable
            expected = {(cmap[left], cmap[right]): value
                        for left, right, value in design.kerning(face)
                        if left in cmap and right in cmap}
            self.assertEqual(pairs, expected)

    def test_kerning_closes_open_pairs_only(self):
        """Overhanging pairs tighten by whole pixels; closed and cross-script pairs stay unkerned."""
        pairs = {(chr(left), chr(right)): value for left, right, value in design.kerning('seven')}
        self.assertEqual(pairs[('T', '.')], -100)
        self.assertEqual(pairs[('L', 'T')], -200)
        for pair in [('H', 'H'), ('o', 'o'), ('A', 'Б'), ('.', ',')]:
            self.assertNotIn(pair, pairs)
        self.assertTrue(all(value % 100 == 0 and -200 <= value < 0 for value in pairs.values()))

    def test_line_metrics_match_declared_faces(self):
        """Line boxes and x-height stay independent of atlas pitch."""
        for face, font in self.faces.items():
            source = design.read_design(face)
            self.assertEqual((font['hhea'].ascent, font['hhea'].descent, font['hhea'].lineGap),
                             (source['ascent'], source['descent'], 0))
            self.assertEqual(font['OS/2'].sxHeight, source['x_height'])

    def test_seven_descenders_and_x_height(self):
        """Body letters retain their five-cell x-height and one-cell descenders."""
        font = self.faces['seven']
        cmap = font.getBestCmap()
        for ch in 'acegmnoqprsuvwxyz':
            self.assertEqual(font['glyf'][cmap[ord(ch)]].yMax, 500, ch)
        for ch in 'gjpqy':
            self.assertEqual(font['glyf'][cmap[ord(ch)]].yMin, -100, ch)


if __name__ == '__main__':
    unittest.main()
