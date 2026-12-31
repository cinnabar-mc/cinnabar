//! Publishes the captured actor batch after authoritative input has been sent.
use super::*;
use crate::presentation::actors::{ActorPresentationBatch, update_actor_rig_scene};
use bevy::prelude::DetectChanges;
use render_model::ActorRigRejects;
use render_scene::ActorRenderFrame;

/// Log lines one run may spend on actors that were not drawn.
const MAX_MISSING_ACTOR_LOGS: u32 = 64;

#[derive(Resource, Default)]
pub struct PreparedActorPublication {
    pub(super) pending: Option<PendingActorPublication>,
    pub(super) retained: Option<PendingActorPublication>,
}

impl session_scope::SessionScoped for PreparedActorPublication {
    /// Pending actor submissions belong to one session.
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

impl PreparedActorPublication {
    /// Appends client-owned entities after their normal controller and artwork resolution.
    pub fn extend_entities(&mut self, batch: ActorPresentationBatch) {
        if let Some(pending) = &mut self.pending {
            if !batch.skin_layers.is_empty() {
                return;
            }
            if !batch.submissions.is_empty() || !batch.artwork.is_empty() {
                pending.retention = None;
            }
            pending.batch.submissions.extend(batch.submissions);
            pending
                .batch
                .artwork
                .extend(batch.artwork.iter().map(|(&id, &location)| (id, location)));
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn submissions(&self) -> Option<&[render_model::ActorRigSubmission]> {
        self.pending
            .as_ref()
            .map(|pending| pending.batch.submissions.as_slice())
    }
}

pub(super) struct PendingActorPublication {
    pub(super) retention: Option<retention::Retained>,
    pub(super) bases: std::collections::HashMap<
        render_model::ActorRenderIdentity,
        render_scene::actor::PlacementBasis,
    >,
    pub(super) batch: ActorPresentationBatch,
    pub(super) mask_only_runtime_ids: Vec<u64>,
    pub(super) closing_mask_riders: Vec<u64>,
    pub(super) independent_layers: Vec<(u64, u8)>,
    pub(super) partial_tick: f32,
    /// Tracked actors with no compiled rig, which are never drawn.
    pub(super) unrigged_actors: usize,
}

impl PendingActorPublication {
    pub(super) fn new(
        batch: ActorPresentationBatch,
        partial_tick: f32,
        unrigged_actors: usize,
    ) -> Self {
        Self {
            retention: None,
            bases: Default::default(),
            mask_only_runtime_ids: Vec::new(),
            closing_mask_riders: Vec::new(),
            independent_layers: Vec::new(),
            batch,
            partial_tick,
            unrigged_actors,
        }
    }
}

/// Decides when the counts of rejected and unrigged actors are worth another log line.
#[derive(Default)]
pub struct MissingActorLog {
    last: (ActorRigRejects, usize),
    written: u32,
}

impl MissingActorLog {
    /// Whether these counts changed, include a missing actor and still fit the run's budget.
    fn admit(&mut self, rejects: ActorRigRejects, unrigged_actors: usize) -> bool {
        let counts = (rejects, unrigged_actors);
        if self.last == counts {
            return false;
        }
        self.last = counts;
        if counts == Default::default() || self.written == MAX_MISSING_ACTOR_LOGS {
            return false;
        }
        self.written += 1;
        true
    }
}

/// Builds GPU payloads from the same captured inputs that preceded the network send.
pub fn publish_actor_render_frame(
    mut prepared: ResMut<PreparedActorPublication>,
    mut scene: ResMut<ActorRenderScene>,
    mut frame: ResMut<ActorRenderFrame>,
    mut missing: Local<MissingActorLog>,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
) {
    let publication = &mut *prepared;
    let Some(mut prepared) = publication.pending.take() else {
        return;
    };
    let _publication = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorPublication));
    publication.retained = None;
    if let Some(retained) = &mut prepared.retention
        && retained.generation == Some((scene.frame().rig.frame_generation, scene.last_changed()))
        && Arc::ptr_eq(&scene.frame().rig.instances, &frame.rig.instances)
    {
        if retained.rates.is_empty() {
            scene.advance_clock(prepared.partial_tick, &mut frame);
        } else {
            scene.advance_placed_clock(
                prepared.partial_tick,
                &mut frame,
                &prepared.batch.submissions,
            );
        }
        retained.generation = Some((frame.rig.frame_generation, scene.last_changed()));
        publication.retained = Some(prepared);
        return;
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorRigBuild));
    if prepared.retention.is_some() {
        let batch = &prepared.batch;
        scene.update_rigs_with_artwork(
            prepared.partial_tick,
            None,
            batch.submissions.iter().cloned(),
            &batch.skin_layers,
            &batch.artwork,
        );
    } else {
        update_actor_rig_scene(
            &mut scene,
            prepared.partial_tick,
            std::mem::take(&mut prepared.batch),
        );
    }
    if let Some(held) = &prepared.retention
        && !held.rates.is_empty()
    {
        let rig = &scene.frame().rig;
        if rig.rejects == Default::default()
            && rig.manifest.len() == prepared.batch.submissions.len()
        {
            scene.set_placement_motion(&held.rates);
        } else {
            prepared.retention = None;
        }
    }
    scene.set_mask_only_except(
        std::mem::take(&mut prepared.mask_only_runtime_ids),
        &prepared.independent_layers,
    );
    let published =
        scene.set_closing_mask_riders(std::mem::take(&mut prepared.closing_mask_riders));
    // Assigning marks the frame changed for extraction and every render-side consumer, so an
    // equal frame that draws nothing stays as it was.
    if !frame.same_empty_frame(published) {
        *frame = published.clone();
        if !prepared.bases.is_empty() {
            frame.placement_bases = Some(Arc::new(std::mem::take(&mut prepared.bases)));
        }
    }
    let rejects = frame.rig.rejects;
    let unrigged = prepared.unrigged_actors;
    if let Some(retained) = &mut prepared.retention
        && rejects == Default::default()
        && !frame.rig.instances.is_empty()
    {
        retained.generation = Some((frame.rig.frame_generation, scene.last_changed()));
        publication.retained = Some(prepared);
    }
    if missing.admit(rejects, unrigged) {
        bevy::log::warn!(
            ?rejects,
            unrigged_actors = unrigged,
            "actors were not drawn"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::{DetectChanges, World};

    /// Publishes one empty batch at `partial_tick` and reports whether the frame was assigned.
    fn publish_empty(world: &mut World, partial_tick: f32) -> bool {
        world.insert_resource(PreparedActorPublication {
            pending: Some(PendingActorPublication::new(
                ActorPresentationBatch {
                    submissions: Vec::new(),
                    skin_layers: Vec::new(),
                    artwork: Default::default(),
                },
                partial_tick,
                0,
            )),
            retained: None,
        });
        let before = world.resource_ref::<ActorRenderFrame>().last_changed();
        world.increment_change_tick();
        world.run_system_cached(publish_actor_render_frame).unwrap();
        world.resource_ref::<ActorRenderFrame>().last_changed() != before
    }

    /// The first empty frame is published; later equal empty frames leave the published frame,
    /// and so extraction and the renderer's change checks, untouched at any partial tick.
    #[test]
    fn equal_empty_frames_leave_the_published_frame_unchanged() {
        let mut world = World::new();
        world.init_resource::<ActorRenderScene>();
        world.init_resource::<ActorRenderFrame>();
        assert!(
            publish_empty(&mut world, 0.25),
            "the first frame is published"
        );
        for partial_tick in [0.5, 0.75, 0.0] {
            assert!(
                !publish_empty(&mut world, partial_tick),
                "an equal empty frame is not republished"
            );
        }
        assert!(
            world
                .resource::<ActorRenderFrame>()
                .same_empty_frame(world.resource::<ActorRenderScene>().frame()),
            "the kept frame matches the scene's latest empty frame"
        );
    }

    /// Missing actors are logged once per change, never when they clear, and within the budget.
    #[test]
    fn missing_actor_log_is_change_driven_and_bounded() {
        let mut log = MissingActorLog::default();
        assert!(!log.admit(ActorRigRejects::default(), 0));
        let rejects = ActorRigRejects {
            missing_geometry: 1,
            ..Default::default()
        };
        assert!(log.admit(rejects, 0));
        assert!(!log.admit(rejects, 0));
        assert!(!log.admit(ActorRigRejects::default(), 0));
        let written = (1..=2 * MAX_MISSING_ACTOR_LOGS as usize)
            .filter(|unrigged| log.admit(ActorRigRejects::default(), *unrigged))
            .count();
        assert_eq!(written, MAX_MISSING_ACTOR_LOGS as usize - 1);
    }

    #[test]
    fn next_session_clears_pending_actor_publication() {
        use session_scope::SessionScoped;
        let mut prepared = PreparedActorPublication {
            pending: Some(PendingActorPublication::new(
                ActorPresentationBatch::default(),
                0.5,
                2,
            )),
            retained: None,
        };
        assert!(prepared.next_session().pending.is_none());
    }
}
