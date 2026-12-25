//! The OreUI canvas: fills, one-texel edges, speculars and bevels, scaled text,
//! and shipped original sprites.

use std::collections::HashMap;
use std::sync::Arc;

#[cfg(test)]
mod cache_tests;
mod clip;
mod editable;
mod motion;
mod reveal;
#[cfg(test)]
mod selection_tests;
mod sprites;
mod typing;
#[cfg(test)]
mod wrap_tests;
pub(super) use motion::Effects;
pub(super) use motion::{EntranceScope, apply_entrance};

use ui::{
    TextLayoutCache, TextLayoutRequest, TextShadow, UiNode, UiNodeId, UiRect, UiScale, UiVisual,
};

use super::theme::{
    Appearance, BODY, Bundle, EDGE, LETTER_SPACING, Rgba, Role, TEXT_DIMMEST, TEXT_SHADOW, Type,
};
use launcher::menu::{
    MenuAction, MenuField,
    view::{SettingsFocusLandmark, SettingsFocusTarget},
};
use ui::{FONT_DESIGN_PIXEL_TEXELS, IconRef};
use ui_engine::caret::TextSpot;
use ui_engine::scroll::ScrollArea;
use ui_engine::{
    engine::{
        rect,
        screen::{PaintError, PaintFrame},
    },
    text_metrics::TextMetrics,
};

/// `style`'s text scale over the frame metrics: the open font's default line is the
/// 1.6rem body size.
pub(super) fn text_factor(style: Type) -> f32 {
    style.size / BODY.size
}

const MEASUREMENT_WIDTH_64: u32 = 65_536 * 64;

/// A logical-pixel rect `[left, top, right, bottom]`.
pub(super) type Bounds = [f32; 4];

/// The scissor is absolute even though root bounds are relative to the safe area.
fn window_clip([left, top, right, bottom]: Bounds) -> Result<UiRect, PaintError> {
    rect(0.0, 0.0, right - left, bottom - top)
}

/// The installed sprite catalog addresses immutable texture pages.
pub struct Originals {
    pub(super) page: u16,
    pub(super) images: crate::images::OreUiImages,
    pub(super) sprites: Arc<HashMap<String, crate::images::OreUiSprite>>,
    pub(super) masks: HashMap<String, crate::images::OreUiSprite>,
    pub(super) loading_frames: Arc<Vec<(String, u32)>>,
    pub(super) animations: Arc<HashMap<String, Vec<(String, u32)>>>,
}

pub(super) struct Canvas<'a> {
    pub(super) nodes: &'a mut Vec<UiNode>,
    pub(super) next: &'a mut u32,
    pub(super) layouts: &'a mut TextLayoutCache,
    pub(super) font: &'a assets::RuntimeFontCatalog,
    pub(super) metrics: TextMetrics,
    safe_area: ui::SafeArea,
    pub(super) solid_page: u16,
    pub(super) originals: Option<&'a Originals>,
    pub(super) artwork: Option<&'a HashMap<String, IconRef>>,
    pub(super) title_artwork: Option<IconRef>,
    pub(super) destination_icon: Option<IconRef>,
    /// Logical pixels per rem (five GUI pixels).
    pub(super) rem: f32,
    pub(super) hits: Vec<(MenuAction, UiRect)>,
    pub(super) focus_hits: Vec<(MenuAction, UiRect)>,
    pub(super) focus_targets: Vec<SettingsFocusTarget>,
    pub(super) focus_landmarks: Vec<SettingsFocusLandmark>,
    pub(super) focus_parent: Option<u16>,
    /// Opacity multiplier for everything drawn, for fading screens in.
    pub(super) alpha: f32,
    /// The menu clock used to select timed animation frames.
    pub(super) seconds: f64,
    pub(super) transitions: Option<&'a mut super::transitions::Transitions>,
    pub(super) surface: super::motion::Surface,
    entrance_active: bool,
    pub(super) slider_tracks: Vec<(MenuAction, UiRect, Option<UiRect>)>,
    /// Scroll offsets by view key, as the last input left them.
    pub(super) offsets: HashMap<String, f32>,
    pub(super) scrolls: Vec<ScrollArea>,
    /// Where text fields drew their text, for placing a pressed caret.
    pub(super) spots: Vec<TextSpot<MenuField>>,
    pub(super) bundle: Bundle,
    pub(super) appearance: Appearance,
    pub(super) settings_scrollbars: bool,
    pub(super) capture_focus: bool,
    /// The clipping node drawing attaches to, and its bounds.
    clip: Option<(UiNodeId, Bounds)>,
}

/// A scroll view being drawn: restore `outer` when it ends.
pub(super) struct Scroll {
    id: UiNodeId,
    first_node: usize,
    key: String,
    viewport: Bounds,
    outer: Option<(UiNodeId, Bounds)>,
    pub(super) offset: f32,
}

impl<'a> Canvas<'a> {
    /// Menu backdrops use the frame's insets even when accessibility scales the controls.
    pub(super) fn for_frame(
        screen: &super::OreUiScreen,
        frame: &'a mut PaintFrame<'_>,
        originals: Option<&'a Originals>,
    ) -> Self {
        let mut canvas = Self::new(
            frame.nodes,
            frame.next,
            frame.layouts,
            frame.font,
            screen.accessibility_metrics(frame.metrics),
            frame.solid_page,
            originals,
        );
        canvas.safe_area = frame.safe_area;
        canvas.seconds = frame.now;
        canvas
    }

    pub(super) fn new(
        nodes: &'a mut Vec<UiNode>,
        next: &'a mut u32,
        layouts: &'a mut TextLayoutCache,
        font: &'a assets::RuntimeFontCatalog,
        metrics: TextMetrics,
        solid_page: u16,
        originals: Option<&'a Originals>,
    ) -> Self {
        let gui_pixel = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        Self {
            nodes,
            next,
            layouts,
            font,
            metrics,
            safe_area: ui::SafeArea::ZERO,
            solid_page,
            originals,
            artwork: None,
            title_artwork: None,
            destination_icon: None,
            rem: gui_pixel * super::theme::GUI_PIXELS_PER_REM,
            hits: Vec::new(),
            focus_hits: Vec::new(),
            focus_targets: Vec::new(),
            focus_landmarks: Vec::new(),
            focus_parent: None,
            alpha: 1.0,
            seconds: 0.0,
            transitions: None,
            surface: super::motion::Surface::Loading,
            entrance_active: false,
            slider_tracks: Vec::new(),
            offsets: HashMap::new(),
            scrolls: Vec::new(),
            spots: Vec::new(),
            bundle: Bundle::Menus,
            appearance: Appearance::Default,
            settings_scrollbars: false,
            capture_focus: false,
            clip: None,
        }
    }

    /// Root backdrops cover the window. A nested one keeps its enclosing clip.
    pub(super) fn over_window(
        &mut self,
        size: [f32; 2],
        draw: impl FnOnce(&mut Self, Bounds) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        if self.clip.is_some() || self.safe_area == ui::SafeArea::ZERO {
            return draw(self, [0.0, 0.0, size[0], size[1]]);
        }
        let bounds = self.safe_area.window_bounds(size);
        let first = self.nodes.len();
        draw(self, bounds)?;
        let clip = window_clip(bounds)?;
        for node in &mut self.nodes[first..] {
            *node = node.clone().with_viewport_clip(clip);
        }
        Ok(())
    }

    /// Logical pixels for `value` rem.
    pub(super) fn r(&self, value: f32) -> f32 {
        value * self.rem
    }

    /// Scales geometry and text together for one group, restoring both after drawing.
    pub(super) fn with_scale<T>(
        &mut self,
        scale: f32,
        draw: impl FnOnce(&mut Self) -> Result<T, PaintError>,
    ) -> Result<T, PaintError> {
        let text_scale =
            UiScale::new_display(self.metrics.scale.get() * scale).map_err(PaintError::Geometry)?;
        let previous = (self.rem, self.metrics.scale);
        self.rem *= scale;
        self.metrics.scale = text_scale;
        let result = draw(self);
        (self.rem, self.metrics.scale) = previous;
        result
    }

    pub(super) fn role(&self, role: Role) -> Role {
        self.appearance.role(role)
    }

    pub(super) fn interaction(
        &mut self,
        view: &launcher::menu::MenuView,
        action: Option<MenuAction>,
    ) -> super::widgets::Interaction {
        let mut state = super::widgets::Interaction::of(view, action);
        if let (Some(transitions), Some(action)) = (self.transitions.as_deref_mut(), action) {
            state.pressed |= transitions.pressed(action, self.seconds);
        }
        state
    }

    pub(super) fn switch_interaction(
        &mut self,
        view: &launcher::menu::MenuView,
        action: Option<MenuAction>,
    ) -> super::widgets::Interaction {
        let Some(action) = action else {
            return super::widgets::Interaction::default();
        };
        let matching = |candidate| super::transitions::same_switch_action(candidate, action);
        let retained = self
            .transitions
            .as_deref_mut()
            .is_some_and(|transitions| transitions.pressed_switch(action, self.seconds));
        super::widgets::Interaction {
            action: Some(action),
            hovered: matching(view.hovered),
            pressed: matching(view.pressed) || retained,
            focused: view.navigation_focus_visible && matching(view.focused_action),
        }
    }

    /// Drag endpoints retain their full geometry; only the rendered thumb captures a pointer.
    pub(super) fn slider_track(
        &mut self,
        action: MenuAction,
        track: Bounds,
        thumb: Bounds,
    ) -> Result<(), PaintError> {
        let track = rect(track[0], track[1], track[2], track[3])?;
        let thumb = match self.clip {
            Some((_, clip)) => [
                thumb[0].max(clip[0]),
                thumb[1].max(clip[1]),
                thumb[2].min(clip[2]),
                thumb[3].min(clip[3]),
            ],
            None => thumb,
        };
        let thumb = if thumb[2] > thumb[0] && thumb[3] > thumb[1] {
            Some(rect(thumb[0], thumb[1], thumb[2], thumb[3])?)
        } else {
            None
        };
        self.slider_tracks.push((action, track, thumb));
        Ok(())
    }

    fn push(&mut self, bounds: Bounds, mut visual: UiVisual) -> Result<UiRect, PaintError> {
        let area = self.local(bounds)?;
        match &mut visual {
            UiVisual::Solid { color, .. } => *color = self.appearance.surface(*color),
            UiVisual::Gradient { colors, .. } => {
                colors
                    .iter_mut()
                    .for_each(|color| *color = self.appearance.surface(*color));
            }
            UiVisual::Sprite {
                texture_page,
                color,
                ..
            }
            | UiVisual::RotatedSprite {
                texture_page,
                color,
                ..
            } => {
                *color = if *texture_page == self.solid_page {
                    self.appearance.surface(*color)
                } else {
                    self.appearance.ink(*color)
                };
            }
            _ => {}
        }
        if self.alpha < 1.0 {
            let scale = |color: &mut Rgba| {
                color[3] = (f32::from(color[3]) * self.alpha.max(0.0)).round() as u8;
            };
            match &mut visual {
                UiVisual::Solid { color, .. }
                | UiVisual::Sprite { color, .. }
                | UiVisual::RotatedSprite { color, .. }
                | UiVisual::Text { color, .. } => scale(color),
                UiVisual::Gradient { colors, .. } => colors.iter_mut().for_each(scale),
                _ => {}
            }
        }
        let parent = self.clip.map(|(id, _)| id);
        self.nodes
            .push(UiNode::new(UiNodeId::new(*self.next), parent, area).with_visual(visual));
        *self.next = self.next.saturating_add(1);
        Ok(area)
    }

    /// `b` relative to the clipping node it attaches to, as the UI tree lays out.
    fn local(&self, b: Bounds) -> Result<UiRect, PaintError> {
        let [x, y] = self.clip.map_or([0.0; 2], |(_, c)| [c[0], c[1]]);
        rect(b[0] - x, b[1] - y, b[2] - x, b[3] - y)
    }

    pub(super) fn fill(&mut self, bounds: Bounds, color: Rgba) -> Result<(), PaintError> {
        if bounds[2] <= bounds[0] || bounds[3] <= bounds[1] || color[3] == 0 {
            return Ok(());
        }
        let texture_page = self.solid_page;
        self.push(
            bounds,
            UiVisual::Solid {
                texture_page,
                color,
            },
        )?;
        Ok(())
    }

    /// Inverts pixels inside the current clip only while the surface is fully opaque.
    pub(super) fn invert(&mut self, bounds: Bounds) -> Result<(), PaintError> {
        if self.alpha >= 1.0 && bounds[2] > bounds[0] && bounds[3] > bounds[1] {
            self.push(
                bounds,
                UiVisual::InvertedSprite {
                    texture_page: self.solid_page,
                    uv: [0, 0, 1, 1],
                },
            )?;
        }
        Ok(())
    }

    /// Places caller-owned geometry in the canvas's current clipping scope.
    pub(super) fn mesh(&mut self, bounds: Bounds, mesh: Arc<ui::UiMesh>) -> Result<(), PaintError> {
        self.push(bounds, UiVisual::Mesh(mesh))?;
        Ok(())
    }

    pub(super) fn gradient(&mut self, bounds: Bounds, colors: [Rgba; 2]) -> Result<(), PaintError> {
        self.push(
            bounds,
            UiVisual::Gradient {
                texture_page: self.solid_page,
                colors,
                horizontal: false,
            },
        )?;
        Ok(())
    }

    /// Finishes a solid's extent after measuring its children, retaining its paint order.
    pub(super) fn resize_fill(&mut self, index: usize, bounds: Bounds) -> Result<(), PaintError> {
        let area = self.local(bounds)?;
        let node = &mut self.nodes[index];
        debug_assert!(matches!(node.visual(), UiVisual::Solid { .. }));
        *node = UiNode::new(node.id(), node.parent(), area).with_visual(node.visual().clone());
        Ok(())
    }

    pub(super) fn rotated_fill(
        &mut self,
        bounds: Bounds,
        color: Rgba,
        angle_radians: f32,
    ) -> Result<(), PaintError> {
        if bounds[2] <= bounds[0] || bounds[3] <= bounds[1] || color[3] == 0 {
            return Ok(());
        }
        self.push(
            bounds,
            UiVisual::RotatedSprite {
                texture_page: self.solid_page,
                uv: [0, 0, 1, 1],
                color,
                angle_radians,
            },
        )?;
        Ok(())
    }

    /// A `width`-rem border drawn inside `bounds`.
    pub(super) fn frame(&mut self, b: Bounds, width: f32, color: Rgba) -> Result<(), PaintError> {
        let w = self.r(width);
        self.fill([b[0], b[1], b[2], b[1] + w], color)?;
        self.fill([b[0], b[3] - w, b[2], b[3]], color)?;
        self.fill([b[0], b[1] + w, b[0] + w, b[3] - w], color)?;
        self.fill([b[2] - w, b[1] + w, b[2], b[3] - w], color)
    }

    /// One-texel inner edges: top and left in `top`, bottom and right in `bottom`. The
    /// top-right and bottom-left texels blend `top` over `bottom`, as vanilla's art does.
    pub(super) fn specular(
        &mut self,
        b: Bounds,
        top: Rgba,
        bottom: Rgba,
    ) -> Result<(), PaintError> {
        let w = self.r(EDGE);
        self.fill([b[0], b[3] - w, b[2], b[3]], bottom)?;
        self.fill([b[2] - w, b[1], b[2], b[3] - w], bottom)?;
        self.fill([b[0], b[1], b[2], b[1] + w], top)?;
        self.fill([b[0], b[1] + w, b[0] + w, b[3]], top)
    }

    /// One-texel top and bottom edges only.
    pub(super) fn bevel(&mut self, b: Bounds, top: Rgba, bottom: Rgba) -> Result<(), PaintError> {
        let w = self.r(EDGE);
        self.fill([b[0], b[1], b[2], b[1] + w], top)?;
        self.fill([b[0], b[3] - w, b[2], b[3]], bottom)
    }

    /// Draws `value` from `at` within `width`; returns the laid-out height.
    pub(super) fn text(
        &mut self,
        value: &str,
        at: [f32; 2],
        width: f32,
        style: Type,
        color: Rgba,
        shadow: bool,
    ) -> Result<f32, PaintError> {
        if value.is_empty() {
            return Ok(0.0);
        }
        let layout = self.layout(value, layout_width(width, 1.0), style)?;
        self.place_text(layout, at, width, color, shadow)
    }

    /// Draws wrapped lines centered within the requested width, returning their height.
    pub(super) fn centered_wrapped_text(
        &mut self,
        value: &str,
        at: [f32; 2],
        width: f32,
        style: Type,
        color: Rgba,
    ) -> Result<f32, PaintError> {
        self.centered_wrapped_text_with_shadow(value, at, width, style, color, false)
    }

    /// Centers each wrapped line and optionally draws its text shadow.
    pub(super) fn centered_wrapped_text_with_shadow(
        &mut self,
        value: &str,
        at: [f32; 2],
        width: f32,
        style: Type,
        color: Rgba,
        shadow: bool,
    ) -> Result<f32, PaintError> {
        if value.is_empty() {
            return Ok(0.0);
        }
        let mut request = self.text_request(value, layout_width(width, 1.0), style)?;
        request.wrap.align = ui::TextLineAlign::Center;
        let layout = self.layouts.layout(request).map_err(PaintError::Text)?;
        self.place_text(layout, at, width, color, shadow)
    }

    /// Centers wrapped text and limits layout work to lines visible within `height`.
    pub(super) fn bounded_centered_layout(
        &mut self,
        value: &str,
        width: f32,
        height: f32,
        style: Type,
    ) -> Result<Arc<ui::TextLayout>, PaintError> {
        let mut request = self.text_request(value, layout_width(width, 1.0), style)?;
        let pitch = (request.line_height_64 as f32 * request.scale.get()
            + request.wrap.line_padding_65536 as f32 / 1_024.0)
            .max(1.0);
        request.wrap.align = ui::TextLineAlign::Center;
        request.wrap.max_lines = Some(
            (height.max(0.0) * 64.0 / pitch)
                .ceil()
                .clamp(1.0, ui::MAX_WRAP_LINES as f32) as u16,
        );
        self.layouts.layout(request).map_err(PaintError::Text)
    }

    /// Wraps text to a width measured in 1/64 logical pixels.
    pub(super) fn layout(
        &mut self,
        value: &str,
        width_64: u32,
        style: Type,
    ) -> Result<std::sync::Arc<ui::TextLayout>, PaintError> {
        #[cfg(feature = "tracy")]
        let _text_span = tracing::info_span!("ui.text").entered();
        let request = self.text_request(value, width_64, style)?;
        self.layouts.layout(request).map_err(PaintError::Text)
    }

    pub(super) fn text_request<'t>(
        &self,
        value: &'t str,
        width_64: u32,
        style: Type,
    ) -> Result<TextLayoutRequest<'t>, PaintError>
    where
        'a: 't,
    {
        let font = self.font.font_named_at_size(
            style.face.name(),
            self.r(style.size) * self.metrics.dpi_scale.get(),
        );
        let mut request = self.metrics.request(value, width_64, font);
        if let Some(source) = font.line_metrics() {
            request.wrap.snap_glyphs_to_device_pixels =
                font.rendering() == assets::FontRendering::Coverage && !font.linear_sampling();
            request.scale = UiScale::new_display(self.r(style.size) * 64.0 / source.em_64 as f32)
                .map_err(PaintError::Geometry)?;
            let line = source.em_64 as f32 * style.line / style.size;
            let leading = (line - source.ascent_64 as f32 - source.descent_64 as f32) * 0.5;
            request.line_height_64 = line.round() as u32;
            request.baseline_64 =
                (source.ascent_64 as f32 + leading).clamp(0.0, line).round() as u32;
            request.wrap.letter_spacing_64 = (self.r(LETTER_SPACING) * 64.0).round() as i32;
        } else {
            request.scale = UiScale::new_display(self.metrics.scale.get() * text_factor(style))
                .map_err(PaintError::Geometry)?;
        }
        Ok(request)
    }

    /// Draws a laid-out `layout` from `at` within `width`; returns its height.
    pub(super) fn place_text(
        &mut self,
        layout: std::sync::Arc<ui::TextLayout>,
        at: [f32; 2],
        width: f32,
        color: Rgba,
        shadow: bool,
    ) -> Result<f32, PaintError> {
        let height = layout.size_64()[1] as f32 / 64.0;
        if shadow {
            let offset = self.r(EDGE);
            self.push(
                [
                    at[0] + offset,
                    at[1] + offset,
                    at[0] + offset + width.max(1.0),
                    at[1] + offset + height.max(1.0),
                ],
                UiVisual::Text {
                    layout: layout.clone(),
                    color: TEXT_SHADOW,
                    shadow: TextShadow::None,
                },
            )?;
        }
        self.push(
            [
                at[0],
                at[1],
                at[0] + width.max(1.0),
                at[1] + height.max(1.0),
            ],
            UiVisual::Text {
                layout,
                color,
                shadow: TextShadow::None,
            },
        )?;
        Ok(height)
    }

    /// `value` on one line from `at`, cut with an ellipsis to fit `width`.
    pub(super) fn text_line(
        &mut self,
        value: &str,
        at: [f32; 2],
        width: f32,
        style: Type,
        color: Rgba,
    ) -> Result<f32, PaintError> {
        match self.line_layout(value, width, style)? {
            Some(layout) => self.place_text(layout, at, width + 1.0, color, false),
            None => Ok(0.0),
        }
    }

    /// Keeps a field's visible glyphs centered while preserving horizontal ellipsis.
    pub(super) fn text_line_vertically_centred(
        &mut self,
        value: &str,
        bounds: Bounds,
        style: Type,
        color: Rgba,
    ) -> Result<(), PaintError> {
        self.text_line_typing(value, bounds, style, color, None)
    }

    fn line_layout(
        &mut self,
        value: &str,
        width: f32,
        style: Type,
    ) -> Result<Option<Arc<ui::TextLayout>>, PaintError> {
        #[cfg(feature = "tracy")]
        let _text_span = tracing::info_span!("ui.label").entered();
        let request = self.text_request(value, MEASUREMENT_WIDTH_64, style)?;
        let layout = self
            .layouts
            .single_line(request, layout_width(width, 0.0))
            .map_err(PaintError::Text)?;
        Ok((!layout.glyphs().is_empty()).then_some(layout))
    }

    /// The width `value` lays out to in `style`.
    pub(super) fn measure(&mut self, value: &str, style: Type) -> Result<f32, PaintError> {
        Ok(self.measured(value, style)?.0)
    }

    /// `value`'s unwrapped width and layout in `style`.
    pub(super) fn measured(
        &mut self,
        value: &str,
        style: Type,
    ) -> Result<(f32, std::sync::Arc<ui::TextLayout>), PaintError> {
        let layout = self.layout(value, MEASUREMENT_WIDTH_64, style)?;
        Ok((layout.size_64()[0] as f32 / 64.0, layout))
    }

    /// The height `value` wraps to within `width` in `style`.
    pub(super) fn measure_height(
        &mut self,
        value: &str,
        width: f32,
        style: Type,
    ) -> Result<f32, PaintError> {
        #[cfg(feature = "tracy")]
        let _text_span = tracing::info_span!("ui.text").entered();
        let request = self.text_request(value, layout_width(width, 1.0), style)?;
        let layout = self.layouts.layout(request).map_err(PaintError::Text)?;
        Ok(layout.size_64()[1] as f32 / 64.0)
    }

    /// `value` centred in `bounds` on one line.
    pub(super) fn text_centred(
        &mut self,
        value: &str,
        b: Bounds,
        style: Type,
        color: Rgba,
        shadow: bool,
    ) -> Result<(), PaintError> {
        let (measured, layout) = self.measured(value, style)?;
        let width = measured.min(b[2] - b[0]);
        let height = layout.size_64()[1] as f32 / 64.0;
        let at = [(b[0] + b[2] - width) * 0.5, (b[1] + b[3] - height) * 0.5];
        if value.is_empty() {
            return Ok(());
        }
        if measured <= width {
            self.place_text(layout, at, width + 1.0, color, shadow)?;
        } else {
            self.text(value, at, width + 1.0, style, color, shadow)?;
        }
        Ok(())
    }

    /// Centres the visible glyphs of a short label rather than its line box.
    pub(super) fn text_centred_visible(
        &mut self,
        value: &str,
        b: Bounds,
        style: Type,
        color: Rgba,
    ) -> Result<(), PaintError> {
        let (width, layout) = self.measured(value, style)?;
        if width > b[2] - b[0] {
            return self.text_centred(value, b, style, color, false);
        }
        let mut ink = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for glyph in layout
            .glyphs()
            .iter()
            .filter(|glyph| !glyph.codepoint.is_whitespace())
        {
            for axis in 0..2 {
                ink[axis] = ink[axis].min(glyph.bounds_64[axis] as f32 / 64.0);
                ink[axis + 2] = ink[axis + 2].max(glyph.bounds_64[axis + 2] as f32 / 64.0);
            }
        }
        if !ink[0].is_finite() {
            return Ok(());
        }
        let at = [
            (b[0] + b[2] - ink[0] - ink[2]) * 0.5,
            (b[1] + b[3] - ink[1] - ink[3]) * 0.5,
        ];
        self.place_text(layout, at, width + 1.0, color, false)?;
        Ok(())
    }

    /// A caller-supplied image (artwork, gamerpic) stretched over `b`.
    /// Draws `icon` filling `b`, cropped around its centre to `b`'s aspect, as OreUI's
    /// background-size cover does.
    pub(super) fn icon_ref_cover(&mut self, icon: IconRef, b: Bounds) -> Result<(), PaintError> {
        self.icon_ref(cover(icon, b), b)
    }

    pub(super) fn icon_ref(&mut self, icon: IconRef, b: Bounds) -> Result<(), PaintError> {
        self.push(
            b,
            UiVisual::Sprite {
                texture_page: icon.page,
                uv: icon.uv,
                color: [255; 4],
            },
        )?;
        Ok(())
    }

    pub(super) fn focus_target(&mut self, action: MenuAction, b: Bounds) -> Result<(), PaintError> {
        if self.capture_focus && b[2] > b[0] && b[3] > b[1] {
            let bounds = rect(b[0], b[1], b[2], b[3])?;
            self.focus_hits.push((action, bounds));
            self.focus_targets.push(SettingsFocusTarget {
                action,
                bounds,
                landmark: self.focus_parent,
            });
        }
        Ok(())
    }

    pub(super) fn hit(&mut self, action: MenuAction, b: Bounds) -> Result<(), PaintError> {
        self.focus_target(action, b)?;
        self.pointer_hit(action, b)
    }

    /// Intersects window bounds with the current scroll viewport.
    pub(super) fn clipped(&self, b: Bounds) -> Bounds {
        match self.clip {
            Some((_, c)) => [
                b[0].max(c[0]),
                b[1].max(c[1]),
                b[2].min(c[2]),
                b[3].min(c[3]),
            ],
            None => b,
        }
    }

    /// Publishes a clipped pointer target without changing the authored focus order.
    pub(super) fn pointer_hit(&mut self, action: MenuAction, b: Bounds) -> Result<(), PaintError> {
        let b = self.clipped(b);
        if b[2] <= b[0] || b[3] <= b[1] {
            return Ok(());
        }
        let area = rect(b[0], b[1], b[2], b[3])?;
        self.hits.push((action, area));
        Ok(())
    }

    /// Starts clipping to `viewport` for the scroll view `key`; draw its
    /// content shifted up by the returned offset, then call [`Self::end_scroll`].
    pub(super) fn begin_scroll(
        &mut self,
        key: &str,
        viewport: Bounds,
    ) -> Result<Scroll, PaintError> {
        let area = self.local(viewport)?;
        let id = UiNodeId::new(*self.next);
        let parent = self.clip.map(|(id, _)| id);
        self.nodes
            .push(UiNode::new(id, parent, area).with_clip_children(true));
        *self.next = self.next.saturating_add(1);
        let outer = self.clip.replace((id, viewport));
        Ok(Scroll {
            id,
            first_node: self.nodes.len(),
            key: key.to_owned(),
            viewport,
            outer,
            offset: self.offsets.get(key).copied().unwrap_or(0.0),
        })
    }

    /// Ends a viewport using the lowest directly attached content node as its extent.
    pub(super) fn end_scroll_to_fit(&mut self, scroll: Scroll) -> Result<(), PaintError> {
        let content = self.nodes[scroll.first_node..]
            .iter()
            .filter(|node| node.parent() == Some(scroll.id))
            .map(|node| node.bounds().max().y() + scroll.offset)
            .fold(0.0, f32::max);
        self.end_scroll(scroll, content)
    }

    /// Ends `scroll` with `content` logical px drawn: a thumb shows when it
    /// overflows, and the view takes wheel and drag input next frame.
    pub(super) fn end_scroll(&mut self, scroll: Scroll, content: f32) -> Result<(), PaintError> {
        self.clip = scroll.outer;
        let v = scroll.viewport;
        let height = v[3] - v[1];
        let max = (content - height).max(0.0);
        let offset = scroll.offset.min(max);
        let (mut track, mut thumb) = (None, None);
        if max > 0.0 {
            let width = self.r(if self.settings_scrollbars { 1.2 } else { 0.6 });
            let side = (height * height / content).max(self.r(2.0)).min(height);
            let top = v[1] + offset / max * (height - side);
            let bar = [v[2] - width, top, v[2], top + side];
            if self.settings_scrollbars {
                let x = v[2] - width * 0.5;
                self.fill(
                    [x - self.r(EDGE), v[1], x + self.r(EDGE), v[3]],
                    [88, 88, 90, 255],
                )?;
                self.fill(bar, super::theme::BORDER)?;
                let e = self.r(EDGE);
                self.fill(
                    [bar[0] + e, bar[1] + e, bar[2] - e, bar[3] - e],
                    super::theme::NEUTRAL20.fill,
                )?;
                self.fill(
                    [
                        bar[0] + e,
                        (bar[3] - self.r(0.4) - e).max(bar[1] + e),
                        bar[2] - e,
                        bar[3] - e,
                    ],
                    [88, 88, 90, 255],
                )?;
            } else {
                self.fill(
                    bar,
                    [TEXT_DIMMEST[0], TEXT_DIMMEST[1], TEXT_DIMMEST[2], 160],
                )?;
            }
            track = Some(rect(v[2] - width, v[1], v[2], v[3])?);
            thumb = Some(rect(bar[0], bar[1], bar[2], bar[3])?);
        }
        self.scrolls.push(ScrollArea {
            key: scroll.key,
            viewport: rect(v[0], v[1], v[2], v[3])?,
            scale: 1.0,
            offset,
            max,
            speed: self.r(6.0),
            track,
            thumb,
            engine: None,
            draggable: true,
        });
        Ok(())
    }
}

/// Crops image UVs around their center, matching OreUI `lm` background-size cover.
fn cover(mut icon: IconRef, bounds: Bounds) -> IconRef {
    let [left, top, right, bottom] = icon.uv;
    let width = f32::from(right - left);
    let height = f32::from(bottom - top);
    let aspect = (bounds[2] - bounds[0]) / (bounds[3] - bounds[1]);
    if width <= 0.0 || height <= 0.0 || !aspect.is_finite() || aspect <= 0.0 {
        return icon;
    }
    if width / height > aspect {
        let crop = ((width - height * aspect) * 0.5).round() as u16;
        icon.uv[0] += crop;
        icon.uv[2] -= crop;
    } else {
        let crop = ((height - width / aspect) * 0.5).round() as u16;
        icon.uv[1] += crop;
        icon.uv[3] -= crop;
    }
    icon
}

/// `width` in layout units, rounded up: a width derived from a measurement must not lose its last
/// unit to float error, or a word that exactly fits wraps mid-word.
fn layout_width(width: f32, min: f32) -> u32 {
    (width.max(min) * 64.0).ceil() as u32
}

#[cfg(test)]
mod scroll_tests {
    use super::super::review_tests::paint;
    use std::collections::HashMap;

    #[test]
    fn end_scroll_keeps_thumb_inside_tiny_and_zero_height_viewports() {
        let (areas, _, _) = paint(HashMap::new(), |canvas| {
            let empty = canvas
                .begin_scroll("empty", [10.0, 20.0, 200.0, 20.0])
                .unwrap();
            canvas.end_scroll(empty, 500.0).unwrap();

            for settings in [false, true] {
                canvas.settings_scrollbars = settings;
                let tiny = canvas
                    .begin_scroll(
                        if settings { "tiny-settings" } else { "tiny" },
                        [10.0, 20.0, 200.0, 28.0],
                    )
                    .unwrap();
                canvas.end_scroll(tiny, 500.0).unwrap();
            }
        });
        assert_eq!(areas.len(), 3);
        assert_eq!(areas[0].key, "empty");
        for area in &areas {
            let thumb = area.thumb.expect("overflowing viewport has a thumb");
            let track = area.track.expect("overflowing viewport has a track");
            assert!(thumb.min().y() >= area.viewport.min().y());
            assert!(thumb.max().y() <= area.viewport.max().y());
            assert_eq!(track.min().y(), area.viewport.min().y());
            assert_eq!(track.max().y(), area.viewport.max().y());
        }
    }

    #[test]
    fn end_scroll_paints_settings_thumb_inside_a_short_viewport() {
        let (_, _, nodes) = paint(HashMap::new(), |canvas| {
            canvas.settings_scrollbars = true;
            let short = canvas
                .begin_scroll("short", [10.0, 20.0, 200.0, 22.0])
                .unwrap();
            canvas.end_scroll(short, 500.0).unwrap();
        });
        assert!(nodes.len() > 1);
        for node in &nodes {
            let bounds = node.bounds();
            assert!(
                bounds.min().y() >= 20.0 && bounds.max().y() <= 22.0,
                "{bounds:?} paints outside the viewport"
            );
        }
    }
}
