//! Publishes the captured actor batch after authoritative input has been sent.
use super::*;
use crate::presentation::actors::{ActorPresentationBatch, publish_batch};
use render_model::ActorRigRejects;
use render_scene::ActorRenderFrame;

/// Log lines one run may spend on actors that were not drawn.
const MAX_MISSING_ACTOR_LOGS: u32 = 64;

#[derive(Resource, Default)]
pub struct PreparedActorPublication(
    pub(super) Option<PendingActorPublication>,
    pub(super) ActorPresentationBatch,
);

impl session_scope::SessionScoped for PreparedActorPublication {
    /// Pending actor submissions and retained batch storage belong to one session.
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

impl PreparedActorPublication {
    /// Appends client-owned entities after their normal controller and artwork resolution.
    pub fn extend_entities(&mut self, batch: ActorPresentationBatch) {
        if let Some(pending) = &mut self.0 {
            if !batch.skin_layers.is_empty() {
                return;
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
        self.0
            .as_ref()
            .map(|pending| pending.batch.submissions.as_slice())
    }
}

pub(super) struct PendingActorPublication {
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
    let Some(mut pending) = prepared.0.take() else {
        return;
    };
    let _publication = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorPublication));
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorRigBuild));
    publish_batch(&mut scene, pending.partial_tick, &mut pending.batch);
    pending.batch.skin_layers.clear();
    prepared.1 = pending.batch;
    scene.set_mask_only_except(pending.mask_only_runtime_ids, &pending.independent_layers);
    let published = scene.set_closing_mask_riders(pending.closing_mask_riders);
    // Assigning marks the frame changed for extraction and every render-side consumer, so an
    // equal frame that draws nothing stays as it was.
    if !frame.same_empty_frame(published) {
        *frame = published.clone();
    }
    let rejects = frame.rig.rejects;
    if missing.admit(rejects, pending.unrigged_actors) {
        bevy::log::warn!(
            ?rejects,
            unrigged_actors = pending.unrigged_actors,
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
        world.insert_resource(PreparedActorPublication(
            Some(PendingActorPublication::new(
                ActorPresentationBatch {
                    submissions: Vec::new(),
                    skin_layers: Vec::new(),
                    artwork: Default::default(),
                },
                partial_tick,
                0,
            )),
            Default::default(),
        ));
        let before = world.resource_ref::<ActorRenderFrame>().last_changed();
        world.increment_change_tick();
        world.run_system_cached(publish_actor_render_frame).unwrap();
        world.resource_ref::<ActorRenderFrame>().last_changed() != before
    }

    #[test]
    fn publication_returns_empty_draw_and_skin_storage_for_the_next_frame() {
        let mut world = World::new();
        world.init_resource::<ActorRenderScene>();
        world.init_resource::<ActorRenderFrame>();
        let body = crate::presentation::actors::local_diagnostic_presentation(
            7,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap();
        let batch =
            crate::presentation::actors::select_actor_presentations(1, true, Some(body), []);
        let storage = (batch.submissions.as_ptr(), batch.skin_layers.as_ptr());
        world.insert_resource(PreparedActorPublication(
            Some(PendingActorPublication::new(batch, 0.5, 0)),
            Default::default(),
        ));
        world.run_system_cached(publish_actor_render_frame).unwrap();
        let prepared = world.resource::<PreparedActorPublication>();
        assert!(prepared.0.is_none());
        assert!(prepared.1.submissions.is_empty());
        assert!(prepared.1.skin_layers.is_empty());
        assert_eq!(
            storage,
            (
                prepared.1.submissions.as_ptr(),
                prepared.1.skin_layers.as_ptr()
            )
        );
    }

    /// The first empty frame is published. Later equal frames leave extraction untouched.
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
    fn next_session_clears_pending_and_retained_actor_publication_storage() {
        use session_scope::SessionScoped;
        let mut prepared = PreparedActorPublication(
            Some(PendingActorPublication::new(
                ActorPresentationBatch::default(),
                0.5,
                2,
            )),
            ActorPresentationBatch::default(),
        );
        prepared.1.submissions.reserve(4);
        let reset = prepared.next_session();
        assert!(reset.0.is_none());
        assert!(reset.1.submissions.is_empty());
        assert_eq!(reset.1.submissions.capacity(), 0);
    }
}
