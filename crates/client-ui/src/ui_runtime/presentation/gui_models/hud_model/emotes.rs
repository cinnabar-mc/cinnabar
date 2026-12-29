//! Draws an emote wheel slice's performer.

use super::super::live_player::ModelGeometry;
use super::*;

const SLOT_INSET: f32 = 0.08;

impl UiPresentationRuntime {
    /// Fits the performer's current pose inside its wheel slot after mesh admission.
    pub(in super::super) fn emote_preview_mesh(
        &self,
        slot: usize,
        admit: impl Fn(usize, usize) -> bool,
    ) -> Option<Arc<UiMesh>> {
        let performer = &self.gui_models.emote_previews.performers[slot];
        let player = &performer.player;
        player.body.geometry.as_ref()?;
        let menu = &self.preview.menu_preview_model;
        let cape = menu
            .cape_key
            .as_deref()
            .and_then(|key| self.menu_artwork_icon(key))
            .map(|icon| (&player.cape, icon));
        let hats = menu.cosmetics.iter().filter_map(|item| {
            let hat = player.hats.get(item)?;
            let icon = self.menu_artwork_icon(hat.texture_key.as_deref()?)?;
            (!hat.is_pet && !hat.companion).then_some((hat, icon))
        });
        let rig = Rig::new(
            self.preview.player_preview_pose.unwrap_or_default(),
            PreviewView::Hud,
            self.preview.player_preview_bob,
            [false; 2],
        );
        let (screen, light) = projection(&rig, 6);
        let mut model = performer
            .model
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        model.begin();
        let layers: [(&ModelGeometry, IconRef); 1] = [(&player.body, self.skin_icon()?)];
        for (source, icon) in layers.into_iter().chain(cape).chain(hats) {
            let Some(geometry) = &source.geometry else {
                continue;
            };
            model.layer(
                &geometry.vertices,
                source
                    .transforms
                    .iter()
                    .map(|frame| screen * Mat4::from(*frame)),
                source
                    .transforms
                    .iter()
                    .map(|frame| normal_frame(light * Mat3::from(frame.matrix3), true)),
                icon,
                icon.color_mask,
                [0.0; 4],
            )?;
        }
        model.finish(Some(SLOT_INSET), |_, _, indices, batches| {
            admit(indices, batches)
        })
    }
}
