//! Server glyph sheets (`font/glyph_XX.png`), packed into the session glyph pages and
//! layered over the base font for every overridden code point.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use assets::{CellGlyph, SheetGlyph, pack_faces};
use render_model::UiTexturePage;

use super::{UiPresentationRuntime, dynamic_textures};
use ui_engine::pages::FIRST_GLYPH_PAGE;

#[cfg(test)]
mod tests;

/// A session's server fonts, packed once into shared pages.
#[derive(Debug)]
pub struct SessionGlyphSheets {
    pages: Vec<UiTexturePage>,
    glyphs: Vec<SheetGlyph>,
    named: BTreeMap<String, Vec<SheetGlyph>>,
    /// Characters the default font declares without a raster.
    authored_blanks: BTreeSet<char>,
}

impl Default for SessionGlyphSheets {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl SessionGlyphSheets {
    /// Packs a default font without named overrides.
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

    /// The default font's packed glyphs; their pages count from the first glyph page.
    pub fn glyphs(&self) -> &[SheetGlyph] {
        &self.glyphs
    }

    /// Packs the default and named fonts together. The source cells are dropped afterwards, so
    /// the pages hold the only copy of the pixels.
    pub fn with_named(cells: Vec<CellGlyph>, named: BTreeMap<String, Vec<CellGlyph>>) -> Self {
        let faces: Vec<&[CellGlyph]> = std::iter::once(&cells)
            .chain(named.values())
            .map(Vec::as_slice)
            .collect();
        let atlas = pack_faces(&faces, ui_engine::pages::GLYPH_PAGES);
        if atlas.dropped > 0 {
            tracing::warn!(
                dropped = atlas.dropped,
                "server glyphs left out of the full glyph pages"
            );
        }
        let mut faces = atlas.faces.into_iter();
        Self {
            glyphs: faces.next().unwrap_or_default(),
            named: named.into_keys().zip(faces).collect(),
            pages: atlas
                .pages
                .into_iter()
                .filter_map(|page| UiTexturePage::glyph_sheet(page.dimensions, page.rgba8).ok())
                .collect(),
            authored_blanks: cells
                .iter()
                .filter(|cell| cell.authored && cell.draw_size_64.contains(&0))
                .map(|cell| cell.codepoint)
                .collect(),
        }
    }
}

/// The packed pages for the sheets last seen on the UI runtime.
#[derive(Default)]
pub(super) struct SessionGlyphPages {
    source: Option<Arc<SessionGlyphSheets>>,
    pub(super) pages: Vec<UiTexturePage>,
}

/// Installs the packed pages and swaps the layout font when the runtime's sheet set changes
/// identity.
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
    let pages = sheets
        .map(|sheets| sheets.pages.clone())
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
    let source = runtime.session_glyphs.source.as_ref();
    let shifted = |glyphs: &[SheetGlyph]| {
        glyphs
            .iter()
            .map(|glyph| {
                let mut glyph = *glyph;
                glyph.metrics.page += first_page as u16;
                glyph
            })
            .collect::<Vec<_>>()
    };
    let font = source.map_or_else(
        || runtime.base_font.clone(),
        |source| {
            let mut glyphs = shifted(source.glyphs());
            let default = runtime.base_font.with_glyphs(&glyphs, |_| true);
            let mut named: BTreeMap<_, _> = source
                .named
                .iter()
                .map(|(name, glyphs)| {
                    (
                        name.clone(),
                        runtime.base_font.with_glyphs(&shifted(glyphs), |_| true),
                    )
                })
                .collect();
            // Immutable carrier aliases keep their own pages across server glyph updates.
            named.extend(runtime.base_font.named_fonts().clone());
            // Bitmap holes fall through. An outline font may intentionally provide only spacing.
            glyphs.retain_mut(|glyph| {
                let ch = glyph.metrics.codepoint;
                if !glyph.draw_size_64.contains(&0) || source.authored_blanks.contains(&ch) {
                    return true;
                }
                if ch == '\u{3000}' {
                    glyph.metrics.advance_64 = assets::texel_size_64(0, 1) as i16;
                    return true;
                }
                ch.is_whitespace() && glyph.metrics.advance_64 > 0
            });
            let sheets = Arc::new(
                runtime
                    .base_font
                    .subset(|_| false)
                    .with_glyphs(&glyphs, |_| true),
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
        let [width, height] = page.dimensions();
        Some(super::nametag_atlas::GlyphPage {
            width,
            height,
            pixels: super::nametag_atlas::GlyphPixels::Rgba8(page.pixels()),
        })
    }
}
