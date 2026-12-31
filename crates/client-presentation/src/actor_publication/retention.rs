//! Hold paced actor samples while rechecking placement, admission and lighting.
use super::*;
use crate::presentation::{
    actors::{self, ActorPresentationBatch, body_light},
    equipment,
};
use std::time::Duration;

#[derive(Clone)]
pub(super) struct Epoch {
    pub session: u64,
    pub dimension: i32,
    pub local: u64,
    pub store: u64,
    pub catalog: u64,
    pub view: Option<ActorCullView>,
    pub sampling: u64,
    pub distance: render_api::EntityDistance,
    pub combat: render_api::CombatVisuals,
    pub style: Option<Arc<ui::mod_presentation::Presentation>>,
    pub equipment: Arc<crate::presentation::equipment::ActorEquipmentInput>,
    pub lod: actor_animation::AnimationLod,
}

impl Epoch {
    /// View changes are checked against each admission decision separately.
    fn matches(&self, next: &Self, wakeup: Duration) -> bool {
        self.session == next.session
            && self.dimension == next.dimension
            && self.local == next.local
            && self.store == next.store
            && self.catalog == next.catalog
            && self.view.is_some() == next.view.is_some()
            && self.distance == next.distance
            && self.combat == next.combat
            && self.style.as_ref().map(Arc::as_ptr) == next.style.as_ref().map(Arc::as_ptr)
            && (Arc::ptr_eq(&self.equipment, &next.equipment) || self.equipment == next.equipment)
            && self.lod.refresh == next.lod.refresh
            && self.lod.crowd == next.lod.crowd
            && next.lod.now >= self.lod.now
            && next.lod.now < wakeup
    }
}

/// Standard skin pixels may change independently of the animation revision.
fn retained_skin(stream: &WorldStream, id: u64) -> Option<&render_api::StandardSkin> {
    let profile = stream.authority().actor_player_profile(id)?;
    match &profile.skin {
        protocol::PlayerSkin::Standard(skin) if skin.cape.is_none() => Some(skin),
        _ => None,
    }
}

struct Remote {
    id: u64,
    body: Option<usize>,
    skin: Option<render_api::StandardSkin>,
    revision: client_world::ActorPresentationRevision,
    light: Option<(u8, u8)>,
    tier: Option<[bool; 5]>,
    moving: bool,
}

pub(super) struct Retained {
    pub generation: Option<(u64, bevy::ecs::change_detection::Tick)>,
    epoch: Epoch,
    wakeup: Duration,
    players: Vec<Remote>,
    owners: Vec<usize>,
    pub(super) rates: Vec<[f32; 4]>,
}

/// A boat turns about its raised pivot only while the hurt animation can rock it.
fn linear(actor: &client_world::ActorSnapshot) -> bool {
    use protocol::ActorMetadataValue::{Byte, Int, Long, Short};
    let rocking = actor.entity_fact.native_class == assets::facts::entity::NativeEntityClass::Boat
        && matches!(
            actor
                .metadata
                .get(&protocol_ids::ActorDataKey::Hurt.wire_value()),
            Some(Byte(1..) | Short(1..) | Int(1..) | Long(1..))
        );
    actors::ModelFrame::of(actor) == actors::ModelFrame::Upright
        && !rocking
        && !actor.is_gliding()
        && !actor.is_spinning()
        && actor.status.death_time == 0
        && actor.painting.is_none()
}

/// Sample the same authored scale and axes used for body publication.
fn placement(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    alpha: f32,
) -> Option<actors::RigPlacement> {
    actors::sampled_rig_placement(
        rig,
        actor,
        alpha,
        [
            rig.scale,
            rig.axis_scale[0],
            rig.axis_scale[1],
            rig.axis_scale[2],
        ],
    )
}

impl commit::PendingActorPublication {
    /// Native replay can move a draw even when its material or a neighbour needs fresh poses.
    pub(super) fn capture_placements<'a>(
        &mut self,
        stream: &'a WorldStream,
        frame: &mut actor_animation::ActorRenderFrame<'a>,
        scratch: &bodies::BodyScratch,
    ) {
        let authority = stream.authority();
        let rates = self.retention.as_ref().map(|held| held.rates.as_slice());
        if rates.is_some_and(|rates| rates.is_empty()) {
            return;
        }
        let mut index = 0;
        for group in self
            .batch
            .submissions
            .chunk_by(|a, b| a.input.identity.runtime_id == b.input.identity.runtime_id)
        {
            let draw = &group[0];
            let id = draw.input.identity.runtime_id;
            let held = rates.map(|rates| rates[index]);
            index += group.len();
            if id == stream.local_player_runtime_id() || held == Some([0.0; 4]) {
                continue;
            }
            let Some(actor) = authority.actor(id).filter(|actor| linear(actor)) else {
                continue;
            };
            let Some(rig) = authority.actor_rig(id) else {
                continue;
            };
            let rate = held.or_else(|| {
                if scratch.remote_equipment.replaying(id) {
                    let base = scratch.remote_equipment.basis(draw, stream)?;
                    let [x, y, z, yaw, _] = base.motion;
                    Some([x, y, z, yaw])
                } else {
                    actors::placement_rate(&rig, actor)
                }
            });
            let Some([x, y, z, yaw]) = rate.filter(|rate| *rate != [0.0; 4]) else {
                continue;
            };
            let rig = frame.sample_rig_scale(rig);
            let Some(current) = placement(&rig, actor, self.partial_tick) else {
                continue;
            };
            let Some(start) = placement(&rig, actor, 0.0) else {
                continue;
            };
            let base = render_scene::actor::PlacementBasis {
                rows: start.world_from_model,
                remainder: actor.interpolated_position_remainder(0.0),
                motion: [x, y, z, yaw, 0.0],
            };
            for layer in group {
                if layer.world_from_actor == current.world_from_model {
                    self.bases.insert(layer.input.identity, base);
                }
            }
        }
    }
}

/// Only a geometric rejection can survive a held draw. Terrain can change independently.
fn outside(
    stream: &WorldStream,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    epoch: &Epoch,
    alpha: f32,
    frame: &mut actor_animation::ActorRenderFrame<'_>,
) -> bool {
    if !actors::actor_within_entity_distance(actor, alpha, epoch.view, epoch.distance)
        || !actors::actor_is_render_candidate(actor, alpha, epoch.view)
    {
        return true;
    }
    let body_only = (matches!(actor.kind, protocol::ActorKind::Player { .. })
        && !actors::rig_may_replace_geometry(rig, Some(frame)))
        || {
            let world = stream.authority();
            let id = actor.runtime_id;
            world.actor_armor(id).is_none()
                && [
                    protocol::ActorHandedness::Left,
                    protocol::ActorHandedness::Right,
                ]
                .into_iter()
                .all(|hand| world.actor_equipment_in_hand(id, hand).is_none())
                && !world.has_fishing_hook(actor.unique_id)
        };
    body_only
        && !actors::rig_may_be_visible(rig, actor, alpha, epoch.view, Some(frame), |_, _| false)
}

impl Retained {
    /// Capture one admission proof per remote and one placement rate per draw.
    pub fn capture(
        epoch: Epoch,
        stream: &WorldStream,
        batch: &ActorPresentationBatch,
        frame: &mut actor_animation::ActorRenderFrame<'_>,
        scratch: &bodies::BodyScratch,
        runtime: Option<&EquipmentRuntime>,
        alpha: f32,
    ) -> Option<Self> {
        let authority = stream.authority();
        let work = frame.animation_work();
        let wakeup = frame.next_animation_wakeup()?;
        if batch.submissions.is_empty()
            || frame.samples_rig_scale(epoch.local)
            || epoch.lod.crowd != work.crowd()
            || wakeup <= epoch.lod.now
        {
            return None;
        }
        let mut by_id =
            bevy::platform::collections::HashMap::<u64, (usize, usize, [f32; 4])>::default();
        for (i, body) in batch.submissions.iter().enumerate() {
            let identity = body.input.identity;
            if identity.runtime_id == epoch.local
                || body.material.state.is_some_and(|state| state.glint)
                || body.material.kind == assets::EntityRenderMaterial::Glint
                || body.material.glint.texture == render_model::GlintTexture::Item
            {
                return None;
            }
            if identity.layer == render_model::ACTOR_LAYER_BODY {
                if by_id
                    .insert(identity.runtime_id, (i, 0usize, [0.0; 4]))
                    .is_some()
                {
                    return None;
                }
            } else if !equipment::is_armor_layer(identity.layer)
                && !matches!(
                    identity.layer,
                    equipment::LAYER_MAIN_HAND | equipment::LAYER_OFF_HAND
                )
                && identity.layer < crate::presentation::entity_layers::ACTOR_LAYER_TEXTURE_BASE
            {
                return None;
            }
        }
        if by_id.len() != work.crowd() {
            return None;
        }
        let mut players = Vec::with_capacity(authority.actor_count());
        for rig in authority.actor_rigs() {
            let id = rig.actor.runtime_id;
            if id == epoch.local {
                continue;
            }
            let actor = authority.actor(id)?;
            if !linear(actor)
                || actor.is_on_fire()
                || !rig.skin_layers.is_empty()
                || frame.samples_during_admission(id)
            {
                return None;
            }
            let skin = if matches!(actor.kind, protocol::ActorKind::Player { .. }) {
                Some(retained_skin(stream, id)?.clone())
            } else {
                None
            };
            let mut player = Remote {
                id,
                body: None,
                skin,
                revision: authority.actor_presentation_revision(id)?,
                light: None,
                tier: None,
                moving: false,
            };
            if let Some((index, owner, rate)) = by_id.get_mut(&id) {
                let body = &batch.submissions[*index];
                if frame.sampled_layers(id).is_none()
                    || !scratch.remote_equipment.can_hold(stream, id, runtime)
                {
                    return None;
                }
                *rate = actors::placement_rate(&rig, actor)?;
                player.moving = *rate != [0.0; 4];
                if player.moving
                    && placement(&rig, actor, alpha)?.world_from_model != body.world_from_actor
                {
                    return None;
                }
                *owner = players.len();
                player.body = Some(*index);
                player.light = body_light(body, stream);
                player.tier = Some(frame.admission_tier_key(id)?);
            } else if !outside(stream, &rig, actor, &epoch, alpha, frame) {
                return None;
            }
            players.push(player);
        }
        if players.len()
            != authority
                .actor_count()
                .saturating_sub(usize::from(authority.actor(epoch.local).is_some()))
        {
            return None;
        }
        let mut owners = Vec::with_capacity(batch.submissions.len());
        let mut rates = Vec::with_capacity(batch.submissions.len());
        for draw in &batch.submissions {
            let &(index, owner, rate) = by_id.get(&draw.input.identity.runtime_id)?;
            if players.get(owner)?.body != Some(index)
                || draw.world_from_actor != batch.submissions[index].world_from_actor
            {
                return None;
            }
            owners.push(index);
            rates.push(rate);
        }
        if !players.iter().any(|p| p.moving) {
            rates.clear();
        }
        Some(Self {
            generation: None,
            epoch,
            wakeup,
            players,
            owners,
            rates,
        })
    }

    /// Recheck the exact padded frustum and distance tests at the new camera and fraction.
    #[allow(clippy::too_many_arguments)]
    pub fn valid(
        &self,
        next: &Epoch,
        stream: &WorldStream,
        batch: &mut ActorPresentationBatch,
        scratch: &bodies::BodyScratch,
        runtime: Option<&EquipmentRuntime>,
        alpha: f32,
        scene: &ResMut<ActorRenderScene>,
    ) -> bool {
        use bevy::prelude::DetectChanges;
        if self.generation != Some((scene.frame().rig.frame_generation, scene.last_changed()))
            || !self.epoch.matches(next, self.wakeup)
        {
            return false;
        }
        let authority = stream.authority();
        let mut frame = authority.actor_render_frame(alpha);
        let changed = self.epoch.sampling != next.sampling || self.epoch.view != next.view;
        if changed {
            frame.set_animation_lod(next.lod);
        }
        for p in &self.players {
            let id = p.id;
            if authority.actor_presentation_revision(id) != Some(p.revision)
                || p.skin
                    .as_ref()
                    .is_some_and(|skin| retained_skin(stream, id) != Some(skin))
            {
                return false;
            }
            let Some(actor) = authority.actor(id) else {
                return false;
            };
            let Some(index) = p.body else {
                let Some(rig) = authority.actor_rig(id) else {
                    return false;
                };
                if !outside(stream, &rig, actor, next, alpha, &mut frame) {
                    return false;
                }
                continue;
            };
            let body = &mut batch.submissions[index];
            if !scratch.remote_equipment.can_hold(stream, id, runtime)
                || (changed && frame.admission_tier_key(id) != p.tier)
            {
                return false;
            }
            if p.moving {
                let Some(sample) = authority
                    .actor_rig(id)
                    .and_then(|rig| placement(&rig, actor, alpha))
                else {
                    return false;
                };
                body.world_from_actor = sample.world_from_model;
                body.position_remainder = actor.interpolated_position_remainder(alpha);
            }
            if (p.moving || changed)
                && (!actors::actor_is_render_candidate(actor, alpha, next.view)
                    || !actors::actor_within_entity_distance(
                        actor,
                        alpha,
                        next.view,
                        next.distance,
                    )
                    || !render_model::actor_rig_submission_is_visible(body, next.view))
            {
                return false;
            }
            if body_light(body, stream) != p.light {
                return false;
            }
        }
        if !self.rates.is_empty() {
            for (i, &owner) in self.owners.iter().enumerate() {
                if i != owner {
                    batch.submissions[i].world_from_actor =
                        batch.submissions[owner].world_from_actor;
                    batch.submissions[i].position_remainder =
                        batch.submissions[owner].position_remainder;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::World;
    use render_scene::ActorRenderFrame;

    #[test]
    fn boats_resume_linear_replay_when_the_hurt_timer_expires() {
        use super::super::cape_tests::{fixture, stream};
        use protocol::ActorMetadataValue::Int;
        use protocol_ids::ActorDataKey::{Hurt, HurtDirection};

        let world = stream(fixture(false));
        let mut boat = world.authority().actor(2).unwrap().clone();
        boat.entity_fact = assets::facts::entity::EntityFacts::pinned()
            .get(assets::facts::VanillaEntity::Boat.identifier());
        boat.metadata.insert(HurtDirection.wire_value(), Int(1));
        boat.metadata.insert(Hurt.wire_value(), Int(1));
        assert!(!linear(&boat));
        boat.metadata.insert(Hurt.wire_value(), Int(0));
        assert!(linear(&boat));
    }

    /// An unchanged world just before the next slot.
    fn epoch() -> Epoch {
        Epoch {
            session: 1,
            dimension: 0,
            local: 1,
            store: 7,
            catalog: 1,
            view: Some(ActorCullView {
                camera_position: bevy::math::Vec3::ZERO,
                clip_from_world: bevy::math::Mat4::IDENTITY,
                max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
            }),
            sampling: 3,
            distance: render_api::EntityDistance::FULL,
            combat: Default::default(),
            style: None,
            equipment: Default::default(),
            lod: Default::default(),
        }
    }

    #[test]
    fn missing_view_changed_roster_catalog_equipment_style_or_due_sample_ends_the_hold() {
        let start = epoch();
        let deadline = Duration::from_millis(2);
        let mut next = start.clone();
        next.lod.now = deadline - Duration::from_nanos(1);
        assert!(start.matches(&next, deadline));
        let changes: [fn(&mut Epoch); 7] = [
            |key| key.session += 1,
            |key| key.dimension += 1,
            |key| key.store += 1,
            |key| key.catalog += 1,
            |key| key.view = None,
            |key| key.style = Some(Default::default()),
            |key| Arc::make_mut(&mut key.equipment).sneaking = true,
        ];
        for change in changes {
            let mut changed = next.clone();
            change(&mut changed);
            assert!(!start.matches(&changed, deadline));
        }
        next.lod.now = deadline;
        assert!(!start.matches(&next, deadline));
    }

    #[test]
    fn held_publication_keeps_endpoints_and_changes_only_the_fraction() {
        let mut world = World::new();
        world.init_resource::<ActorRenderScene>();
        world.init_resource::<ActorRenderFrame>();
        let body = crate::presentation::actors::local_diagnostic_presentation(
            1,
            0,
            2,
            render_api::PoseGeneration::new(1),
            [0.0, 0.0, -5.0],
            0.0,
            0.0,
        )
        .unwrap();
        let batch = select_admitted_bodies(1, false, None, &mut vec![body]);
        let mut pending = commit::PendingActorPublication::new(batch, 0.25, 0);
        pending.retention = Some(Retained {
            generation: None,
            epoch: epoch(),
            wakeup: Duration::MAX,
            players: Vec::new(),
            owners: Vec::new(),
            rates: Vec::new(),
        });
        world.insert_resource(PreparedActorPublication {
            pending: Some(pending),
            retained: None,
        });
        world.run_system_cached(publish_actor_render_frame).unwrap();
        let before = world.resource::<ActorRenderFrame>().clone();
        assert_eq!(before.rig.instances.len(), 1);
        let mut publication = world.resource_mut::<PreparedActorPublication>();
        let mut pending = publication.retained.take().unwrap();
        pending.partial_tick = 0.625;
        publication.pending = Some(pending);
        world.run_system_cached(publish_actor_render_frame).unwrap();
        let after = world.resource::<ActorRenderFrame>();
        assert_eq!(after.retained_clock, Some(0.625));
        assert_eq!(before.rig.frame_generation, after.rig.frame_generation);
        assert!(Arc::ptr_eq(
            &before.rig.previous_bones,
            &after.rig.previous_bones
        ));
        assert!(Arc::ptr_eq(
            &before.rig.current_bones,
            &after.rig.current_bones
        ));
        let mut expected = before.rig.instances[0];
        assert_eq!(expected.partial_tick, 0.25);
        expected.partial_tick = 0.625;
        assert_eq!(after.rig.instances[0], expected);
        assert_eq!(
            world.resource::<ActorRenderScene>().frame().rig.instances,
            after.rig.instances
        );
    }
}
