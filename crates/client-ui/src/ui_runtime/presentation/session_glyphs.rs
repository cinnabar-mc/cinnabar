//! Server glyph sheets (`font/glyph_XX.png`), packed into the session glyph pages and
//! layered over the base font for every overridden code point.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock, Weak},
};

use assets::{CellGlyph, SheetGlyph, pack_faces};
use render_model::UiTexturePage;

use super::{UiPresentationRuntime, dynamic_textures};
use ui_engine::pages::FIRST_GLYPH_PAGE;

#[cfg(test)]
mod tests;

/// A session's server fonts, which a detached decode may still be preparing.
#[derive(Debug)]
pub struct SessionGlyphSheets {
    prepared: OnceLock<PreparedGlyphs>,
}

/// Every font of one pack stack, packed once into shared pages.
#[derive(Clone, Debug)]
struct PreparedGlyphs {
    pages: Vec<UiTexturePage>,
    glyphs: Vec<SheetGlyph>,
    named: BTreeMap<String, Vec<SheetGlyph>>,
    /// Characters the default font declares without a raster.
    authored_blanks: BTreeSet<char>,
    /// The same for each named font, under the names in `named`.
    named_authored_blanks: BTreeMap<String, BTreeSet<char>>,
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

    /// A set whose glyphs arrive later through the returned publication.
    pub fn pending() -> (Arc<Self>, GlyphPublication) {
        let sheets = Arc::new(Self {
            prepared: OnceLock::new(),
        });
        let publication = GlyphPublication(Arc::downgrade(&sheets));
        (sheets, publication)
    }

    /// Whether the glyphs and their widths are final.
    pub fn is_ready(&self) -> bool {
        self.prepared.get().is_some()
    }

    /// The default font's packed glyphs, empty while pending; their pages count from the first
    /// glyph page.
    pub fn glyphs(&self) -> &[SheetGlyph] {
        self.prepared
            .get()
            .map_or(&[][..], |prepared| prepared.glyphs.as_slice())
    }

    /// Whether a named font that is not `replaced` has artwork for `character`; none has while
    /// pending.
    fn named_draws(&self, character: char, replaced: impl Fn(&str) -> bool) -> bool {
        let packed_order = |character| (!assets::is_private_use_glyph(character), character);
        self.prepared.get().is_some_and(|prepared| {
            prepared.named.iter().any(|(name, glyphs)| {
                !replaced(name)
                    && glyphs
                        .binary_search_by_key(&packed_order(character), |glyph| {
                            packed_order(glyph.metrics.codepoint)
                        })
                        .is_ok_and(|index| !glyphs[index].draw_size_64.contains(&0))
            })
        })
    }

    /// Packs the default and named fonts together, ready at once.
    pub fn with_named(cells: Vec<CellGlyph>, named: BTreeMap<String, Vec<CellGlyph>>) -> Self {
        Self {
            prepared: OnceLock::from(PreparedGlyphs::pack(cells, named)),
        }
    }
}

/// The only writer of one pending set. Dropping it unpublished, as a panicking decode does,
/// publishes the built-in emoticons, so nothing waits on the set forever.
#[derive(Debug)]
pub struct GlyphPublication(Weak<SessionGlyphSheets>);

impl GlyphPublication {
    /// Whether nothing holds the set any more, so its decode can stop.
    pub fn abandoned(&self) -> bool {
        self.0.strong_count() == 0
    }

    /// Packs the fonts and makes the set ready.
    pub fn publish(self, cells: Vec<CellGlyph>, named: BTreeMap<String, Vec<CellGlyph>>) {
        self.set(PreparedGlyphs::pack(cells, named));
    }

    /// Makes the set ready with the built-in emoticons, for packs without glyphs of their own.
    pub fn publish_builtin(self) {
        self.set(PreparedGlyphs::builtin());
    }

    /// Fills the set if anything still holds it; the first value wins.
    fn set(&self, prepared: PreparedGlyphs) {
        if let Some(sheets) = self.0.upgrade() {
            let _ = sheets.prepared.set(prepared);
        }
    }
}

impl Drop for GlyphPublication {
    fn drop(&mut self) {
        if self.0.upgrade().is_some_and(|sheets| !sheets.is_ready()) {
            tracing::warn!("server glyph decode stopped early; drawing the built-in emoticons");
            self.set(PreparedGlyphs::builtin());
        }
    }
}

impl PreparedGlyphs {
    /// The built-in emoticons, sharing their pages.
    fn builtin() -> Self {
        SessionGlyphSheets::builtin()
            .prepared
            .get()
            .cloned()
            .expect("the built-in set is packed when it is created")
    }

    /// Packs every font together. The source cells are dropped afterwards, so the pages hold the
    /// only copy of the pixels.
    fn pack(cells: Vec<CellGlyph>, named: BTreeMap<String, Vec<CellGlyph>>) -> Self {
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
        let named_authored_blanks = named
            .iter()
            .map(|(name, cells)| (name.clone(), authored_blanks(cells)))
            .collect();
        let mut faces = atlas.faces.into_iter();
        Self {
            glyphs: faces.next().unwrap_or_default(),
            named: named.into_keys().zip(faces).collect(),
            pages: atlas
                .pages
                .into_iter()
                .filter_map(|page| UiTexturePage::glyph_sheet(page.dimensions, page.rgba8).ok())
                .collect(),
            authored_blanks: authored_blanks(&cells),
            named_authored_blanks,
        }
    }
}

/// The characters `cells` declare without a raster.
fn authored_blanks(cells: &[CellGlyph]) -> BTreeSet<char> {
    cells
        .iter()
        .filter(|cell| cell.authored && cell.draw_size_64.contains(&0))
        .map(|cell| cell.codepoint)
        .collect()
}

/// The packed pages of the ready sheets last installed from the UI runtime.
#[derive(Default)]
pub(super) struct SessionGlyphPages {
    source: Option<Arc<SessionGlyphSheets>>,
    /// The session whose text `source` draws.
    session: Option<u64>,
    pub(super) pages: Vec<UiTexturePage>,
}

impl UiPresentationRuntime {
    /// Whether `character` shows in the installed default font, or in a server's named font that
    /// a label may select instead. The client's own fonts and the mod panel's replace a server font
    /// of the same name.
    pub(in crate::ui_runtime) fn installed_font_draws(&self, character: char) -> bool {
        let replaced = |name: &str| {
            self.text.base_font.named_fonts().contains_key(name)
                || (self.text.mod_panel_font.is_some() && name == ui::mod_panel::FONT_NAME)
        };
        let source = self.images.session_glyphs.source.as_ref();
        self.text.font.draws(character)
            || source.is_some_and(|sheets| sheets.named_draws(character, replaced))
    }
}

/// Installs the packed pages and swaps the layout font in one step when the runtime's sheet set
/// changes identity. A set still decoding leaves the session's installed font and pages alone,
/// or shows the built-in emoticons when those belong to an earlier session.
pub(super) fn observe(
    runtime: &mut UiPresentationRuntime,
    sheets: Option<&Arc<SessionGlyphSheets>>,
) -> bool {
    let session = runtime.images.texture_session;
    let sheets = match sheets {
        Some(pending) if !pending.is_ready() => {
            let installed = &runtime.images.session_glyphs;
            if installed.source.is_some() && installed.session == session {
                return false;
            }
            Some(SessionGlyphSheets::builtin())
        }
        sheets => sheets,
    };
    runtime.images.session_glyphs.session = session;
    let unchanged = match (&runtime.images.session_glyphs.source, sheets) {
        (Some(current), Some(next)) => Arc::ptr_eq(current, next),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return false;
    }
    let pages = sheets
        .and_then(|sheets| sheets.prepared.get())
        .map(|prepared| prepared.pages.clone())
        .unwrap_or_default();
    runtime.images.session_glyphs = SessionGlyphPages {
        source: sheets.cloned(),
        session,
        pages,
    };
    runtime.text.font = font(runtime);
    runtime.nametags.nametag_atlas.reset();
    dynamic_textures::rebuild(runtime);
    true
}

/// Reconstructs current server fonts and the private alias without moving atlas ownership.
pub(super) fn font(runtime: &UiPresentationRuntime) -> Arc<assets::RuntimeFontCatalog> {
    let first_page = runtime.images.textures.dynamic_start() + FIRST_GLYPH_PAGE;
    let source = runtime
        .images
        .session_glyphs
        .source
        .as_ref()
        .and_then(|sheets| sheets.prepared.get());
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
        || runtime.text.base_font.clone(),
        |source| {
            let mut glyphs = shifted(&source.glyphs);
            let default = runtime.text.base_font.with_glyphs(&glyphs, |_| true);
            let holes = drop_holes(&source.authored_blanks, &mut glyphs);
            let default = default.with_uncounted(holes);
            // A pack face owns only its glyphs, so a label it cannot draw is told apart from one
            // the base font completes. Holes fall through to the base font.
            let blank = runtime
                .text
                .base_font
                .subset(|character| character == char::REPLACEMENT_CHARACTER);
            let mut named: BTreeMap<_, _> = source
                .named
                .iter()
                .map(|(name, glyphs)| {
                    let mut glyphs = shifted(glyphs);
                    drop_holes(&source.named_authored_blanks[name], &mut glyphs);
                    let face = blank
                        .with_glyphs(&glyphs, |_| true)
                        .with_first_fallback(&|_| Some(Arc::clone(&runtime.text.base_font)));
                    (name.clone(), face)
                })
                .collect();
            // Immutable carrier aliases keep their own pages across server glyph updates.
            named.extend(runtime.text.base_font.named_fonts().clone());
            // Named faces borrow these glyphs, so a label that needs one moves to its backup face.
            let borrowed = glyphs.iter().map(|glyph| glyph.metrics.codepoint).collect();
            let sheets = Arc::new(
                runtime
                    .text
                    .base_font
                    .subset(|_| false)
                    .with_glyphs(&glyphs, |_| true)
                    .with_uncounted(borrowed),
            );
            if !sheets.glyphs().is_empty() {
                for (name, face) in named.iter_mut() {
                    let smooth = assets::carriers::FONT_SMOOTH
                        .font_face
                        .is_some_and(|profile| profile.name == name.as_str());
                    *face = face.with_first_fallback(&|face| sheet_fallback(&sheets, face, smooth));
                }
            }
            Arc::new(default.with_named_fonts(named))
        },
    );
    if let Some(private) = &runtime.text.mod_panel_font {
        let mut named = font.named_fonts().clone();
        named.insert(ui::mod_panel::FONT_NAME.into(), private.alias.clone());
        Arc::new((*font).clone().with_named_fonts(named))
    } else {
        font
    }
}

/// Removes from `glyphs` the blank bitmap cells that draw nothing, returning their characters.
/// Spaces stay, as do the `authored` blanks of an outline font, which may intentionally provide only
/// spacing.
fn drop_holes(authored: &BTreeSet<char>, glyphs: &mut Vec<SheetGlyph>) -> BTreeSet<char> {
    let mut holes = BTreeSet::new();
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
    smooth: bool,
) -> Option<Arc<assets::RuntimeFontCatalog>> {
    let Some(metrics) = face.line_metrics() else {
        // Faces without em metrics already measure in default-font texels.
        return Some(Arc::clone(sheets));
    };
    let metrics = ui_engine::engine::text_paint::default_texel_fallback_metrics(metrics, smooth)?;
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
