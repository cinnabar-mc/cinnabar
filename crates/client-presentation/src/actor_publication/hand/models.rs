//! The models a pack's render controllers draw on the player in first person, such as a gun.
use super::*;
use crate::presentation::{
    actors::ActorPresentationBatch, entity_layers::FirstPersonLayers, equipment::LAYER_MAIN_HAND,
};
use render_model::{
    ACTOR_LAYER_BODY, ActorArtworkLocation, hand::HAND_LAYER_RUNTIME_ID, pack_actor_light,
};

/// Takes the pack models out of the held items, whose own pass draws no pack material. A model
/// whose first layer has composed artwork, such as a shield's banner, leaves that layer behind.
pub(in super::super) fn take_held(
    items: &mut [Option<(FirstPersonItem, HandItemAtlas)>; 2],
) -> Vec<(ActorRigSubmission, ActorArtworkLocation)> {
    items
        .iter_mut()
        .flat_map(|slot| {
            let overlays = slot
                .as_mut()
                .map(|(item, _)| std::mem::take(&mut item.overlays));
            slot.take_if(|(item, _)| item.pack_model)
                .map(|(item, _)| item.presentation)
                .into_iter()
                .chain(overlays.into_iter().flatten())
        })
        .map(|layer| (layer.submission, layer.location))
        .collect()
}

impl HandSource {
    /// Whether the actor shader draws anything of this hand.
    pub(in super::super) fn draws_models(&self) -> bool {
        !self.models.is_empty() || !self.held_models.is_empty()
    }

    /// Draws what the pack's controllers draw instead of the built-in arms. An arm posed in its
    /// own camera frame, as the 1.12 and Java hands are, keeps that pose and the bones they show.
    pub(in super::super) fn apply_pack(&mut self, pack: FirstPersonLayers, empty_handed: bool) {
        if self.body_camera.is_some()
            && let Some(arm) = self.body.take()
        {
            self.body = pack.mask(arm);
        } else {
            let mut skins = pack.skins.into_iter();
            self.body = skins.next();
            self.skins = skins.collect();
            self.body_camera = None;
        }
        self.models = pack.models;
        self.hides_empty_hand = empty_handed && self.body.is_none();
    }

    /// The main hand's pack model where the hand draws it; `None` when an item draws there.
    pub(in super::super) fn main_model(&self) -> Option<ActorRigSubmission> {
        let (model, _) = self
            .held_models
            .iter()
            .find(|(model, _)| model.input.identity.layer == LAYER_MAIN_HAND)?;
        Some(ActorRigSubmission {
            world_from_actor: self.rig_placement(),
            position_remainder: [0.0; 3],
            ..model.clone()
        })
    }

    /// Adds the models to the actor frame, whose geometry and artwork they use, in the hand's
    /// camera space. They come first: a full frame drops the actors submitted last. False when
    /// there are none.
    pub(in super::super) fn append_models(
        &self,
        batch: &mut ActorPresentationBatch,
        light: HandRigLight,
        (partial_tick, glint): (f32, Option<&render_scene::UiGlintSettings>),
    ) -> bool {
        let placement = self.rig_placement();
        let world_light = pack_actor_light(light.block_level as u8, light.sky_level as u8);
        let models = self.models.iter().chain(&self.held_models).enumerate();
        let layers = models.map(|(index, (model, location))| {
            let mut model = model.clone();
            model.input.identity.runtime_id = HAND_LAYER_RUNTIME_ID;
            model.input.identity.layer = ACTOR_LAYER_BODY + index as u8;
            model.world_from_actor = placement;
            model.position_remainder = [0.0; 3];
            if model.light != render_model::pack_actor_light_without_lightmap() {
                model.light = world_light;
            }
            super::super::equipment_layers::animate_glint(&mut model, partial_tick, glint);
            batch.artwork.insert(model.input.identity, *location);
            model
        });
        drop(batch.submissions.splice(0..0, layers));
        self.draws_models()
    }
}
