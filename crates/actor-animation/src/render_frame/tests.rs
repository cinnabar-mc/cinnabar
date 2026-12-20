use super::*;

mod camera_endpoints;
mod continuity;
mod first_presentation;
mod frame_budget;
mod held_scale;
mod material_sampling;
mod reuse;
mod rotation;
mod walk;

struct Snapshots<'a>(&'a HashMap<u64, TestActor>, u64);

impl ActorRenderFrame<'_> {
    /// Exercise the production body callback and compare it with subsequent layer reads.
    fn sample_remote_players(&mut self, ids: &[u64]) {
        struct Body(u64, Option<Vec<RenderTextureLayer>>);

        impl FrameBody for Body {
            fn runtime_id(&self) -> u64 {
                self.0
            }

            fn apply_layers(&mut self, layers: &ActorRenderLayers<'_>) {
                assert!(self.1.replace(layers.render.to_vec()).is_none());
            }
        }

        let mut bodies: Vec<_> = ids.iter().map(|&id| Body(id, None)).collect();
        self.sample_remote_bodies(&mut bodies);
        for Body(id, applied) in bodies {
            let layers = self.sampled_layers[&id].as_ref().unwrap();
            assert_eq!(applied.unwrap(), layers.render.as_ref());
        }
    }
}

impl AnimatedActors for Snapshots<'_> {
    fn animated_actor(&self, id: u64) -> Option<&dyn AnimatedActor> {
        self.0.animated_actor(id)
    }

    fn snapshot_revision(&self, _id: u64) -> Option<u64> {
        Some(self.1)
    }
}

/// Captures only authored VM/controller/clock state that render evaluation must not commit.
fn authored_state(store: &ActorAnimationStore) -> String {
    let state = store.rigs.values().next().unwrap();
    format!(
        "{:?}",
        (&state.variables, &state.controllers, &state.clip_clocks)
    )
}

#[test]
fn native_complete_sample_keeps_authored_state_and_borrows_unchanged_skin_layers() {
    let actor = super::super::tests::actor_with_metadata(HashMap::new());
    let mut store = ActorAnimationStore::with_assets(crate::test_support::counting_random_assets());
    store.insert(1, 0, &actor);
    store.advance_tick(
        &HashMap::from([(actor.runtime_id, actor.clone())]),
        None,
        None,
        true,
        true,
        |_| ActorTickContext::default(),
    );
    let before = authored_state(&store);
    let stats = store.stats();
    let rig = store.get(actor.runtime_id).unwrap();
    let completed = (
        rig.completed_tick,
        rig.previous.to_vec(),
        rig.current.to_vec(),
        rig.render.to_vec(),
    );
    for alpha in [0.25, 0.75, 0.25] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let sampled = store
            .render_layers(&actor, alpha, [0.0; 2], [0.0; 3], &mut budget, true)
            .unwrap();
        assert!(matches!(sampled.render, Cow::Owned(_)));
        assert!(matches!(sampled.skin, Cow::Borrowed(_)));
        assert_eq!(sampled.render[0].color[0], 1.0);
        assert_eq!(sampled.render[0].color[2..], [alpha; 2]);
        assert_eq!(authored_state(&store), before);
        assert_eq!(store.stats(), stats);
    }
    let unchanged = store.get(actor.runtime_id).unwrap();
    assert_eq!(
        (
            unchanged.completed_tick,
            unchanged.previous.to_vec(),
            unchanged.current.to_vec(),
            unchanged.render.to_vec()
        ),
        completed
    );
}
