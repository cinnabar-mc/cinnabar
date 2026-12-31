//! A player's paced body and its assembly expire together with the resolved stacks.
use super::*;
use crate::presentation::{
    actors::{self, ActorPresentationBatch, ActorRigPresentation},
    equipment::EquipmentRuntime,
};
use render_model::{ACTOR_LAYER_BODY, ActorRigSubmission};

pub(super) struct Player {
    frame: u64,
    revision: client_world::ActorPresentationRevision,
    profile: render_api::CombatVisuals,
    skin: render_api::StandardSkin,
    body: ActorRigPresentation,
    styled: Option<ActorRigSubmission>,
    alpha: f32,
    artwork: [u8; 32],
    location: Option<render_model::ActorArtworkLocation>,
    light: u32,
    replay: bool,
}

/// Ordinary skin pixels have their own lifetime outside the motion revision.
fn skin(stream: &WorldStream, id: u64) -> Option<&render_api::StandardSkin> {
    let profile = stream.authority().actor_player_profile(id)?;
    let protocol::PlayerSkin::Standard(skin) = &profile.skin else {
        return None;
    };
    (skin.cape.is_none()
        && skin.geometry.is_none()
        && profile.unique_id == stream.authority().actor(id)?.unique_id)
        .then_some(skin)
}

impl RemoteEquipment {
    /// Retain the unmasked pose first. Only a completed layer pass permits replay.
    pub(crate) fn stage_player(
        &mut self,
        stream: &WorldStream,
        body: &ActorRigPresentation,
        profile: render_api::CombatVisuals,
        artwork: [u8; 32],
        alpha: f32,
    ) {
        let id = body.submission.input.identity.runtime_id;
        let (Some(skin), Some(revision)) = (
            skin(stream, id),
            stream.authority().actor_presentation_revision(id),
        ) else {
            return;
        };
        self.resolve(stream, id);
        let entry = self.entries.get_mut(&id).unwrap();
        let player = Player {
            frame: self.frame,
            revision,
            profile,
            skin: skin.clone(),
            body: body.clone(),
            styled: None,
            alpha,
            artwork,
            location: None,
            light: 0,
            replay: false,
        };
        if let Some(old) = entry.player.as_deref_mut() {
            *old = player;
        } else {
            entry.player = Some(Box::new(player));
        }
    }

    /// Recheck the actor's own slot, placement, lighting and independent equipment inputs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn held_player(
        &mut self,
        stream: &WorldStream,
        rig: &actor_animation::ActorRigSnapshot<'_>,
        actor: &client_world::ActorSnapshot,
        alpha: f32,
        profile: render_api::CombatVisuals,
        runtime: Option<&EquipmentRuntime>,
        view: Option<render_model::ActorCullView>,
        equipment_in_view: bool,
        artwork: [u8; 32],
    ) -> Option<ActorRigPresentation> {
        let id = actor.runtime_id;
        let entry = self.entries.get_mut(&id)?;
        let player = entry.player.as_deref_mut()?;
        if player.artwork != artwork
            || player.frame + 1 != self.frame
            || player.styled.is_none()
            || player.profile != profile
            || stream.authority().actor_presentation_revision(id)? != player.revision
            || skin(stream, id)? != &player.skin
            || (entry.frame != self.frame && entry.key != RemoteInputKey::of(stream, id))
            || (!entry.input.is_empty() && !entry.assembly.can_hold(runtime?))
        {
            return None;
        }
        let placed = actors::sampled_rig_placement(
            rig,
            actor,
            alpha,
            [
                rig.scale,
                rig.axis_scale[0],
                rig.axis_scale[1],
                rig.axis_scale[2],
            ],
        )?;
        let mut body = player.body.clone();
        let draw = &mut body.submission;
        draw.world_from_actor = placed.world_from_model;
        draw.position_remainder = actor.interpolated_position_remainder(alpha);
        body.world_yaw_degrees = placed.yaw;
        body.head_over_body = actors::wrap_degrees(
            actors::lerp_degrees(actor.previous_pose.head_yaw, actor.head_yaw, alpha) - placed.yaw,
        );
        if !equipment_in_view && !render_model::actor_rig_submission_is_visible(draw, view) {
            return None;
        }
        entry.frame = self.frame;
        entry.input.java = None;
        player.frame = self.frame;
        player.replay = true;
        Some(body)
    }

    /// Supply the original admitted transform only to draws sharing the body placement.
    pub(crate) fn basis(
        &self,
        draw: &ActorRigSubmission,
        stream: &WorldStream,
    ) -> Option<render_scene::actor::PlacementBasis> {
        let id = draw.input.identity.runtime_id;
        let player = self.entries.get(&id)?.player.as_ref()?;
        if player.frame != self.frame || !player.replay {
            return None;
        }
        let rig = stream.authority().actor_rig(id)?;
        let actor = stream.authority().actor(id)?;
        let [x, y, z, yaw] = actors::placement_rate(&rig, actor)?;
        if [x, y, z, yaw] == [0.; 4] {
            return None;
        }
        let body = &player.body.submission;
        Some(render_scene::actor::PlacementBasis {
            rows: body.world_from_actor,
            remainder: body.position_remainder,
            motion: [x, y, z, yaw, player.alpha],
        })
    }

    /// Only a successful placement in this frame can bypass assembly.
    pub(crate) fn replaying(&self, id: u64) -> bool {
        self.entries
            .get(&id)
            .and_then(|entry| entry.player.as_ref())
            .is_some_and(|player| player.frame == self.frame && player.replay)
    }

    /// Skin capacity and light are settled only after admission, before equipment styling.
    pub(crate) fn check_admission(&mut self, body: &ActorRigSubmission) -> bool {
        let Some(player) = self
            .entries
            .get_mut(&body.input.identity.runtime_id)
            .and_then(|entry| entry.player.as_deref_mut())
            .filter(|p| p.frame == self.frame)
        else {
            return false;
        };
        if player.replay
            && (body.route != player.body.submission.route || body.light != player.light)
        {
            player.replay = false;
            player.styled = None;
        }
        player.replay
    }

    /// Frame-local skin indices and current transforms belong to the new admission.
    pub(crate) fn restore_players(&mut self, batch: &mut ActorPresentationBatch) {
        for (index, draw) in batch.submissions.iter_mut().enumerate() {
            let identity = draw.input.identity;
            if identity.layer != ACTOR_LAYER_BODY {
                continue;
            }
            let Some(player) = self
                .entries
                .get_mut(&identity.runtime_id)
                .and_then(|entry| entry.player.as_deref_mut())
                .filter(|p| p.frame == self.frame)
            else {
                continue;
            };
            if player.replay {
                let styled = player.styled.as_ref().unwrap();
                batch.artwork.set(index, identity, player.location);
                *draw = ActorRigSubmission {
                    world_from_actor: draw.world_from_actor,
                    position_remainder: draw.position_remainder,
                    texture_layer: player
                        .location
                        .map_or(draw.texture_layer, |loc| loc.layer()),
                    ..styled.clone()
                };
            } else {
                player.light = draw.light;
            }
        }
    }

    /// A controller that adds models or changes artwork needs the normal ordered layer pass.
    pub(crate) fn finish_players(
        &mut self,
        batch: &ActorPresentationBatch,
        runtime: Option<&EquipmentRuntime>,
    ) {
        for (index, draw) in batch.submissions.iter().enumerate() {
            let identity = draw.input.identity;
            let Some(entry) = self.entries.get_mut(&identity.runtime_id) else {
                continue;
            };
            let Some(player) = entry
                .player
                .as_deref_mut()
                .filter(|p| p.frame == self.frame && !p.replay)
            else {
                continue;
            };
            if identity.layer == ACTOR_LAYER_BODY {
                if draw.route == player.body.submission.route
                    && draw.material.kind != assets::EntityRenderMaterial::Glint
                    && !draw.material.state.is_some_and(|s| s.glint)
                    && (entry.input.is_empty()
                        || runtime.is_some_and(|runtime| entry.assembly.can_replay(runtime)))
                {
                    player.styled = Some(draw.clone());
                    player.location = batch.artwork.at(index, identity);
                }
            } else if !super::super::is_armor_layer(identity.layer)
                && !matches!(
                    identity.layer,
                    super::super::LAYER_MAIN_HAND | super::super::LAYER_OFF_HAND
                )
            {
                player.styled = None;
            }
        }
    }
}
