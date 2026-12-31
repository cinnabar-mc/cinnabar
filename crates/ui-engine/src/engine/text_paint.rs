//! Label painting after vanilla's label text: one layout per label with
//! per-line alignment, line padding, hyphen chops and `...` at the lines its
//! height holds. Native hover geometry lives in the sibling tooltip module.

use std::{borrow::Cow, cell::RefCell, sync::Arc};

use assets::{FontLineMetrics, RuntimeFontCatalog};
use json_ui::{CARET_GLYPH, LabelShape, TextAlign, TextMeasure, TextOptions};
use ui::{
    FONT_DESIGN_PIXEL_TEXELS, FONT_INK_TEXELS, TextLayout, TextLayoutCache, TextLayoutRequest,
    TextLineAlign, TextShadow, TextWrap, UiNode, UiScale, UiVisual, WordChop, face_draws_text,
};

use super::{
    Canvas,
    host_edit::{CARET_BAR, Caret},
    rect,
    screen::PaintError,
    tooltip::TEXT_PITCH,
};
use crate::text_metrics::TextMetrics;

/// Largest wrap width handed to the text layout (logical px), for "no wrap".
pub const UNWRAPPED_LOGICAL: f64 = 65_536.0;

/// Normal outline labels occupy twelve GUI pixels of ascent and descent.
const OUTLINE_LABEL_HEIGHT_GUI: f32 = 12.0;

/// Selects one installed face for measurement, painting, positioning and edit metadata, given the
/// label's [`sizing_text`].
pub(super) fn label_font<'a>(
    font: &'a RuntimeFontCatalog,
    text: &str,
    options: &TextOptions,
) -> &'a RuntimeFontCatalog {
    font.font_named(label_font_name(font, text, options))
}

/// The text that sizes a label and so picks its face: localized, without the edit box's caret.
/// An empty edit box is sized by the caret alone.
pub(super) fn sizing_text<'a>(
    text: &'a str,
    localize: bool,
    options: &TextOptions,
    translate: &dyn Fn(&str) -> Option<Arc<str>>,
) -> Cow<'a, str> {
    let text = before_caret(text, options).unwrap_or(text);
    if localize {
        localized(text, translate)
    } else {
        Cow::Borrowed(text)
    }
}

/// The text a label draws: its [`sizing_text`], followed by the edit box's caret when shown.
/// Localizing first keeps the caret out of the translation key.
pub(super) fn drawn_text<'a>(
    text: &'a str,
    localize: bool,
    options: &TextOptions,
    translate: &dyn Fn(&str) -> Option<Arc<str>>,
) -> Cow<'a, str> {
    if !localize {
        return Cow::Borrowed(text);
    }
    let mut drawn = sizing_text(text, localize, options, translate);
    if before_caret(text, options).is_some() {
        drawn.to_mut().push(CARET_GLYPH);
    }
    drawn
}

/// The entered text before a shown caret; `None` without a caret or entered text.
pub(super) fn before_caret<'a>(text: &'a str, options: &TextOptions) -> Option<&'a str> {
    text.strip_suffix(CARET_GLYPH)
        .filter(|entered| options.caret && !entered.is_empty())
}

/// The name behind [`label_font`].
pub(super) fn label_font_name<'a>(
    font: &RuntimeFontCatalog,
    text: &str,
    options: &'a TextOptions,
) -> &'a str {
    face_for_text(
        font,
        text,
        options.font_type.as_deref().unwrap_or("default"),
        options.backup_font_type.as_deref(),
    )
}

/// The whole label moves to its backup face, `default` when none is authored, if the primary
/// cannot draw all of its text and the backup can. Otherwise it stays in the primary.
fn face_for_text<'a>(
    font: &RuntimeFontCatalog,
    text: &str,
    primary: &'a str,
    backup: Option<&'a str>,
) -> &'a str {
    let selected = font.resolve_font_name(primary, backup);
    let backup = backup.filter(|_| selected == primary).unwrap_or("default");
    let backup = font.resolve_font_name(backup, None);
    if backup != selected && !draws_text(font, selected, text) && draws_text(font, backup, text) {
        backup
    } else {
        selected
    }
}

/// Mod faces keep all their text. Of the others, only the shipped substitute for native
/// `MinecraftTen` lacks a line feed; a pack's own face of that name replaces the substitute.
fn draws_text(font: &RuntimeFontCatalog, name: &str, text: &str) -> bool {
    if [ui::mod_panel::FONT_NAME, ui::mod_panel::SANS_FONT_NAME].contains(&name) {
        return true;
    }
    let named = font.named_fonts().contains_key(name);
    let alias = |face: assets::carriers::FontFace| !named && face.json_ui_alias == Some(name);
    let fallback = name == "default"
        || assets::carriers::CARRIERS
            .iter()
            .filter_map(|carrier| carrier.font_face)
            .any(|face| face.name == name || alias(face));
    let line_feed = !assets::carriers::FONT_TEN.font_face.is_some_and(alias);
    face_draws_text(font.font_named(name), line_feed, fallback, text)
}

/// The shipped `smooth` face uses an eight-GUI-pixel em with the bitmap font's ten-pixel pitch.
fn smooth_face(font: &RuntimeFontCatalog, selected: &RuntimeFontCatalog) -> bool {
    let Some(profile) = assets::carriers::FONT_SMOOTH.font_face else {
        return false;
    };
    std::ptr::eq(selected, font.font_named(profile.name))
}

/// Resolved face geometry shared by label measurement, painting and edit metadata.
#[derive(Clone, Copy)]
pub(super) struct LabelMetrics<'a> {
    metrics: TextMetrics,
    font: &'a RuntimeFontCatalog,
    frame_scale: UiScale,
    authored_factor: f32,
    shadow_factor: f32,
    last_line_slack: f32,
}

/// Line metrics for a fallback face of default-font texel glyphs, such as private-use sheet
/// glyphs, behind a label face with `face` metrics and the face's `smooth` sizing rule.
/// [`label_metrics`] then draws each fallback texel at the same size as in a default-font label,
/// or `None` when the face has no height.
pub fn default_texel_fallback_metrics(
    face: FontLineMetrics,
    smooth: bool,
) -> Option<FontLineMetrics> {
    let (numerator, denominator) = if smooth {
        (u64::from(FONT_INK_TEXELS) * 64, u64::from(face.em_64))
    } else {
        (
            u64::from(FONT_DESIGN_PIXEL_TEXELS) * OUTLINE_LABEL_HEIGHT_GUI as u64 * 64,
            u64::from(face.ascent_64) + u64::from(face.descent_64),
        )
    };
    if denominator == 0 {
        return None;
    }
    let scale = |value: u32| u32::try_from(u64::from(value) * numerator / denominator).ok();
    Some(FontLineMetrics {
        em_64: scale(face.em_64)?,
        ascent_64: scale(face.ascent_64)?,
        descent_64: scale(face.descent_64)?,
    })
}

/// Keeps bitmap spacing and resolves native sizes and effects in the selected face's units.
pub(super) fn label_metrics<'a>(
    mut metrics: TextMetrics,
    default: &RuntimeFontCatalog,
    selected: &'a RuntimeFontCatalog,
    factor: f32,
) -> LabelMetrics<'a> {
    let frame_scale = metrics.scale;
    let mut smooth = None;
    if std::ptr::eq(default, selected) {
        metrics.line_height_64 = TEXT_PITCH * FONT_DESIGN_PIXEL_TEXELS * 64;
    } else if let Some(source) = selected.line_metrics() {
        if smooth_face(default, selected) {
            let size = metrics.scale.get() * FONT_INK_TEXELS as f32;
            if let Ok(scale) = UiScale::new_display(size * 64.0 / source.em_64 as f32) {
                metrics.scale = scale;
                smooth = Some(source);
            }
        } else {
            let height = source.ascent_64 + source.descent_64;
            let size =
                metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32 * OUTLINE_LABEL_HEIGHT_GUI;
            if let Ok(scale) = UiScale::new_display(size * 64.0 / height as f32) {
                metrics.scale = scale;
                metrics.line_height_64 = height;
                metrics.baseline_64 = source.ascent_64;
            }
        }
    }
    let shadow_factor = frame_scale.get() / metrics.scale.get();
    let mut line_scale = frame_scale.get();
    if factor != 1.0
        && let Ok(scale) = UiScale::new_display(metrics.scale.get() * factor)
    {
        metrics.scale = scale;
        line_scale *= factor;
    }
    let scale = metrics.scale.quantized();
    let mut last_line_slack = 0.0;
    if let Some(source) = smooth {
        let px = line_scale * FONT_DESIGN_PIXEL_TEXELS as f32;
        let pitch_64 = px * (TEXT_PITCH * 64) as f32;
        // Layout truncates after scaling. Use the largest texel height that stays
        // below the next 1/64 pixel, even when a magnified texel spans several pixels.
        metrics.line_height_64 = ((pitch_64.floor() + 1.0) / scale.get()).ceil() as u32 - 1;
        // Keep the baseline in the em as the pitch changes.
        let height = source.ascent_64 + source.descent_64;
        metrics.baseline_64 =
            (source.em_64 as f32 * source.ascent_64 as f32 / height as f32).round() as u32;
        // The last line needs only 9⅓ of its ten GUI pixels.
        last_line_slack = px * (2.0 / 3.0);
    }
    metrics.scale = scale;
    LabelMetrics {
        metrics,
        font: selected,
        frame_scale,
        authored_factor: factor,
        shadow_factor,
        last_line_slack,
    }
}

/// UI labels start one GUI pixel below the authored top, independently of
/// font size. Painting and glyph interaction share this origin.
pub fn label_origin(
    dest: [f32; 4],
    _font: &RuntimeFontCatalog,
    _options: &TextOptions,
    px: f32,
) -> [f32; 2] {
    [dest[0], dest[1] + px]
}

/// Filtered outline labels retain fractional placement; pixel faces use the physical grid.
pub(super) fn label_positioned(
    dest: [f64; 4],
    selected: &RuntimeFontCatalog,
    gui_scale: f32,
    px: f32,
) -> [f32; 4] {
    if selected.linear_sampling() {
        let [x, y, w, h] = dest.map(|value| value as f32 * px);
        [x, y, x + w, y + h]
    } else {
        super::pixel_snap::positioned(dest, gui_scale, px)
    }
}

/// How one label paints; the options are borrowed from the draw node for the paint.
#[derive(Clone)]
pub struct TextPaint<'a> {
    pub color: [u8; 4],
    pub edit: Option<super::host_edit::Feedback>,
    pub shadow: TextShadow,
    pub align: TextAlign,
    pub scale: f32,
    pub localize: bool,
    pub options: &'a TextOptions,
}

/// A label's text after vanilla localization. Every newline starts a line, so `\n\n` leaves a
/// blank line as vanilla's text component does, as in a server form body spaced with them.
pub fn localized<'a>(text: &'a str, translate: &dyn Fn(&str) -> Option<Arc<str>>) -> Cow<'a, str> {
    json_ui::localize_text(text, translate)
}

/// `request` at `factor` times the metrics' scale; a factor the display range
/// cannot hold keeps the base scale.
pub fn scaled_request<'a>(
    metrics: &TextMetrics,
    text: &'a str,
    width_64: u32,
    font: &'a RuntimeFontCatalog,
    factor: f32,
) -> TextLayoutRequest<'a> {
    let mut request = metrics.request(text, width_64, font);
    if factor != 1.0
        && let Ok(scale) = UiScale::new_display(metrics.scale.get() * factor)
    {
        request.scale = scale;
    }
    request
}

impl<'a> LabelMetrics<'a> {
    /// Builds wrapping from the resolved face, with padding in logical pixels.
    fn request(
        self,
        text: &'a str,
        width: f64,
        shape: LabelShape,
        px: f32,
    ) -> TextLayoutRequest<'a> {
        let mut request = self.metrics.request(text, width_64(width), self.font);
        request.wrap = TextWrap {
            effect_scale_1024: self.effect_scale_1024(),
            allow_vertical_overflow: true,
            label_inset_64: (px * 64.0).round() as u32,
            line_padding_65536: (shape.line_padding * f64::from(px) * 65_536.0).round() as i32,
            chop: if shape.hide_hyphen {
                WordChop::Bare
            } else {
                WordChop::Hyphen
            },
            caret_line: shape.caret_line,
            ..request.wrap
        };
        request
    }

    /// Exports the effective factor for callers measuring against the frame's base scale.
    pub(super) fn factor(self) -> f32 {
        self.metrics.scale.get() / self.frame_scale.get()
    }

    /// Keeps bitmap-unit styling in display units after normalizing a native glyph raster.
    pub(super) fn effect_scale_1024(self) -> u32 {
        if self.shadow_factor == 1.0 {
            return 0;
        }
        (self.metrics.scale.get() * self.shadow_factor * UiScale::SCALE_DENOMINATOR as f32).round()
            as u32
    }

    /// Converts bitmap-unit effects to the selected face's units without resizing them.
    fn shadow(self, shadow: TextShadow) -> TextShadow {
        match shadow {
            TextShadow::None => TextShadow::None,
            TextShadow::Offset64(offset) => {
                TextShadow::Offset64((offset as f32 * self.shadow_factor).round() as u32)
            }
        }
    }

    /// Adds paint alignment and capacity using layout's quantized line geometry.
    fn painted_request(
        self,
        text: &'a str,
        dest: [f32; 4],
        options: &TextOptions,
        align: TextAlign,
        px: f32,
    ) -> TextLayoutRequest<'a> {
        let shape = LabelShape {
            scale: f64::from(self.authored_factor),
            line_padding: f64::from(options.line_padding),
            hide_hyphen: options.hide_hyphen,
            caret_line: false,
        };
        let mut request = self.request(text, f64::from(dest[2] - dest[0]), shape, px);
        // Rounded up past the device scale's 1/65536 precision, so a label at its own measured
        // height keeps every line.
        let height =
            f64::from((dest[3] - dest[1]).max(0.0) + self.last_line_slack) * (1.0 + 1.0 / 65_536.0);
        let height_64 = (height * 64.0).ceil() as u32;
        request.wrap.max_lines = Some(request.max_lines_in_height(height_64).unwrap_or(1).max(1));
        request.wrap.align = match align {
            TextAlign::Left => TextLineAlign::Left,
            TextAlign::Center => TextLineAlign::Center,
            TextAlign::Right => TextLineAlign::Right,
        };
        request.wrap.align_grid_65536 = if self.font.linear_sampling() {
            0
        } else {
            super::pixel_snap::align_grid_65536(self.authored_factor, self.metrics.gui_scale, px)
        };
        request
    }
}

/// Rounded up, so text laid out at its own measured width does not wrap.
pub fn width_64(logical: f64) -> u32 {
    (logical.clamp(1.0, UNWRAPPED_LOGICAL) * 64.0).ceil() as u32
}

/// Vanilla label measurement through the font's shared layout cache; `px` is logical px per GUI px.
pub struct Measure<'a, 'b> {
    pub layouts: &'b RefCell<&'a mut TextLayoutCache>,
    pub font: &'a RuntimeFontCatalog,
    pub metrics: TextMetrics,
    pub px: f32,
    pub translate: &'a dyn Fn(&str) -> Option<Arc<str>>,
}

impl Measure<'_, '_> {
    /// Shapes first-paint labels in the worker's bounded measurement cache. Animated
    /// destinations and live edits can miss safely when paint requests a different key.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn prepare_labels(
        &self,
        nodes: &[json_ui::DrawNode],
        view: &json_ui::ViewState,
    ) -> TextLayoutCache {
        let mut layouts = self.layouts.borrow_mut();
        for node in nodes {
            let json_ui::Draw::Text {
                text,
                localize,
                options,
                scale,
                align,
                ..
            } = &node.draw
            else {
                continue;
            };
            if options.caret || text.is_empty() || !node.shown(view) {
                continue;
            }
            let text = drawn_text(text, *localize, options, self.translate);
            let face = label_font(self.font, &text, options);
            let rect = node.dest;
            let dest = label_positioned(
                [rect.x, rect.y, rect.w, rect.h],
                face,
                self.metrics.gui_scale,
                self.px,
            );
            let request = label_metrics(self.metrics, self.font, face, *scale)
                .painted_request(&text, dest, options, *align, self.px);
            let _ = layouts.layout(request);
        }
        std::mem::replace(&mut **layouts, TextLayoutCache::new(0, 0))
    }

    /// Measures with the selected face while keeping the default bitmap's label metrics
    /// separate from an attached named font and the shared chat metrics.
    fn font_label(
        &self,
        text: &str,
        max_width: Option<f64>,
        shape: LabelShape,
        font: &RuntimeFontCatalog,
    ) -> [f64; 2] {
        if text.is_empty() {
            return [0.0, 0.0];
        }
        let px = f64::from(self.px);
        let width = max_width
            .filter(|width| *width > 0.0)
            .map_or(UNWRAPPED_LOGICAL, |width| width * px);
        let metrics = label_metrics(self.metrics, self.font, font, shape.scale as f32);
        let request = metrics.request(text, width, shape, self.px);
        match self.layouts.borrow_mut().layout(request) {
            Ok(layout) => {
                let [width, height] = layout.size_64().map(|size| f64::from(size) / 64.0 / px);
                // Images round their size up to whole physical pixels, so a height even 1/64 px
                // too tall would grow a label's background over the next control.
                let exact = layout
                    .device_height()
                    .map(|height| height / f64::from(self.metrics.gui_scale));
                [width, exact.unwrap_or(height)]
            }
            Err(_) => [0.0, 0.0],
        }
    }
}

impl TextMeasure for Measure<'_, '_> {
    fn font_identity(&self) -> [u8; 32] {
        self.font.identity().carrier_sha256
    }

    /// Converts the renderer's physical coverage pixel into the layout's virtual units.
    fn physical_pixel_size(&self) -> f64 {
        1.0 / f64::from(self.px * self.metrics.dpi_scale.get())
    }

    /// Uses the same destination snapping as the canvas, then returns virtual coordinates.
    fn paint_rect(&self, rect: json_ui::Rect) -> json_ui::Rect {
        let [x0, y0, x1, y1] = super::pixel_snap::snapped(
            [rect.x, rect.y, rect.w, rect.h],
            self.metrics.gui_scale,
            self.px,
        )
        .map(|edge| f64::from(edge / self.px));
        json_ui::Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    fn extent(&self, text: &str) -> [f64; 2] {
        self.wrapped(text, UNWRAPPED_LOGICAL / f64::from(self.px))
    }

    fn wrapped(&self, text: &str, max_width: f64) -> [f64; 2] {
        self.label(
            text,
            Some(max_width),
            LabelShape {
                scale: 1.0,
                line_padding: 0.0,
                hide_hyphen: false,
                caret_line: false,
            },
        )
    }

    fn label(&self, text: &str, max_width: Option<f64>, shape: LabelShape) -> [f64; 2] {
        self.font_label(text, max_width, shape, self.font)
    }

    /// Keeps label shaping while selecting the pack's named font.
    fn named_label(
        &self,
        text: &str,
        font: &str,
        backup: Option<&str>,
        width: Option<f64>,
        shape: LabelShape,
    ) -> [f64; 2] {
        let name = face_for_text(self.font, text, font, backup);
        self.font_label(text, width, shape, self.font.font_named(name))
    }

    fn localize<'t>(&self, text: &'t str) -> Cow<'t, str> {
        localized(text, self.translate)
    }
}

/// Builds the same wrapping, alignment and line limit used by label painting.
#[allow(clippy::too_many_arguments)]
pub fn painted_label_request<'a>(
    metrics: TextMetrics,
    text: &'a str,
    dest: [f32; 4],
    font: &'a RuntimeFontCatalog,
    scale: f32,
    options: &TextOptions,
    align: TextAlign,
    px: f32,
) -> TextLayoutRequest<'a> {
    let selected = label_font(font, &sizing_text(text, false, options, &|_| None), options);
    label_metrics(metrics, font, selected, scale).painted_request(text, dest, options, align, px)
}

impl Canvas<'_> {
    /// Measures the same glyphs and shadow on a fresh paint and on a retained label.
    pub(super) fn observe_text_bounds(
        &mut self,
        layout: &TextLayout,
        shadow: TextShadow,
        [left, top]: [f32; 2],
        clip: [f32; 4],
    ) {
        if self.paint_bounds.is_some()
            && let Some(ink) = glyph_ink(layout.glyphs())
        {
            let padding = match shadow {
                TextShadow::None => 0.,
                TextShadow::Offset64(offset) => {
                    layout.key().scale_1024 as f32 / 1024. * offset as f32 / 64.
                }
            };
            self.observe_paint_bounds(
                [
                    left + ink[0],
                    top + ink[1],
                    left + ink[2] + padding,
                    top + ink[3] + padding,
                ],
                clip,
            );
        }
    }

    /// A label's text as one layout: lines past its height drop and the last
    /// kept one ends in `...`; each line aligns within the label's width.
    pub fn text(
        &mut self,
        text: &str,
        dest: [f32; 4],
        clip: [f32; 4],
        style: TextPaint<'_>,
    ) -> Result<(), PaintError> {
        let sizing = sizing_text(text, style.localize, style.options, self.translate);
        let selected = label_font(self.font, &sizing, style.options);
        let text = drawn_text(text, style.localize, style.options, self.translate);
        self.text_in(&text, selected, dest, clip, style)
    }

    /// [`Self::text`] for already localized `text` in the face `selected` for its label.
    pub(super) fn text_in(
        &mut self,
        text: &str,
        selected: &RuntimeFontCatalog,
        dest: [f32; 4],
        clip: [f32; 4],
        style: TextPaint<'_>,
    ) -> Result<(), PaintError> {
        let caret = style.edit.and_then(|edit| edit.caret);
        if text.is_empty() && caret.is_none() {
            return Ok(());
        }
        let metrics = label_metrics(self.metrics, self.font, selected, style.scale);
        let request = metrics.painted_request(text, dest, style.options, style.align, self.px);
        let Ok(layout) = self.layouts.layout_prepared(request, self.prepared_labels) else {
            return Ok(());
        };
        let [width, height] = layout.size_64().map(|size| size as f32 / 64.0);
        let [left, top] = label_origin(dest, self.font, style.options, self.px);
        let parent = self.group(clip)?;
        let shadow = metrics.shadow(style.shadow);
        self.observe_text_bounds(&layout, shadow, [left, top], clip);
        // The selection highlights the advances of its glyphs where the full layout placed them,
        // so alignment and wrapping carry over. A single line spans the whole label height so
        // tall ink stays covered; wrapped lines each span their own line box.
        let single_line = layout.line_count() == 1;
        let boxes = style.edit.and_then(|edit| edit.selection).map(|selection| {
            let [start, end] = selection.map(|byte| crate::caret::caret_byte(text, byte));
            layout.range_boxes_64(text, start..end)
        });
        let caret = caret
            .and_then(|caret| self.caret_glyph(caret, text, &layout, [left, top, dest[2]], &style));
        if style.edit.is_some() {
            self.edit_layout = Some(Arc::clone(&layout));
        }
        let id = self.id();
        self.nodes.push(
            UiNode::new(
                id,
                Some(parent),
                rect(
                    left - clip[0],
                    top - clip[1],
                    left + width.max(1.0) - clip[0],
                    top + height - clip[1],
                )?,
            )
            .with_visual(UiVisual::Text {
                layout,
                color: style.color,
                shadow,
            }),
        );
        for area in boxes.into_iter().flatten() {
            let [from, line_top, to, line_bottom] = area.map(|edge| edge as f32 / 64.0);
            let [line_top, line_bottom] = if single_line {
                [top, top + height]
            } else {
                [top + line_top, top + line_bottom]
            };
            let mut selection = UiVisual::InvertedSprite {
                texture_page: self.solid_page,
                uv: [0, 0, 1, 1],
            };
            if let Some(scale) = self.art.opacity_scale {
                selection = super::fragment::faded(
                    &selection,
                    scale.clamp(0.0, 1.0),
                    &mut Default::default(),
                );
            }
            self.push(selection, [left + from, line_top, left + to, line_bottom])?;
        }
        if let Some((visual, bounds)) = caret {
            self.push(visual, bounds)?;
        }
        Ok(())
    }

    /// `caret`'s glyph where `layout`, painted from `text` at `left` and `top`, puts its byte,
    /// kept left of `right`. It takes the formatting in force there, as text typed there would.
    fn caret_glyph(
        &mut self,
        caret: Caret,
        text: &str,
        layout: &TextLayout,
        [left, top, right]: [f32; 3],
        style: &TextPaint<'_>,
    ) -> Option<(UiVisual, [f32; 4])> {
        let stop = layout.carets(text).stop(caret.byte);
        let [line_top, _] = layout.line_box_64(stop.line)?;
        let at = crate::caret::caret_byte(text, caret.byte);
        let before = &text[..ui::formatting_code_boundary(text, at)];
        let drawn = format!("{}{}", ui::active_formatting_codes(before), caret.glyph);
        let face = label_font(self.font, &drawn, style.options);
        let metrics = label_metrics(self.metrics, self.font, face, style.scale);
        let unwrapped = [0.0, 0.0, UNWRAPPED_LOGICAL as f32, 0.0];
        let request =
            metrics.painted_request(&drawn, unwrapped, style.options, TextAlign::Left, self.px);
        let painted = self.layouts.layout(request).ok()?;
        let glyph = painted.glyphs().first()?;
        let ink_right = glyph.bounds_64[2];
        let mut x_64 = stop.x_64;
        if caret.glyph == CARET_BAR && x_64 < layout.size_64()[0] as i32 {
            // Among letters the bar stands in the gap before the next one, not over its stem.
            x_64 -= ink_right;
        }
        // A caret past the last letter of a full box still shows inside it.
        let room = ((right - left) * 64.0) as i32 - ink_right;
        let x = left + x_64.min(room).max(0) as f32 / 64.0;
        let y = top + line_top as f32 / 64.0;
        let [width, height] = painted.size_64().map(|size| size as f32 / 64.0);
        Some((
            UiVisual::Text {
                layout: painted,
                color: style.color,
                shadow: metrics.shadow(style.shadow),
            },
            [x, y, x + width.max(1.0), y + height],
        ))
    }
}

/// Name tag backing is black at alpha 0.25.
const NAME_TAG_BACKGROUND: [u8; 4] = [0, 0, 0, 64];

impl Canvas<'_> {
    /// `#playername` centred on the control over a backing one GUI px wider
    /// than the text, plus `#x_padding`/`#y_padding`.
    pub(super) fn name_tag(
        &mut self,
        data: &std::collections::BTreeMap<String, serde_json::Value>,
        dest: [f32; 4],
        alpha: &dyn Fn([u8; 4]) -> [u8; 4],
    ) -> Option<(UiVisual, [f32; 4])> {
        let name = data
            .get("#playername")?
            .as_str()
            .filter(|name| !name.is_empty())?;
        let px = self.px;
        let padding = |key: &str| {
            data.get(key)
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0) as f32
                * px
        };
        let (pad_x, pad_y) = (padding("#x_padding"), padding("#y_padding"));
        let request = self
            .metrics
            .request(name, width_64(UNWRAPPED_LOGICAL), self.font);
        let layout = self.layouts.layout(request).ok()?;
        let [w, h] = layout.size_64().map(|size| size as f32 / 64.0);
        let centre = [(dest[0] + dest[2]) * 0.5, (dest[1] + dest[3]) * 0.5];
        let left = centre[0] - w * 0.5;
        let top = centre[1] - h * 0.5;
        self.group(self.screen).ok()?;
        self.solid(
            [
                left - px - pad_x,
                top - px - pad_y,
                left + w + pad_x,
                top + h + pad_y,
            ],
            alpha(NAME_TAG_BACKGROUND),
        )
        .ok()?;
        Some((
            UiVisual::Text {
                layout,
                color: alpha([255; 4]),
                shadow: TextShadow::None,
            },
            [left, top, left + w, top + h],
        ))
    }
}

/// The format codes in force at the end of `text`, to open the next line with.
pub fn active_codes(text: &str) -> String {
    let mut codes = String::new();
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '§' {
            continue;
        }
        match characters.next() {
            Some('r') => codes.clear(),
            Some(code @ ('0'..='9' | 'a'..='w')) => {
                codes.push('§');
                codes.push(code);
            }
            _ => {}
        }
    }
    codes
}

/// The union of positioned glyph quads relative to the label origin, excluding alignment space;
/// none when no glyph paints.
fn glyph_ink(glyphs: &[ui::GlyphQuad]) -> Option<[f32; 4]> {
    glyphs
        .iter()
        .map(|glyph| glyph.bounds_64.map(|edge| edge as f32 / 64.0))
        .reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
}

#[cfg(test)]
mod tests;
