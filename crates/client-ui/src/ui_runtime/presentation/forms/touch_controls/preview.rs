//! Detached touch-control previews behind the share and import footers in Settings.

use super::super::{fallback::clip, menu_sounds::MenuSounds};
use super::*;
use launcher::menu::{MenuAction, MenuView, settings_options::touch_layout::TouchLayoutPreview};
use oreui::touch_layout_preview::Footer;
use ui::UiRect;
use ui_engine::engine::rect;

impl UiPresentationRuntime {
    /// Paints a detached HUD and its settings actions without publishing gameplay hit regions.
    pub(in super::super::super) fn append_touch_layout_preview(
        &mut self,
        runtime: &UiRuntime,
        view: &MenuView,
        preview: &TouchLayoutPreview,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        content: [f32; 2],
    ) -> Result<Vec<(MenuAction, UiRect)>, UiPresentationError> {
        let setup = match preview {
            TouchLayoutPreview::Share => view.settings_options.touch_setup(),
            TouchLayoutPreview::Import(setup) => setup.clone(),
        };
        let state = &mut self.screens.touch_preview;
        state.enabled = true;
        let mode = setup.control_mode();
        if state.mode != mode {
            state.mode = mode;
            state.base_viewport = None;
        }
        state.saved = setup.layout;
        let translate = |key: &str| runtime.translation(key);
        let footer_metrics = self.screens.oreui.accessibility_metrics(metrics);
        let footer = Footer::begin(
            view,
            preview,
            &mut PaintFrame {
                layouts: &mut self.text.layouts,
                font: &self.text.font,
                metrics: footer_metrics,
                solid_page: self.images.solid_texture_page,
                safe_area: self.safe_area,
                content,
                translate: &translate,
                language: runtime.text_generation(),
                now: self.time.clock.seconds(),
                nodes: &mut *nodes,
                next: &mut *next,
                renderers: &mut [],
            },
        )?;
        let height = footer.controls_height();
        let scale = height / content[1];
        let stage = [content[0] * scale, height];
        let margin = (content[0] - stage[0]) * 0.5;
        let safe = self.safe_area;
        let stage_safe = ui::SafeArea::new(
            safe.left() + margin,
            safe.top(),
            safe.right() + margin,
            safe.bottom() + content[1] - height,
        )
        .map_err(UiPresentationError::Geometry)?;
        let mut stage_metrics = metrics;
        stage_metrics.scale = ui::UiScale::display_clamped(metrics.scale.get() * scale)
            .map_err(UiPresentationError::Geometry)?;
        stage_metrics.gui_scale *= scale;
        let stage_root = clip(nodes, next, rect(margin, 0., margin + stage[0], height)?);
        let start = nodes.len();
        self.paint_touch_controls(runtime, nodes, next, stage_metrics, stage, Some(stage_safe))?;
        for node in &mut nodes[start..] {
            if node.parent().is_none() {
                *node = node.clone().with_identity(node.id(), Some(stage_root));
            }
        }
        let window = [
            content[0] + safe.left() + safe.right(),
            content[1] + safe.top() + safe.bottom(),
        ];
        let overlapping = self
            .screens
            .touch_preview
            .frame
            .as_ref()
            .is_some_and(|frame| controls_overlap(frame, window));
        let targets = footer.paint(
            view,
            preview,
            overlapping,
            &mut PaintFrame {
                layouts: &mut self.text.layouts,
                font: &self.text.font,
                metrics: footer_metrics,
                solid_page: self.images.solid_texture_page,
                safe_area: self.safe_area,
                content,
                translate: &translate,
                language: runtime.text_generation(),
                now: self.time.clock.seconds(),
                nodes,
                next,
                renderers: &mut [],
            },
        )?;
        self.screens.menu_sounds = MenuSounds::OreUi;
        self.projections.menu_focus_geometry = self.window_focus_targets(targets.focus)?;
        self.window_hits(targets.hits)
    }
}

/// Whether any two placeable controls share screen space.
fn controls_overlap(frame: &EngineFrame, window: [f32; 2]) -> bool {
    let bounds: Vec<_> = frame
        .hits
        .iter()
        .filter_map(|hit| {
            let id = control_id(hit.pressed.as_deref()).filter(|&id| placeable_control(id))?;
            region_bounds(frame, hit, window, id).map(|region| region.bounds)
        })
        .collect();
    bounds.iter().enumerate().any(|(index, a)| {
        bounds[..index]
            .iter()
            .any(|b| (0..2).all(|axis| a.min[axis] < b.max[axis] && b.min[axis] < a.max[axis]))
    })
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
