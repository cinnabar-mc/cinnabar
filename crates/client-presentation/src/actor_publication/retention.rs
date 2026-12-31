//! Holds only fully admitted stationary players. Other placements and attachments can
//! depend directly on the fraction even while their controller poses are held.
use super::*;
use crate::presentation::actors::{ActorPresentationBatch, body_light};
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
    /// A view can cross an admission plane by less than a pixel. Require the same view
    /// until admission can supply a conservative distance to each rejected bound.
    fn matches(&self, next: &Self, wakeup: Duration) -> bool {
        self.session == next.session
            && self.dimension == next.dimension
            && self.local == next.local
            && self.store == next.store
            && self.catalog == next.catalog
            && self.view == next.view
            && self.sampling == next.sampling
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

/// Only ordinary static skin pixels are independent of attachment and animation clocks.
fn stationary_skin(stream: &WorldStream, id: u64) -> Option<&render_api::StandardSkin> {
    let profile = stream.authority().actor_player_profile(id)?;
    match &profile.skin {
        protocol::PlayerSkin::Standard(skin) if skin.cape.is_none() && skin.geometry.is_none() => {
            Some(skin)
        }
        _ => None,
    }
}

struct Player {
    skin: render_api::StandardSkin,
    revision: client_world::ActorPresentationRevision,
    light: Option<(u8, u8)>,
}

pub(super) struct Retained {
    pub generation: Option<(u64, bevy::ecs::change_detection::Tick)>,
    epoch: Epoch,
    wakeup: Duration,
    players: Vec<Player>,
}

impl Retained {
    /// Proves the batch contains one ordinary body per remote. In particular a terrain
    /// occlusion result that might disappear between frames cannot enter this cache.
    pub fn capture(
        epoch: Epoch,
        stream: &WorldStream,
        batch: &ActorPresentationBatch,
        frame: &mut actor_animation::ActorRenderFrame<'_>,
        scratch: &bodies::BodyScratch,
    ) -> Option<Self> {
        let authority = stream.authority();
        let work = frame.animation_work();
        let wakeup = frame.next_animation_wakeup()?;
        if batch.submissions.is_empty()
            || work.crowd() != batch.submissions.len()
            || work.crowd()
                != authority
                    .actor_count()
                    .saturating_sub(usize::from(authority.actor(epoch.local).is_some()))
            || epoch.lod.crowd != work.crowd()
            || wakeup <= epoch.lod.now
        {
            return None;
        }
        let mut players = Vec::with_capacity(work.crowd());
        for body in &batch.submissions {
            let id = body.input.identity.runtime_id;
            if id == epoch.local || body.input.identity.layer != render_model::ACTOR_LAYER_BODY {
                return None;
            }
            let actor = authority.actor(id)?;
            let rig = authority.actor_rig(id)?;
            if !matches!(actor.kind, protocol::ActorKind::Player { .. })
                || actor.previous_pose.position != actor.position
                || actor.interpolated_position(0.0)? != actor.interpolated_position(1.0)?
                || rig.previous_body_yaw != rig.body_yaw
                || actor.is_gliding()
                || actor.is_spinning()
                || actor.status.death_time != 0
                || actor.is_on_fire()
                || rig.skin_geometry.is_some()
                || !rig.skin_layers.is_empty()
                || rig.render.iter().any(|layer| layer.pack)
                || frame.sampled_layers(id).is_none()
                || frame.samples_during_admission(id)
                || !scratch.remote_equipment.still_empty(stream, id)
            {
                return None;
            }
            let skin = stationary_skin(stream, id)?;
            players.push(Player {
                skin: skin.clone(),
                revision: authority.actor_presentation_revision(id)?,
                light: body_light(body, stream),
            });
        }
        Some(Self {
            generation: None,
            epoch,
            wakeup,
            players,
        })
    }

    /// The aggregate store stamp does not cover asynchronous rig readiness, replicated
    /// equipment or newly solved lighting. Verify those separately before taking a hit.
    pub fn valid(
        &self,
        next: &Epoch,
        stream: &WorldStream,
        batch: &ActorPresentationBatch,
        scratch: &bodies::BodyScratch,
        scene: &ResMut<ActorRenderScene>,
    ) -> bool {
        use bevy::prelude::DetectChanges;
        self.players.len() == batch.submissions.len()
            && self.generation == Some((scene.frame().rig.frame_generation, scene.last_changed()))
            && self.epoch.matches(next, self.wakeup)
            && self
                .players
                .iter()
                .zip(&batch.submissions)
                .all(|(player, body)| {
                    let id = body.input.identity.runtime_id;
                    stream.authority().actor_presentation_revision(id) == Some(player.revision)
                        && stationary_skin(stream, id) == Some(&player.skin)
                        && scratch.remote_equipment.still_empty(stream, id)
                        && body_light(body, stream) == player.light
                })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::World;
    use render_scene::ActorRenderFrame;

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
    fn a_changed_view_roster_catalog_equipment_style_or_due_sample_ends_the_hold() {
        let start = epoch();
        let deadline = Duration::from_millis(2);
        let mut next = start.clone();
        next.lod.now = deadline - Duration::from_nanos(1);
        assert!(start.matches(&next, deadline));
        let changes: [fn(&mut Epoch); 9] = [
            |key| key.session += 1,
            |key| key.dimension += 1,
            |key| key.store += 1,
            |key| key.catalog += 1,
            |key| key.sampling += 1,
            |key| key.view.as_mut().unwrap().camera_position.x += 1.0,
            |key| {
                key.view.as_mut().unwrap().clip_from_world = bevy::math::Mat4::from_rotation_y(1.0)
            },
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
