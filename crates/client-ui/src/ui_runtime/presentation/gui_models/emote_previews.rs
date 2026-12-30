//! The dances an open emote wheel shows, each performed by its own copy of the player.

use client_world::ui_read::LocalPlayerUi;
use launcher::menu::settings_options::EMOTE_SLOT_COUNT;
use ui::{IconRef, UiNode, UiVisual};

use super::{
    super::{UiPresentationRuntime, player_preview},
    hud_model::HudModel,
    icon_key,
    live_player::LivePlayer,
};
use crate::ui_runtime::emotes::EmoteState;

/// One wheel slice's performer. It wears the player's skin, cape and cosmetics, without armor,
/// held items or pets that would cover the moves.
#[derive(Default)]
pub(super) struct Performer {
    pub(super) player: LivePlayer,
    pub(super) model: std::sync::Mutex<HudModel>,
}

#[derive(Default)]
pub(super) struct EmotePreviews {
    /// Boxed, because together they would overflow the stack of the thread that builds them.
    pub(super) performers: [Box<Performer>; EMOTE_SLOT_COUNT],
    captured: bool,
}

impl UiPresentationRuntime {
    /// The placeholder the slice at `slot` paints. Each differs from the player preview and from
    /// the others by the raster rows it leaves out, so a node names the performer that fills it.
    pub(in crate::ui_runtime::presentation) fn emote_preview_icon(
        &self,
        slot: usize,
    ) -> Option<IconRef> {
        const {
            assert!(
                ui_screens::emote_screen::EMOTE_PREVIEW_COUNT
                    < player_preview::PREVIEW_HEIGHT as usize
            )
        };
        let mut icon = self.player_preview_icon()?;
        icon.uv[3] -= slot as u16 + 1;
        Some(icon)
    }

    /// Poses a performer for each dance the wheel shows, or releases them all once it closes.
    /// Every clip restarts at its end, including those that hold their last pose when played.
    pub fn capture_emote_previews(
        &mut self,
        local: Option<LocalPlayerUi<'_>>,
        emotes: &EmoteState,
        now_millis: u64,
    ) {
        if !emotes.is_open() {
            if self.gui_models.emote_previews.captured {
                self.gui_models.emote_previews = EmotePreviews::default();
            }
            return;
        }
        self.gui_models.emote_previews.captured = true;
        let seconds = now_millis as f64 / 1_000.0;
        let motion = self.gui_models.live_player.hat_motion.clone();
        for (slot, emote) in emotes.display_slots().into_iter().enumerate() {
            let emote = emote.map(|emote| (emote, seconds.rem_euclid(emote.duration_seconds())));
            self.swap_performer(slot);
            self.gui_models.live_player.hat_motion.clone_from(&motion);
            self.capture_live_pose(local.filter(|_| emote.is_some()), false, emote);
            self.swap_performer(slot);
        }
    }

    /// Exchanges the live player with a performer, so both are posed by the same capture.
    fn swap_performer(&mut self, slot: usize) {
        std::mem::swap(
            &mut self.gui_models.live_player,
            &mut self.gui_models.emote_previews.performers[slot].player,
        );
    }

    /// Fills each slice's placeholder with its performer. One this frame has no room for keeps
    /// the still player.
    pub(super) fn apply_emote_previews(&self, nodes: &mut [UiNode]) {
        if !self.gui_models.emote_previews.captured {
            return;
        }
        for slot in 0..EMOTE_SLOT_COUNT {
            let Some(key) = self.emote_preview_icon(slot).map(icon_key) else {
                return;
            };
            let Some((index, color)) =
                nodes
                    .iter()
                    .enumerate()
                    .find_map(|(index, node)| match node.visual() {
                        UiVisual::Sprite {
                            texture_page,
                            uv,
                            color,
                        } if (*texture_page, *uv) == key => Some((index, *color)),
                        _ => None,
                    })
            else {
                continue;
            };
            self.gui_models
                .player_model_drawn
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let mesh = self.emote_preview_mesh(slot, |indices, batches| {
                ui::UiTree::check_visual_budget_with_mesh(
                    nodes.iter().map(UiNode::visual),
                    indices,
                    batches,
                    1,
                )
                .is_ok_and(|bound| bound <= ui::UiLimits::MAX_DRAW_BATCHES)
            });
            let Some(mesh) = mesh else { continue };
            self.gui_models.emote_previews.performers[slot]
                .model
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .add_scope(nodes[index].id().get());
            nodes[index] = nodes[index]
                .clone()
                .with_visual(UiVisual::TintedMesh { mesh, color });
        }
    }
}

#[cfg(test)]
mod tests;
