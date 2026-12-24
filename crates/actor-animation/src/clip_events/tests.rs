use super::*;
use crate::test_support::{counting_random_compiled, scalar};
use assets::{EntityClipEvent, EntityClipSchedule, MolangOp};

const HIDDEN: ActorAnimationView = ActorAnimationView {
    planes: [[0.0, 0.0, 0.0, -1.0]; 6],
    camera: [1000.0; 3],
    player_distance: 0.0,
    entity_radius: 0.0,
};

/// A rig whose only animation runs a counting script at `script` and schedules an effect at
/// `effect`.
struct Scene {
    store: ActorAnimationStore,
    actors: HashMap<u64, crate::test_actor::TestActor>,
}

impl Scene {
    fn new(
        loop_mode: EntityAnimationLoop,
        length: f32,
        [start_delay, script, effect]: [f32; 3],
        updates_offscreen: bool,
    ) -> Self {
        let mut compiled = counting_random_compiled("minecraft:test");
        compiled.rig_bindings[0].pre_animation = None;
        compiled.rig_bindings[0].updates_offscreen = updates_offscreen;
        compiled.animation_clips[0].loop_mode = loop_mode;
        compiled.animation_clips[0].length_seconds = scalar(length);
        compiled.animation_keyframes[0].expressions = [None; 3];
        compiled.render.layers[0].color = None;
        let mut events = vec![
            EntityClipEvent {
                time_seconds: scalar(script),
                script: Some(0),
            },
            EntityClipEvent {
                time_seconds: scalar(effect),
                script: None,
            },
        ];
        events.sort_by(|left, right| left.time_seconds.get().total_cmp(&right.time_seconds.get()));
        compiled.clip_schedules = Box::new([EntityClipSchedule {
            animation: compiled.animation_clips[0].symbol,
            start_delay: scalar(start_delay),
            events: events.into(),
        }]);
        assert!(matches!(compiled.molang_ops[3], MolangOp::StoreVariable(7)));
        let assets = Arc::new(
            RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
        );
        let actor = crate::tests::actor_with_metadata(Default::default());
        let mut store = ActorAnimationStore::with_assets(assets);
        store.insert(1, 0, &actor);
        Self {
            store,
            actors: HashMap::from([(actor.runtime_id, actor)]),
        }
    }

    /// Advances one tick and returns how many scheduled effects became due.
    fn tick(&mut self, view: Option<&ActorAnimationView>) -> usize {
        self.store
            .advance_tick(&self.actors, view, None, true, false, |_| {
                ActorTickContext::default()
            });
        self.store.take_clip_effects().len()
    }

    fn ticks(&mut self, count: usize) -> Vec<usize> {
        (0..count).map(|_| self.tick(None)).collect()
    }

    fn scripts_run(&self) -> f32 {
        let assets = self.store.assets.as_ref().unwrap();
        let slot = self.store.layout.named_slot(assets, "variable.counter");
        let state = self.store.rigs.iter().next().unwrap().1;
        state.variables.get(slot).unwrap_or(0.0)
    }
}

#[test]
fn a_loop_passes_each_event_once_per_repetition() {
    let mut scene = Scene::new(EntityAnimationLoop::Loop, 0.12, [0.0, 0.0, 0.04], false);
    assert_eq!(scene.ticks(6), [1, 0, 0, 1, 0, 1]);
    assert_eq!(scene.scripts_run(), 3.0);
}

#[test]
fn a_loop_shorter_than_a_tick_still_plays_every_tick() {
    let mut scene = Scene::new(EntityAnimationLoop::Loop, 0.025, [0.0; 3], false);
    assert!(scene.ticks(6).into_iter().all(|played| played > 0));
}

#[test]
fn an_animation_that_plays_once_never_reaches_its_own_end() {
    for (loop_mode, effect, expected) in [
        (EntityAnimationLoop::Once, 0.11, [0, 0, 1, 0, 0]),
        (EntityAnimationLoop::Once, 0.12, [0; 5]),
        (EntityAnimationLoop::HoldOnLastFrame, 0.12, [0, 0, 1, 0, 0]),
    ] {
        let mut scene = Scene::new(loop_mode, 0.12, [0.0, 0.0, effect], false);
        assert_eq!(scene.ticks(5), expected, "{loop_mode:?} at {effect}");
        assert_eq!(scene.scripts_run(), 1.0);
    }
}

#[test]
fn a_start_delay_postpones_every_event() {
    let mut scene = Scene::new(
        EntityAnimationLoop::HoldOnLastFrame,
        0.12,
        [0.12, 0.0, 0.04],
        false,
    );
    assert_eq!(scene.ticks(2), [0, 0]);
    assert_eq!(scene.scripts_run(), 0.0);
    assert_eq!(scene.ticks(3), [0, 1, 0]);
    assert_eq!(scene.scripts_run(), 1.0);
}

#[test]
fn a_replacing_evaluation_repeats_no_effect() {
    let mut scene = Scene::new(
        EntityAnimationLoop::HoldOnLastFrame,
        0.12,
        [0.0, 0.0, 0.04],
        false,
    );
    let runtime_id = *scene.actors.keys().next().unwrap();
    let context = |_: &crate::test_actor::TestActor| ActorTickContext {
        is_local: true,
        ..ActorTickContext::default()
    };
    scene
        .store
        .advance_tick(&scene.actors, None, None, true, false, context);
    scene
        .store
        .refresh_local_view(&scene.actors, runtime_id, context);
    assert_eq!(scene.store.take_clip_effects().len(), 1);
    assert_eq!(scene.scripts_run(), 1.0);
}

#[test]
fn effects_name_their_entity_and_animation() {
    let mut scene = Scene::new(
        EntityAnimationLoop::HoldOnLastFrame,
        0.12,
        [0.0, 0.0, 0.04],
        false,
    );
    scene
        .store
        .advance_tick(&scene.actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
    let [effect] = scene.store.take_clip_effects().try_into().unwrap();
    assert_eq!(&*effect.entity, "minecraft:test");
    assert_eq!(&*effect.animation, "animation.item");
    assert!(effect.after < 0.04 && effect.until >= 0.04);
}

#[test]
fn only_rigs_that_update_offscreen_play_effects_out_of_view() {
    for (updates_offscreen, expected) in [(false, [0, 0, 0, 0]), (true, [0, 0, 1, 0])] {
        let mut scene = Scene::new(
            EntityAnimationLoop::HoldOnLastFrame,
            1.0,
            [0.0, 0.0, 0.12],
            updates_offscreen,
        );
        let views = [None, Some(&HIDDEN), Some(&HIDDEN), None];
        assert_eq!(
            views.map(|view| scene.tick(view)),
            expected,
            "updates_offscreen: {updates_offscreen}"
        );
        assert_eq!(scene.scripts_run(), 1.0);
    }
}
