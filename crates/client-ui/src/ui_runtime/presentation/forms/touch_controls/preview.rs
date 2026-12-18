use super::*;
use launcher::menu::{MenuAction, MenuView, settings_options::touch_layout::TouchLayoutPreview};
use ui::UiRect;
use ui_engine::engine::rect;

use super::super::fallback::{clip, solid};

impl UiPresentationRuntime {
    /// Paints a detached HUD and its settings actions without publishing gameplay hit regions.
    #[allow(
        clippy::too_many_arguments,
        reason = "The preview shares the menu paint frame."
    )]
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
        let height = oreui::touch_layout_preview::controls_height(content, metrics);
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
        stage_metrics.scale = ui::UiScale::new_display(metrics.scale.get() * scale)
            .map_err(UiPresentationError::Geometry)?;
        stage_metrics.gui_scale *= scale;
        solid(
            nodes,
            next,
            self.solid_texture_page,
            rect(0., 0., content[0], height)?,
            ui::oreui_theme::NEUTRAL100,
        );
        let stage_root = clip(nodes, next, rect(margin, 0., margin + stage[0], height)?);
        let start = nodes.len();
        self.paint_touch_controls(runtime, nodes, next, stage_metrics, stage, Some(stage_safe))?;
        let touch = nodes.split_off(start);
        nodes.extend(touch.into_iter().map(|node| {
            if node.parent().is_some() {
                node
            } else {
                let id = node.id();
                node.with_identity(id, Some(stage_root))
            }
        }));
        let window = [
            content[0] + safe.left() + safe.right(),
            content[1] + safe.top() + safe.bottom(),
        ];
        let overlapping = self
            .screens
            .touch_preview
            .frame
            .as_ref()
            .is_some_and(|frame| {
                let bounds: Vec<_> = frame
                    .hits
                    .iter()
                    .filter_map(|hit| {
                        let id = control_id(hit.pressed.as_deref())
                            .filter(|&id| placeable_control(id))?;
                        region_bounds(frame, hit, window, id).map(|region| region.bounds)
                    })
                    .collect();
                bounds.iter().enumerate().any(|(index, a)| {
                    bounds[..index].iter().any(|b| {
                        (0..2).all(|axis| a.min[axis] < b.max[axis] && b.min[axis] < a.max[axis])
                    })
                })
            });
        let translate = |key: &str| runtime.translation(key);
        let hits = oreui::touch_layout_preview::paint(
            view,
            preview,
            overlapping,
            &mut PaintFrame {
                layouts: &mut self.layouts,
                font: &self.font,
                metrics,
                solid_page: self.solid_texture_page,
                safe_area: self.safe_area,
                content,
                translate: &translate,
                language: runtime.text_generation(),
                now: self.clock.seconds(),
                nodes,
                next,
                renderers: &mut [],
            },
        )?;
        self.window_hits(hits)
    }
}
