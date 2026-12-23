//! Session bitmap fonts: Unicode sheets and Bedrock's mapped `default8.png` cells.

use std::{
    collections::{BTreeMap, HashMap},
    io::Cursor,
    rc::Rc,
    sync::Arc,
};

use assets::emoticons::{BUILTIN_EMOTICON_PAGE, builtin_emoticon_cells};
use assets::{CellGlyph, GlyphSheet, SHEET_GRID, extract_cells, texel_size_64};
use image::{ImageFormat, ImageReader, Limits};
use resource_pack::LayeredPackView;

use client_ui::ui_runtime::presentation::SessionGlyphSheets;

mod mapping;
mod metadata;

const MAX_SHEET_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SHEET_SIDE: u32 = 4096;
const MAX_CELLS: usize = 65_536;
/// The Unicode pages of vanilla's default font, which include its built-in emoticon page.
const DEFAULT_UNICODE_PREFIX: &str = "font/glyph_";

/// The default font's cells and each named font's.
#[derive(Clone, Debug, Default)]
struct Faces {
    cells: Vec<CellGlyph>,
    named: BTreeMap<String, Vec<CellGlyph>>,
}

/// How a sheet's grid maps to characters.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum SheetKind {
    /// `default8.png`'s fixed character table.
    Default8,
    /// The Unicode page of this high byte.
    Unicode(u8),
}

/// Crops the stack's sheets, decoding each once however many faces name it. Only the cropped
/// cells are kept, never a whole decoded sheet.
struct SheetCells<'a> {
    view: &'a LayeredPackView,
    cropped: HashMap<(String, SheetKind), Option<Rc<[CellGlyph]>>>,
    /// Pixel bytes `cropped` may still retain; sheets beyond it decode again on reuse.
    budget: usize,
    /// Cropped pixel bytes one bitmap face may draw.
    face_limit: usize,
    /// Bitmap faces that lost their remaining cells to a limit.
    truncated: usize,
}

impl<'a> SheetCells<'a> {
    fn new(view: &'a LayeredPackView) -> Self {
        Self {
            view,
            cropped: HashMap::new(),
            budget: assets::MAX_FONT_SOURCE_BYTES as usize,
            face_limit: assets::MAX_FONT_SOURCE_BYTES as usize,
            truncated: 0,
        }
    }

    /// The cells of the winning valid sheet at `name`, or `None` when no layer has one.
    fn get(&mut self, name: String, kind: SheetKind) -> Option<Rc<[CellGlyph]>> {
        let key = (name, kind);
        if let Some(known) = self.cropped.get(&key) {
            return known.clone();
        }
        let cells: Option<Rc<[CellGlyph]>> = match kind {
            SheetKind::Default8 => {
                read_named_sheet(self.view, 0, &key.0).map(|sheet| default_cells(&sheet).into())
            }
            SheetKind::Unicode(high_byte) => read_named_sheet(self.view, high_byte, &key.0)
                .map(|sheet| extract_cells(&sheet).into()),
        };
        let bytes: usize = cells
            .iter()
            .flat_map(|cells| cells.iter())
            .map(|cell| cell.rgba8.len())
            .sum();
        if let Some(left) = self.budget.checked_sub(bytes) {
            self.budget = left;
            self.cropped.insert(key, cells.clone());
        }
        cells
    }
}

/// Packs every glyph sheet present in the stack, with the built-in emoticon page where no pack
/// replaces it, or `None` when the stack has no sheets.
pub(crate) fn compile_session_glyphs(view: &LayeredPackView) -> Option<Arc<SessionGlyphSheets>> {
    let Faces { cells, named } = compile_faces(view)?;
    Some(Arc::new(SessionGlyphSheets::with_named(cells, named)))
}

/// Crops the stack's sheets into the cells of each face.
fn compile_faces(view: &LayeredPackView) -> Option<Faces> {
    let sheets = &mut SheetCells::new(view);
    let cells = bitmap(sheets, Some("font/default8"), Some(DEFAULT_UNICODE_PREFIX));
    let mut named = BTreeMap::new();
    named.insert("rune".into(), bitmap(sheets, Some("font/ascii_sga"), None));
    named.insert(
        "unicode".into(),
        bitmap(sheets, None, Some(DEFAULT_UNICODE_PREFIX)),
    );
    metadata::apply(sheets, &cells, &mut named);
    if sheets.truncated > 0 {
        bevy::log::warn!(
            fonts = sheets.truncated,
            limit_bytes = sheets.face_limit,
            "server fonts lost glyphs past the per-font pixel limit"
        );
    }
    let builtin = builtin_emoticon_cells();
    let cells = match named.remove("default") {
        Some(resolved) => with_missing_emoticons(resolved, &cells, &builtin),
        None => cells,
    };
    // Without any pack sheet the UI draws the built-in emoticon page by itself.
    cells
        .iter()
        .chain(named.values().flatten())
        .any(|cell| !builtin.contains(cell))
        .then_some(Faces { cells, named })
}

/// `resolved`, a default face that font metadata declared, plus the emoticon code points it
/// lacks, as the bitmap default `bitmap` draws them: from a pack's own emoticon page when it
/// has one, otherwise from the built-in page.
fn with_missing_emoticons(
    mut resolved: Vec<CellGlyph>,
    bitmap: &[CellGlyph],
    builtin: &[CellGlyph],
) -> Vec<CellGlyph> {
    let present: std::collections::HashSet<_> =
        resolved.iter().map(|cell| cell.codepoint).collect();
    resolved.extend(
        bitmap
            .iter()
            .filter(|cell| {
                !present.contains(&cell.codepoint)
                    && builtin
                        .iter()
                        .any(|emoticon| emoticon.codepoint == cell.codepoint)
            })
            .cloned(),
    );
    resolved
}

/// Reads a named bitmap's default8 mapping and Unicode pages using one locale.
fn bitmap(
    sheets: &mut SheetCells<'_>,
    ascii: Option<&str>,
    unicode: Option<&str>,
) -> Vec<CellGlyph> {
    let mut cells = ascii
        .and_then(|path| {
            let name = format!("{}.png", path.trim_end_matches(".png"));
            sheets.get(name, SheetKind::Default8)
        })
        .map(|cells| cells.to_vec())
        .unwrap_or_default();
    let mapped: std::collections::HashSet<_> = cells.iter().map(|cell| cell.codepoint).collect();
    let mut bytes: usize = cells.iter().map(|cell| cell.rgba8.len()).sum();
    if let Some(prefix) = unicode {
        for high_byte in 0..=u8::MAX {
            let sheet = [
                format!("{prefix}{high_byte:02X}.png"),
                format!("{prefix}{high_byte:02x}.png"),
            ]
            .into_iter()
            .find_map(|name| sheets.get(name, SheetKind::Unicode(high_byte)));
            // Vanilla draws its emoticons from a built-in page that packs may replace.
            let page = sheet.or_else(|| {
                (high_byte == BUILTIN_EMOTICON_PAGE && prefix == DEFAULT_UNICODE_PREFIX)
                    .then(|| builtin_emoticon_cells().into())
            });
            if let Some(page) = page {
                for cell in page.iter() {
                    if mapped.contains(&cell.codepoint) {
                        continue;
                    }
                    let mut cell = cell.clone();
                    if cell.codepoint == ' ' {
                        blank_space(&mut cell);
                    }
                    bytes += cell.rgba8.len();
                    if cells.len() >= MAX_CELLS || bytes > sheets.face_limit {
                        sheets.truncated += 1;
                        return cells;
                    }
                    cells.push(cell);
                }
            }
        }
    }
    cells
}

/// A malformed optional sheet falls through to the next valid layer.
fn read_named_sheet(view: &LayeredPackView, high_byte: u8, name: &str) -> Option<GlyphSheet> {
    let localized = format!(
        "texts/{}/{}",
        pack_runtime::pack_language::active_language_code(),
        name
    );
    [localized.as_str(), name].into_iter().find_map(|path| {
        view.read_layers_capped(path, MAX_SHEET_SOURCE_BYTES)
            .rev()
            .find_map(|bytes| decode_sheet(high_byte, &bytes))
    })
}

/// Decodes only a valid, bounded sheet with at least one pixel per cell of its 16-by-16 grid.
fn decode_sheet(high_byte: u8, bytes: &[u8]) -> Option<GlyphSheet> {
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png)
        .into_dimensions()
        .ok()?;
    let sides = SHEET_GRID..=MAX_SHEET_SIDE;
    if !sides.contains(&width) || !sides.contains(&height) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SHEET_SIDE);
    limits.max_image_height = Some(MAX_SHEET_SIDE);
    limits.max_alloc = Some(u64::from(MAX_SHEET_SIDE) * u64::from(MAX_SHEET_SIDE) * 8);
    reader.limits(limits);
    let rgba8 = reader
        .decode()
        .ok()?
        .into_rgba8()
        .into_raw()
        .into_boxed_slice();
    Some(GlyphSheet {
        high_byte,
        width,
        height,
        rgba8,
    })
}

/// Makes `cell` vanilla's space: an advance only, whatever the sheet draws in its cell.
/// Packs derived from Unicode pages often label that cell `SP`, which vanilla never draws.
fn blank_space(cell: &mut CellGlyph) {
    cell.size = [0, 0];
    cell.rgba8 = Arc::default();
    cell.bearing = [0, 0];
    cell.draw_size_64 = [0, 0];
    // Vanilla's space is half the normalized eight-pixel cell.
    cell.advance_64 = (texel_size_64(0, 1) / 2) as i16;
}

/// The bitmap's cells use ASCII_CHAR_INDICES, not a Latin-1 byte mapping.
fn default_cells(sheet: &GlyphSheet) -> Vec<CellGlyph> {
    let cell_width = sheet.width / SHEET_GRID;
    let cell_height = sheet.height / SHEET_GRID;
    let texel = texel_size_64(0, cell_width);
    let mut cells: Vec<_> = extract_cells(sheet).into_iter().collect();
    for cell in &mut cells {
        let index = u32::from(cell.codepoint);
        cell.codepoint = char::from_u32(mapping::DEFAULT_CODEPOINTS[index as usize]).unwrap();
        if cell.codepoint == ' ' {
            blank_space(cell);
            continue;
        }
        let origin = [
            index % SHEET_GRID * cell_width,
            index / SHEET_GRID * cell_height,
        ];
        let left = (0..cell_width)
            .find(|x| {
                (0..cell_height).any(|y| {
                    let pixel = ((origin[1] + y) * sheet.width + origin[0] + x) as usize;
                    sheet.rgba8[pixel * 4 + 3] != 0
                })
            })
            .unwrap_or(0);
        cell.bearing[0] = ((left * texel + 32) / 64) as i16;
        cell.advance_64 = if cell.size == [0, 0] {
            (texel_size_64(0, 1) / 8) as i16
        } else {
            (u32::try_from(cell.advance_64).unwrap_or(0) + left * texel).min(i16::MAX as u32) as i16
        };
    }
    cells
}

#[cfg(test)]
mod tests;
