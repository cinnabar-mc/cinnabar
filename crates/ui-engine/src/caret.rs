//! Caret placement in edited text: character boundaries for a byte caret and for a press.

use std::sync::Arc;

use ui::{TextLayout, TextLayoutCache, UiRect, UiScale};

use crate::{
    engine::text_paint::{UNWRAPPED_LOGICAL, width_64},
    text_metrics::TextMetrics,
};

/// `byte` clamped into `text` and back to a character boundary.
pub fn caret_byte(text: &str, byte: usize) -> usize {
    let mut at = byte.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Where a text box draws its text, to place a pressed caret by character.
pub struct TextSpot<F> {
    /// The exact painted layout, when the control retains editable text geometry.
    pub layout: Option<Arc<TextLayout>>,
    pub field: F,
    /// The box's press area, window-logical px.
    pub bounds: UiRect,
    /// Where the text starts, window-logical px.
    pub left: f32,
    /// The text's scale over the frame metrics, and its named font (`None`: the default).
    pub factor: f32,
    /// The painted bitmap-unit styling scale; zero follows the glyph scale.
    pub effect_scale_1024: u32,
    pub font: Option<String>,
    pub letter_spacing_64: i32,
    pub metrics: TextMetrics,
}

impl<F> TextSpot<F> {
    /// The byte of `text` a press at window-logical `x` puts the caret at.
    pub fn byte_at(
        &self,
        layouts: &mut TextLayoutCache,
        font: &assets::RuntimeFontCatalog,
        text: &str,
        x: f32,
    ) -> usize {
        self.text_layout(layouts, font, text).map_or(0, |layout| {
            layout
                .carets(text)
                .nearest(((x - self.left) * 64.0).round() as i32)
        })
    }

    /// `text` as the box draws it: the painted layout while it still is that text's.
    pub fn text_layout(
        &self,
        layouts: &mut TextLayoutCache,
        font: &assets::RuntimeFontCatalog,
        text: &str,
    ) -> Option<Arc<TextLayout>> {
        if let Some(painted) = self.layout.as_ref().filter(|layout| layout.lays_out(text)) {
            return Some(Arc::clone(painted));
        }
        let font = self
            .font
            .as_deref()
            .map_or(font, |name| font.font_named(name));
        let mut request = self
            .metrics
            .request(text, width_64(UNWRAPPED_LOGICAL), font);
        if let Ok(scale) = UiScale::new_display(self.metrics.scale.get() * self.factor) {
            request.scale = scale;
        }
        request.wrap.letter_spacing_64 = self.letter_spacing_64;
        request.wrap.effect_scale_1024 = self.effect_scale_1024;
        layouts.layout(request).ok()
    }
}
