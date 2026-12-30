# Rebuild Cinnangles

All five fonts use the [SIL Open Font License 1.1](../../assets/licenses/Unifont-OFL-1.1.txt).
See [the notices](../../THIRD_PARTY_NOTICES.md#cinnangles-fonts) for attribution.

## Inputs

`build_sans.py` starts a new TrueType font. It draws ASCII, Latin-1, Latin
Extended-A, Ȇ and ȇ, and Seven's other letters and punctuation from the
original grids in `letterforms_art.py` using `letterforms.py`. It converts
the remaining outlines from [GNU Unifont 16.0.04](https://unifoundry.com/pub/unifont/unifont-16.0.04/font-builds/unifont-16.0.04.otf)
after checking SHA-256 `0e3981ab552231b5a2a870f2b61741903a4bf25c23ef5aeb05fdced1b3c7af4d`.
The upstream OTF stays outside the checkout.

Sans keeps the client's 55,352 assigned BMP characters, excluding controls,
private use, surrogates and page U+0800–08FF. Ordinary space is blank.
Other space separators use a visible open box. Variation selectors have no
standalone ink. Unifont pixels occupy one 64-unit texel, with boxes and
blocks fitted edge to edge. Sans uses an 18-texel em.

## Generate and verify

Use Python 3.14 (Unicode 16.0.0). From the repository root, build into an
empty directory and compare every output with the checkout.

```sh
set -eu
work="$(mktemp -d)"
python3.14 -m venv "$work/venv"
py="$work/venv/bin/python"
"$py" -m pip install fonttools==4.66.1 numpy==2.5.3 scipy==1.18.1
mkdir "$work/fonts"
curl -fsSL https://unifoundry.com/pub/unifont/unifont-16.0.04/font-builds/unifont-16.0.04.otf \
  -o "$work/unifont.otf"
"$py" tools/fonts/build_sans.py --unifont "$work/unifont.otf" \
  --out "$work/fonts" --manifests "$work"
"$py" tools/fonts/build_faces.py --sans "$work/fonts/CinnanglesSans.ttf" \
  --out "$work/fonts" --manifests "$work" --reviewed assets/fonts ten seven five five-bold
for file in "$work"/fonts/*.ttf "$work"/*.json; do
  cmp "$file" "assets/${file#"$work"/}"
done
"$py" -m unittest discover -s tools/fonts -v
```

For intentional changes, omit `--reviewed`, inspect the differences and copy
the five TTFs and five manifests together. The comparison reads existing
fonts only for verification. All timestamps and names come from source.

The license is the unmodified `unifont-16.0.04/OFL-1.1.txt` from the
[release archive](https://unifoundry.com/pub/unifont/unifont-16.0.04/unifont-16.0.04.tar.gz)
(SHA-256 `2bd4e4679757126f48e1bf2c1be40b09aa92162bfedda4683ce5fbc70a2a5972`).
The extracted file has SHA-256 `869692af094c57fb7258c57fe26820c759319603321d0ffeb278de3651763ded`.

## Derived faces

After editing the drawings, run `python3.14 tools/fonts/letterforms.py` to
refresh the pixel cells, bearings and advances in `face_designs/`.
Ten uses a 70-unit pitch, Seven 100 and Five 140. Five Bold draws 178-unit
strokes on Five's skeletons. `design_faces.py` traces these cells and
derives whole-pixel kerning from the silhouettes. The same pairs go into
the `kern` table and the source manifests.

`build_faces.py` adapts the new Sans fallback with `face_art.py` and
`face_metrics.py`. `native_subset.py` keeps each face's Latin, Greek,
Cyrillic and symbol ranges. Sans supplies the rest at runtime.
