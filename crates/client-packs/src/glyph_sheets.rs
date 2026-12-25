//! Session bitmap fonts: Unicode sheets and Bedrock's mapped `default8.png` cells.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    io::Cursor,
    ops::RangeInclusive,
    sync::Arc,
};

use assets::emoticons::{BUILTIN_EMOTICON_PAGE, builtin_emoticon_cells};
use assets::{CellGlyph, GlyphSheet, SHEET_GRID, extract_cells, texel_size_64};
use image::{ImageFormat, ImageReader, Limits};
use resource_pack::LayeredPackView;

use client_ui::ui_runtime::presentation::{GlyphPublication, SessionGlyphSheets};

mod mapping;
mod metadata;

const MAX_SHEET_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SHEET_SIDE: u32 = 4096;
const MAX_CELLS: usize = 65_536;
/// Where packs keep fonts, at the root and under each language's `texts/<lang>/`.
const FONT_DIRECTORY: &str = "font/";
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
struct SheetCells {
    view: LayeredPackView,
    /// The language whose sheets win, fixed when the compile starts.
    language: String,
    cropped: HashMap<(String, SheetKind), Option<Arc<[CellGlyph]>>>,
    /// Pixel bytes `cropped` may still retain; sheets beyond it decode again on reuse.
    budget: usize,
    /// Cropped pixel bytes one bitmap face may draw.
    face_limit: usize,
    /// Bitmap faces that lost their remaining cells to a limit.
    truncated: usize,
}

impl SheetCells {
    fn new(view: LayeredPackView, language: String) -> Self {
        Self {
            view,
            language,
            cropped: HashMap::new(),
            budget: assets::MAX_FONT_SOURCE_BYTES as usize,
            face_limit: assets::MAX_FONT_SOURCE_BYTES as usize,
            truncated: 0,
        }
    }

    /// The cells of the winning valid sheet at `name`, or `None` when no layer has one.
    fn get(&mut self, name: String, kind: SheetKind) -> Option<Arc<[CellGlyph]>> {
        let key = (name, kind);
        if let Some(known) = self.cropped.get(&key) {
            return known.clone();
        }
        let cells: Option<Arc<[CellGlyph]>> = match kind {
            SheetKind::Default8 => self
                .read(0, &key.0)
                .map(|sheet| default_cells(&sheet).into()),
            SheetKind::Unicode(high_byte) => self
                .read(high_byte, &key.0)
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

    /// A malformed optional sheet falls through to the next valid layer.
    fn read(&self, high_byte: u8, name: &str) -> Option<GlyphSheet> {
        let localized = localized(&self.language, name);
        [localized.as_str(), name].into_iter().find_map(|path| {
            self.view
                .read_layers_capped(path, MAX_SHEET_SOURCE_BYTES)
                .rev()
                .find_map(|bytes| decode_sheet(high_byte, &bytes))
        })
    }
}

/// The copy of font file `path` that `language` prefers.
fn localized(language: &str, path: &str) -> String {
    format!("texts/{language}/{path}")
}

/// Starts packing every glyph sheet present in the stack, with the built-in emoticon page where
/// no pack replaces it, and returns the pending set at once. `None` when no layer ships fonts.
pub fn compile_session_glyphs(view: &LayeredPackView) -> Option<Arc<SessionGlyphSheets>> {
    let faces = FaceCompile::plan(view)?;
    let (sheets, publication) = SessionGlyphSheets::pending();
    let mut job = GlyphJob {
        faces,
        publication: Some(publication),
    };
    // A thread of its own: a rayon job queued here could be stolen by the join's own waits.
    #[cfg(not(target_arch = "wasm32"))]
    {
        #[cfg(test)]
        let stack = view.stack().fingerprint().clone();
        let spawned = std::thread::Builder::new()
            .name("server-glyphs".into())
            .spawn(move || {
                #[cfg(test)]
                gate::wait(&stack);
                let _zone = bevy::log::info_span!("pack.glyphs.decode").entered();
                while !job.step() {}
            });
        if let Err(error) = spawned {
            bevy::log::warn!(%error, "server glyph decode could not start");
        }
    }
    #[cfg(target_arch = "wasm32")]
    client_runtime::pack_jobs::glyphs(move || job.step());
    Some(sheets)
}

/// Decodes and packs `view`'s fonts on the calling thread.
#[cfg(any(test, feature = "test-support"))]
pub fn decode_now(view: &LayeredPackView) -> Option<Arc<SessionGlyphSheets>> {
    let faces = FaceCompile::plan(view)?;
    let (sheets, publication) = SessionGlyphSheets::pending();
    let mut job = GlyphJob {
        faces,
        publication: Some(publication),
    };
    while !job.step() {}
    Some(sheets)
}

/// The detached decode of one pending set.
struct GlyphJob {
    faces: FaceCompile,
    /// Taken when the set is published; dropping the job before then publishes the built-in set.
    publication: Option<GlyphPublication>,
}

impl GlyphJob {
    /// Decodes at most one sheet or outline font; true once published or no longer wanted.
    fn step(&mut self) -> bool {
        if self
            .publication
            .as_ref()
            .is_none_or(GlyphPublication::abandoned)
        {
            return true;
        }
        if !self.faces.step() {
            return false;
        }
        if let Some(publication) = self.publication.take() {
            match self.faces.finish() {
                Some(Faces { cells, named }) => publication.publish(cells, named),
                None => publication.publish_builtin(),
            }
        }
        true
    }
}

/// Where a compiled face goes.
enum FaceName {
    Default,
    BuiltIn(&'static str),
    /// Declared by the pack's font metadata, within its shared pixel budget.
    Declared(String),
}

/// The files a face draws from.
enum FaceSource {
    Bitmap(BitmapFace),
    Outline { path: String, size: f32 },
}

/// Crops a stack's sheets into the cells of each face, one sheet or outline font per step.
struct FaceCompile {
    sheets: SheetCells,
    metadata: Option<serde_json::Value>,
    /// Faces still to build, in the order their pixels are charged.
    faces: VecDeque<(FaceName, FaceSource)>,
    built: Faces,
    /// Pixel bytes that declared fonts and aliases may still store.
    declared_budget: usize,
}

impl FaceCompile {
    /// Plans every face of the active language and records on `view` each file they may read, as
    /// the reads themselves happen after the compile returns. `None` when no layer ships fonts.
    fn plan(view: &LayeredPackView) -> Option<Self> {
        let language = pack_runtime::pack_language::active_language_code();
        let directories = [
            FONT_DIRECTORY.to_owned(),
            localized(&language, FONT_DIRECTORY),
        ];
        for directory in &directories {
            view.track_contents(directory);
        }
        let packs = view.stack().packs();
        if !packs.iter().any(|pack| {
            directories
                .iter()
                .any(|directory| !pack.files_under_any_case(directory).is_empty())
        }) {
            return None;
        }
        let reads = LayeredPackView::new(view.shared_stack());
        let metadata = metadata::read(&reads);
        let mut faces = VecDeque::from([
            (
                FaceName::Default,
                FaceSource::bitmap(Some("font/default8"), Some(DEFAULT_UNICODE_PREFIX)),
            ),
            (
                FaceName::BuiltIn("rune"),
                FaceSource::bitmap(Some("font/ascii_sga"), None),
            ),
            (
                FaceName::BuiltIn("unicode"),
                FaceSource::bitmap(None, Some(DEFAULT_UNICODE_PREFIX)),
            ),
        ]);
        faces.extend(metadata.iter().flat_map(metadata::declared_faces));
        for path in faces.iter().flat_map(|(_, source)| source.paths()) {
            if !path.starts_with(FONT_DIRECTORY) {
                view.track_contents(path);
                view.track_contents(&localized(&language, path));
            }
        }
        Some(Self {
            sheets: SheetCells::new(reads, language),
            metadata,
            faces,
            built: Faces::default(),
            declared_budget: assets::MAX_FONT_SOURCE_BYTES as usize,
        })
    }

    /// Reads at most one sheet or outline font; true once every face is built.
    fn step(&mut self) -> bool {
        let Some((_, source)) = self.faces.front_mut() else {
            return true;
        };
        let cells = match source {
            FaceSource::Bitmap(face) => {
                if !face.step(&mut self.sheets) {
                    return false;
                }
                std::mem::take(&mut face.cells)
            }
            FaceSource::Outline { path, size } => {
                metadata::outline(&self.sheets.view, path, *size).unwrap_or_default()
            }
        };
        let named = &mut self.built.named;
        match self.faces.pop_front() {
            Some((FaceName::Default, _)) => self.built.cells = cells,
            Some((FaceName::BuiltIn(name), _)) => {
                named.insert(name.into(), cells);
            }
            Some((FaceName::Declared(name), _))
                if metadata::admit(&cells, &mut self.declared_budget) =>
            {
                named.insert(name, cells);
            }
            Some((FaceName::Declared(_), _)) | None => {}
        }
        false
    }

    /// Resolves aliases over the built faces; `None` when the packs drew nothing of their own.
    fn finish(&mut self) -> Option<Faces> {
        let Faces { cells, mut named } = std::mem::take(&mut self.built);
        if let Some(root) = &self.metadata {
            metadata::apply_aliases(
                root,
                &self.sheets.language,
                &cells,
                &mut named,
                &mut self.declared_budget,
            );
        }
        if self.sheets.truncated > 0 {
            bevy::log::warn!(
                fonts = self.sheets.truncated,
                limit_bytes = self.sheets.face_limit,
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
}

impl FaceSource {
    /// A bitmap face over a `default8` mapped sheet and the Unicode pages under a prefix.
    fn bitmap(ascii: Option<&str>, unicode: Option<&str>) -> Self {
        Self::Bitmap(BitmapFace::new(ascii, unicode))
    }

    /// The files, or prefixes of files, this face may read before localization.
    fn paths(&self) -> impl Iterator<Item = &str> {
        let paths = match self {
            Self::Bitmap(face) => [face.ascii.as_deref(), face.unicode.as_deref()],
            Self::Outline { path, .. } => [Some(path.as_str()), None],
        };
        paths.into_iter().flatten()
    }
}

/// A named bitmap font part way through its `default8` mapping and Unicode pages.
struct BitmapFace {
    /// The mapped sheet, until it is read.
    ascii: Option<String>,
    unicode: Option<String>,
    /// Unicode pages not looked up yet.
    pages: RangeInclusive<u8>,
    cells: Vec<CellGlyph>,
    /// Characters the mapped sheet draws, which the Unicode pages leave alone.
    mapped: HashSet<char>,
    /// Pixel bytes of `cells`.
    bytes: usize,
}

impl BitmapFace {
    fn new(ascii: Option<&str>, unicode: Option<&str>) -> Self {
        Self {
            ascii: ascii.map(|path| format!("{}.png", path.trim_end_matches(".png"))),
            unicode: unicode.map(str::to_owned),
            pages: 0..=u8::MAX,
            cells: Vec::new(),
            mapped: HashSet::new(),
            bytes: 0,
        }
    }

    /// Adds the next sheet any layer has; true once the face is complete.
    fn step(&mut self, sheets: &mut SheetCells) -> bool {
        if let Some(name) = self.ascii.take() {
            if let Some(cells) = sheets.get(name, SheetKind::Default8) {
                self.cells = cells.to_vec();
                self.mapped = cells.iter().map(|cell| cell.codepoint).collect();
                self.bytes = cells.iter().map(|cell| cell.rgba8.len()).sum();
            }
            return self.unicode.is_none();
        }
        let Some(prefix) = &self.unicode else {
            return true;
        };
        for high_byte in self.pages.by_ref() {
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
            let Some(page) = page else { continue };
            for cell in page.iter() {
                if self.mapped.contains(&cell.codepoint) {
                    continue;
                }
                let mut cell = cell.clone();
                if cell.codepoint == ' ' {
                    blank_space(&mut cell);
                }
                self.bytes += cell.rgba8.len();
                if self.cells.len() >= MAX_CELLS || self.bytes > sheets.face_limit {
                    sheets.truncated += 1;
                    return true;
                }
                self.cells.push(cell);
            }
            return false;
        }
        true
    }
}

/// `resolved`, a default face that font metadata declared, plus the emoticon code points it
/// lacks, as the bitmap default `bitmap` draws them: from a pack's own emoticon page when it
/// has one, otherwise from the built-in page.
fn with_missing_emoticons(
    mut resolved: Vec<CellGlyph>,
    bitmap: &[CellGlyph],
    builtin: &[CellGlyph],
) -> Vec<CellGlyph> {
    let present: HashSet<_> = resolved.iter().map(|cell| cell.codepoint).collect();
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
pub(super) use tests::gate;

#[cfg(test)]
mod tests;
