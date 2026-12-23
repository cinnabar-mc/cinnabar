//! Server glyph sheets (`font/glyph_XX.png`), packed into the trailing dynamic pages and
//! layered over the base font for every overridden code point.

use std::sync::Arc;

use assets::{CellGlyph, pack_cells};
use render_model::UiTexturePage;

use super::{UiPresentationRuntime, dynamic_textures};
use ui_engine::pages::FIRST_GLYPH_PAGE;

#[cfg(test)]
mod tests;

use render_model::UI_SESSION_GLYPH_PAGE_SIDE as PAGE_SIDE;

/// The session's glyph cells, cropped from the winning sheets.
#[derive(Debug)]
pub struct SessionGlyphSheets {
    cells: Vec<CellGlyph>,
    named: std::collections::BTreeMap<String, Vec<CellGlyph>>,
    prepared: std::sync::OnceLock<PreparedGlyphs>,
}

#[derive(Debug)]
struct PreparedGlyphs {
    pages: Vec<UiTexturePage>,
    glyphs: Vec<assets::SheetGlyph>,
    named: std::collections::BTreeMap<String, Vec<assets::SheetGlyph>>,
}

impl Default for SessionGlyphSheets {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl SessionGlyphSheets {
    /// Prepares an immutable default font source without named overrides.
    pub fn new(cells: Vec<CellGlyph>) -> Self {
        Self::with_named(cells, Default::default())
    }

    /// The built-in emoticon glyphs alone, for sessions whose packs carry no glyph sheets.
    pub fn builtin() -> &'static Arc<Self> {
        static BUILTIN: std::sync::LazyLock<Arc<SessionGlyphSheets>> =
            std::sync::LazyLock::new(|| {
                Arc::new(SessionGlyphSheets::new(
                    assets::emoticons::builtin_emoticon_cells(),
                ))
            });
        &BUILTIN
    }

    /// Returns the immutable source cells used to prepare this font.
    pub fn cells(&self) -> &[CellGlyph] {
        &self.cells
    }

    /// Returns the immutable named sources packed alongside the default cells.
    pub fn named(&self) -> &std::collections::BTreeMap<String, Vec<CellGlyph>> {
        &self.named
    }

    /// Keeps named fonts in the same bounded atlas allocation as the default font.
    pub fn with_named(
        cells: Vec<CellGlyph>,
        named: std::collections::BTreeMap<String, Vec<CellGlyph>>,
    ) -> Self {
        let sheets = Self {
            cells,
            named,
            prepared: Default::default(),
        };
        let _ = sheets.prepared();
        sheets
    }

    /// Keeps relative atlas pages reusable independently of the carrier page offset.
    fn prepared(&self) -> &PreparedGlyphs {
        self.prepared.get_or_init(|| {
            let mut atlas = pack_cells(&self.cells, 0, PAGE_SIDE, ui_engine::pages::GLYPH_PAGES);
            let mut named = std::collections::BTreeMap::new();
            for (name, cells) in &self.named {
                let defaults: std::collections::BTreeMap<_, _> = self
                    .cells
                    .iter()
                    .map(|cell| (cell.codepoint, cell))
                    .collect();
                let metrics: std::collections::BTreeMap<_, _> = atlas
                    .glyphs
                    .iter()
                    .map(|glyph| (glyph.metrics.codepoint, *glyph))
                    .collect();
                let (shared, unique): (Vec<_>, Vec<_>) = cells.iter().partition(|cell| {
                    defaults
                        .get(&cell.codepoint)
                        .is_some_and(|default| *default == *cell)
                });
                let unique: Vec<_> = unique.into_iter().cloned().collect();
                let mut next = pack_cells(
                    &unique,
                    atlas.pages.len() as u16,
                    PAGE_SIDE,
                    ui_engine::pages::GLYPH_PAGES.saturating_sub(atlas.pages.len()),
                );
                next.glyphs.extend(
                    shared
                        .into_iter()
                        .filter_map(|cell| metrics.get(&cell.codepoint).copied()),
                );
                atlas.pages.extend(next.pages);
                named.insert(name.clone(), next.glyphs);
            }
            PreparedGlyphs {
                glyphs: atlas.glyphs,
                named,
                pages: atlas
                    .pages
                    .into_iter()
                    .filter_map(|pixels| UiTexturePage::owned([PAGE_SIDE; 2], pixels.into()).ok())
                    .collect(),
            }
        })
    }
}

/// The packed pages for the sheets last seen on the UI runtime.
#[derive(Default)]
pub(super) struct SessionGlyphPages {
    source: Option<Arc<SessionGlyphSheets>>,
    pub(super) pages: Vec<UiTexturePage>,
}

/// Repacks the atlas and swaps the layout font when the runtime's sheet set changes identity.
pub(super) fn observe(
    runtime: &mut UiPresentationRuntime,
    sheets: Option<&Arc<SessionGlyphSheets>>,
) -> bool {
    let unchanged = match (&runtime.session_glyphs.source, sheets) {
        (Some(current), Some(next)) => Arc::ptr_eq(current, next),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return false;
    }
    let prepared = sheets.map(|sheets| sheets.prepared());
    let pages = prepared
        .map(|atlas| atlas.pages.clone())
        .unwrap_or_default();
    runtime.session_glyphs = SessionGlyphPages {
        source: sheets.cloned(),
        pages,
    };
    runtime.font = font(runtime);
    runtime.nametag_atlas.reset();
    dynamic_textures::rebuild(runtime);
    true
}

/// Reconstructs current server fonts and the private alias without moving atlas ownership.
pub(super) fn font(runtime: &UiPresentationRuntime) -> Arc<assets::RuntimeFontCatalog> {
    let first_page = runtime.textures.dynamic_start() + FIRST_GLYPH_PAGE;
    let prepared = runtime.session_glyphs.source.as_ref();
    let shifted = |glyphs: &[assets::SheetGlyph]| {
        glyphs
            .iter()
            .map(|glyph| {
                let mut glyph = *glyph;
                glyph.metrics.page += first_page as u16;
                glyph
            })
            .collect::<Vec<_>>()
    };
    let font = prepared.map_or_else(
        || runtime.base_font.clone(),
        |source| {
            let atlas = source.prepared();
            let mut glyphs = shifted(&atlas.glyphs);
            let default = runtime.base_font.with_glyphs(&glyphs, |_| true);
            let holes = drop_holes(source.cells(), &mut glyphs);
            let default = default.with_uncounted(holes);
            // A pack face owns only its glyphs, so a label it cannot draw is told apart from one
            // the base font completes. Holes fall through to the base font.
            let blank = runtime
                .base_font
                .subset(|character| character == char::REPLACEMENT_CHARACTER);
            let mut named: std::collections::BTreeMap<_, _> = atlas
                .named
                .iter()
                .map(|(name, glyphs)| {
                    let mut glyphs = shifted(glyphs);
                    drop_holes(&source.named()[name], &mut glyphs);
                    let face = blank
                        .with_glyphs(&glyphs, |_| true)
                        .with_first_fallback(&|_| Some(Arc::clone(&runtime.base_font)));
                    (name.clone(), face)
                })
                .collect();
            // Immutable carrier aliases keep their own pages across server glyph updates.
            named.extend(runtime.base_font.named_fonts().clone());
            // Named faces borrow these glyphs, so a label that needs one moves to its backup face.
            let borrowed = glyphs.iter().map(|glyph| glyph.metrics.codepoint).collect();
            let sheets = Arc::new(
                runtime
                    .base_font
                    .subset(|_| false)
                    .with_glyphs(&glyphs, |_| true)
                    .with_uncounted(borrowed),
            );
            if !sheets.glyphs().is_empty() {
                for face in named.values_mut() {
                    *face = face.with_first_fallback(&|face| sheet_fallback(&sheets, face));
                }
            }
            Arc::new(default.with_named_fonts(named))
        },
    );
    if let Some(private) = &runtime.mod_panel_font {
        let mut named = font.named_fonts().clone();
        named.insert(ui::mod_panel::FONT_NAME.into(), private.alias.clone());
        Arc::new((*font).clone().with_named_fonts(named))
    } else {
        font
    }
}

/// Removes from `glyphs` the blank bitmap `cells` that draw nothing, returning their characters.
/// Spaces stay, as does an outline font's blank glyph, which may intentionally provide only spacing.
fn drop_holes(
    cells: &[CellGlyph],
    glyphs: &mut Vec<assets::SheetGlyph>,
) -> std::collections::BTreeSet<char> {
    let authored: std::collections::BTreeSet<_> = cells
        .iter()
        .filter(|cell| cell.authored && cell.draw_size_64.contains(&0))
        .map(|cell| cell.codepoint)
        .collect();
    let mut holes = std::collections::BTreeSet::new();
    glyphs.retain_mut(|glyph| {
        let ch = glyph.metrics.codepoint;
        if !glyph.draw_size_64.contains(&0) || authored.contains(&ch) {
            return true;
        }
        if ch == '\u{3000}' {
            glyph.metrics.advance_64 = assets::texel_size_64(0, 1) as i16;
            return true;
        }
        let spacing = ch.is_whitespace() && glyph.metrics.advance_64 > 0;
        if !spacing {
            holes.insert(ch);
        }
        spacing
    });
    holes
}

/// The session's sheet glyphs as the first fallback of named `face`, so server text icons and
/// pack-drawn characters the face lacks draw at the size they have in the default font, ahead
/// of the face's shipped fallback.
fn sheet_fallback(
    sheets: &Arc<assets::RuntimeFontCatalog>,
    face: &assets::RuntimeFontCatalog,
) -> Option<Arc<assets::RuntimeFontCatalog>> {
    let Some(metrics) = face.line_metrics() else {
        // Faces without em metrics already measure in default-font texels.
        return Some(Arc::clone(sheets));
    };
    let metrics = ui_engine::engine::text_paint::default_texel_fallback_metrics(metrics)?;
    (**sheets)
        .clone()
        .with_line_metrics(metrics)
        .ok()
        .map(Arc::new)
}

impl SessionGlyphPages {
    /// Texels of UI page `page` when it is one of these glyph pages.
    pub(super) fn page(
        &self,
        runtime_dynamic_start: usize,
        page: usize,
    ) -> Option<super::nametag_atlas::GlyphPage<'_>> {
        let page = self
            .pages
            .get(page.checked_sub(runtime_dynamic_start + FIRST_GLYPH_PAGE)?)?;
        Some(super::nametag_atlas::GlyphPage {
            width: PAGE_SIDE,
            height: PAGE_SIDE,
            pixels: super::nametag_atlas::GlyphPixels::Rgba8(page.pixels()),
        })
    }
}
