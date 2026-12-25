//! Draws an active NPC dialogue form through the NPC screen and records its frame.

use json_ui::ViewState;
use protocol::NpcDialogueForm;
use ui::UiNode;

use super::super::{UiPresentationError, UiPresentationRuntime};
use crate::ui_runtime::{ServerFormIdentity, UiRuntime};
use ui_engine::engine::screen::PaintFrame;
use ui_engine::text_metrics::TextMetrics;

impl UiPresentationRuntime {
    /// Draw `npc` through the engine; `Ok(false)` leaves it to the fallback.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn append_npc_dialogue(
        &mut self,
        runtime: &UiRuntime,
        npc: &NpcDialogueForm,
        identity: ServerFormIdentity,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        width: f32,
        height: f32,
    ) -> Result<bool, UiPresentationError> {
        let Some(renderer) = self.engine.as_deref() else {
            return Ok(false);
        };
        let budget = protocol::FormTextBudget::default();
        let resolved = npc.resolved(&|text| runtime.resolve_form_text(text, &budget));
        let view: &ViewState = &runtime.server_forms().engine().view;
        let translate = |key: &str| runtime.translation(key);
        let rollback = (nodes.len(), *next);
        let mut portrait = self.gui_models.npc_portrait.renderer();
        let mut paint_frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content: [width, height],
            translate: &translate,
            language: runtime.text_generation(),
            now: self.time.clock.seconds(),
            nodes: &mut *nodes,
            next: &mut *next,
            renderers: &mut [&mut portrait],
        };
        match ui_screens::npc::paint(
            renderer,
            &resolved,
            view,
            &self.time.scene_clock,
            &mut paint_frame,
        ) {
            Ok(Some(frame)) => {
                self.projections.form.frame = Some((identity, frame));
                self.gui_models.npc_portrait.placed = portrait.placed;
                Ok(true)
            }
            Ok(None) | Err(_) => {
                nodes.truncate(rollback.0);
                *next = rollback.1;
                Ok(false)
            }
        }
    }
}
