//! Shows the roster while its key is held and nothing else owns the screen.

use launcher::menu::settings_options::SettingId;
use ui::UiNode;

use super::super::{UiPresentationError, UiPresentationRuntime};
use crate::ui_runtime::UiRuntime;
use ui_engine::engine::screen::PaintFrame;
use ui_engine::text_metrics::TextMetrics;
use ui_screens::{
    contributor_badge,
    player_list::{Badge, PlayerList},
};

impl UiPresentationRuntime {
    /// Releases previous-session skin handles and their prepared atlas sources.
    pub(in super::super) fn clear_player_list(&mut self) {
        self.screens.player_list = None;
        if let Some(engine) = self.engine.as_deref() {
            let mut textures = engine.textures.lock();
            textures.set_client_rasters(
                ui_screens::player_list::PORTRAIT_RASTER_NAMESPACE,
                &Default::default(),
            );
            textures.set_client_rasters(
                crate::ui_runtime::player_roster::PLAYER_HEADS_NAMESPACE,
                &Default::default(),
            );
        }
        self.player_heads_signature = None;
        self.player_heads_admitted = false;
        self.player_heads_rasters_revision = 0;
    }

    /// Whether the player list the last build drew has a newly finished head to show.
    pub(in super::super) fn player_list_portraits_waiting(&self) -> bool {
        self.projections.player_list_painted
            && (self.screens.player_list.as_ref()).is_some_and(PlayerList::portraits_waiting)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn append_player_list(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        content: [f32; 2],
    ) -> Result<(), UiPresentationError> {
        if !runtime.player_list_held()
            || runtime.ui_focused(player)
            || self.menu.menu_view.is_some()
            || self.loading_stage.is_some()
            || self
                .screens
                .chat
                .settings
                .options()
                .value(SettingId::HideHud)
                != 0
        {
            return Ok(());
        }
        let available_y = self.touch_roster_region(runtime, nodes, next, metrics, content)?;
        let Some(renderer) = self.engine.as_deref() else {
            return Ok(());
        };
        let list = self
            .screens
            .player_list
            .get_or_insert_with(PlayerList::default);
        let mut paint_frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content,
            translate: &|_| None,
            language: runtime.text_generation(),
            now: 0.0,
            nodes,
            next,
            renderers: &mut [],
        };
        let rows = runtime.session.player_roster.rows();
        if PlayerList::shown(rows)
            .iter()
            .any(|row| row.badge == Some(Badge::Contributor))
        {
            let step = self
                .time
                .clock
                .steps_until(0, contributor_badge::STEP_MILLIS, |step| {
                    Some(contributor_badge::next_change(step))
                });
            list.set_badge_frame(contributor_badge::frame(step));
        }
        list.set_header(runtime.session.player_roster.level_name());
        list.paint(renderer, rows, &mut paint_frame, available_y)?;
        self.projections.player_list_painted = true;
        Ok(())
    }
}

#[cfg(test)]
#[path = "player_list_tests.rs"]
mod tests;
