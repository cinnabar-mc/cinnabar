//! The models a pack's render controllers draw on the player in first person, such as a gun.
use super::*;
use crate::presentation::{actors::ActorPresentationBatch, entity_layers::FirstPersonLayers};
use render_model::{
    ACTOR_LAYER_BODY, ActorArtworkLocation, hand::HAND_LAYER_RUNTIME_ID, pack_actor_light,
};

/// Takes the pack models out of the held items, whose own pass draws no pack material.
pub(in super::super) fn take_held(
    items: &mut [Option<(FirstPersonItem, HandItemAtlas)>; 2],
) -> Vec<(ActorRigSubmission, ActorArtworkLocation)> {
    items
        .iter_mut()
        .filter_map(|item| item.take_if(|(item, _)| item.pack_model))
        .flat_map(|(item, _)| std::iter::once(item.presentation).chain(item.overlays))
        .map(|layer| (layer.submission, layer.location))
        .collect()
}

impl HandSource {
    /// Whether the actor shader draws anything of this hand.
    pub(in super::super) fn draws_models(&self) -> bool {
        !self.models.is_empty() || !self.held_models.is_empty()
    }

    /// Draws what the pack's controllers draw instead of the built-in arms. An arm posed in its
    /// own camera frame, as the 1.12 and Java hands are, keeps that pose while the pack shows it.
    pub(super) fn apply_pack(&mut self, pack: FirstPersonLayers) {
        if pack.body.is_none() || self.body.is_none() || self.body_camera.is_none() {
            self.body = pack.body;
            self.body_camera = None;
        }
        self.models = pack.models;
    }

    /// Adds the models to the actor frame, whose geometry and artwork they use, in the hand's
    /// camera space. False when there are none.
    pub(in super::super) fn append_models(
        &self,
        batch: &mut ActorPresentationBatch,
        light: HandRigLight,
        (partial_tick, glint): (f32, Option<&render_scene::UiGlintSettings>),
    ) -> bool {
        let placement = hand_camera_from_rig(self.presentation.authored_scale, self.motion);
        let world_light = pack_actor_light(light.block_level as u8, light.sky_level as u8);
        for (index, (model, location)) in self.models.iter().chain(&self.held_models).enumerate() {
            let mut model = model.clone();
            model.input.identity.runtime_id = HAND_LAYER_RUNTIME_ID;
            model.input.identity.layer = ACTOR_LAYER_BODY + index as u8;
            model.world_from_actor = placement;
            if model.light != render_model::pack_actor_light_without_lightmap() {
                model.light = world_light;
            }
            super::super::equipment_layers::animate_glint(&mut model, partial_tick, glint);
            batch.artwork.insert(model.input.identity, *location);
            batch.submissions.push(model);
        }
        self.draws_models()
    }
}
