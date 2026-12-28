//! Draws the showing data-driven form and exposes its targets to input.

use oreui::data_driven_screen::{FormHit, FormItem};
use ui::{UiNode, UiPoint};
use ui_engine::engine::screen::PaintFrame;
use ui_engine::text_metrics::TextMetrics;

use super::super::{UiPresentationError, UiPresentationRuntime};
use crate::ui_runtime::UiRuntime;

impl UiPresentationRuntime {
    /// Paints the showing form; a new form instance starts unscrolled.
    pub(in super::super) fn append_data_driven_screen(
        &mut self,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        size: [f32; 2],
    ) -> Result<(), UiPresentationError> {
        let instance = runtime
            .data_driven_ui()
            .active()
            .map(|active| active.instance);
        if self.screens.data_driven_form != instance {
            self.screens.data_driven.reset();
            self.screens.data_driven_form = instance;
        }
        let Some(mut form) = runtime.data_driven_form() else {
            return Ok(());
        };
        if let Some(engine) = self.engine.as_mut() {
            let first = engine.textures.server_page;
            let images = form.items.iter().filter_map(|entry| match &entry.item {
                FormItem::Image { pack, src, .. } => Some((pack.as_str(), src.as_str())),
                _ => None,
            });
            let placements = engine.textures.atlas_mut().require_pack_images(images);
            let icons = form
                .items
                .iter_mut()
                .filter_map(|entry| match &mut entry.item {
                    FormItem::Image { icon, .. } => Some(icon),
                    _ => None,
                });
            for (icon, placement) in icons.zip(placements) {
                *icon = placement.map(|texture| {
                    let [x, y, w, h] = texture.rect;
                    ui::IconRef {
                        page: first + texture.page,
                        uv: [x, y, x + w, y + h],
                        glint: false,
                        color_mask: None,
                    }
                });
            }
        }
        let focus = runtime.data_driven_focus_items();
        self.screens.data_driven.set_editing(focus.editing);
        self.screens
            .data_driven
            .set_open_dropdown(focus.open_dropdown);
        let mut frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics: self.screens.oreui.accessibility_metrics(metrics),
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content: size,
            translate: &|_| None,
            language: [0; 3],
            now: self.time.clock.seconds(),
            nodes,
            next,
            renderers: &mut [],
        };
        Ok(self.screens.data_driven.paint(&form, &mut frame)?)
    }

    /// The [`ActiveScreen::instance`](crate::ui_runtime::data_driven::ActiveScreen::instance)
    /// the last paint drew, whose targets the hit tests read.
    pub fn data_driven_painted_form(&self) -> Option<u64> {
        self.screens.data_driven_form
    }

    /// Forgets the closed form's targets, scroll and instance, so a later form starts fresh even
    /// if the server reuses its id.
    pub(in super::super) fn retire_data_driven_screen(&mut self) {
        if self.screens.data_driven_form.is_some() {
            self.screens.data_driven.reset();
            self.screens.data_driven_form = None;
        }
    }

    /// What a press at the window-logical `position` hits on the data-driven form.
    pub fn hit_test_data_driven(&self, position: UiPoint) -> Option<FormHit> {
        self.screens.data_driven.hit(position)
    }

    /// Where window-logical `x` lies along the thumb travel of the slider with `key`, 0 to 1.
    pub fn data_driven_slider_fraction(&self, key: usize, x: f32) -> Option<f32> {
        self.screens.data_driven.slider_fraction(key, x)
    }

    /// Where `hit` drew last frame, in window-logical px.
    pub fn data_driven_target(&self, hit: FormHit) -> Option<ui::UiRect> {
        self.screens.data_driven.target(hit)
    }

    /// Tracks the pointer and the held control for next frame's hover and press state.
    pub fn set_data_driven_pointer(&mut self, position: Option<UiPoint>, pressed: Option<FormHit>) {
        self.screens.data_driven.set_pointer(position);
        self.screens.data_driven.set_pressed(pressed);
    }

    /// Scrolls the open option list under `position`, or else the form's control column, by
    /// `delta` logical px.
    pub fn scroll_data_driven(&mut self, position: Option<UiPoint>, delta: f32) {
        self.screens.data_driven.scroll_at(position, delta);
    }

    /// The data-driven form's targets from the last frame.
    #[cfg(test)]
    pub fn data_driven_hits(&self) -> &[(FormHit, ui::UiRect)] {
        self.screens.data_driven.hits()
    }
}
