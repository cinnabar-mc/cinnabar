use super::*;
use crate::test_support::{counting_random_compiled, scalar};
use assets::{
    CompiledEntityAssets, CompiledMolangExpression, EntityClipEvent, EntityClipSchedule,
    EntityOffscreenUpdate, MolangFunction, MolangOp,
};

/// A camera near the rig that faces away from it.
const HIDDEN: ActorAnimationView = ActorAnimationView {
    planes: [[0.0, 0.0, 0.0, -1.0]; 6],
    camera: [10.0; 3],
    player_distance: 100.0,
    entity_radius: 100.0,
};

const OUT_OF_RANGE: ActorAnimationView = ActorAnimationView {
    player_distance: 1.0,
    entity_radius: 1.0,
    ..HIDDEN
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
        times: [f32; 3],
        offscreen: EntityOffscreenUpdate,
    ) -> Self {
        Self::configured(loop_mode, length, times, offscreen, |_| {})
    }

    fn configured(
        loop_mode: EntityAnimationLoop,
        length: f32,
        [start_delay, script, effect]: [f32; 3],
        offscreen: EntityOffscreenUpdate,
        configure: impl FnOnce(&mut CompiledEntityAssets),
    ) -> Self {
        let mut compiled = counting_random_compiled("minecraft:test");
        compiled.rig_bindings[0].pre_animation = None;
        compiled.rig_bindings[0].offscreen = offscreen;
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
            start_delay: None,
            events: events.into(),
        }]);
        assert!(matches!(compiled.molang_ops[3], MolangOp::StoreVariable(7)));
        if start_delay > 0.0 {
            delay_by(&mut compiled, &[MolangOp::Push(scalar(start_delay))]);
        }
        configure(&mut compiled);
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

    /// A packet can select the same clip by global name or by its zero-weight rig alias.
    fn server(mode: EntityAnimationLoop) -> Self {
        let mut scene = Self::configured(
            mode,
            0.08,
            [0.0, 0.0, 0.04],
            EntityOffscreenUpdate::Hold,
            |compiled| {
                let zero = expression(compiled, &[MolangOp::Push(scalar(0.0))]);
                compiled.rig_animations[0].weight = Some(zero);
                compiled.animation_keyframes[0].value[0] = scalar(16.0);
            },
        );
        scene.store.set_server_animation_compiler(|source, _| {
            assert_eq!(source, "1");
            Some(crate::test_support::setup_program(
                &[],
                &[MolangOp::Push(scalar(1.0))],
            ))
        });
        scene.tick(None);
        scene
    }

    /// Leaves the finished clip first in line for eviction when the history is full.
    fn after_one_shot(blend: f32, full: bool) -> Self {
        let mut scene = Self::server(EntityAnimationLoop::Once);
        scene.play("c", "animation.item", "", "", blend);
        assert_eq!(scene.ticks(2), [1, 0]);
        if full {
            for i in 1..MAX_ACTOR_ACTION_HISTORY {
                scene.play(&format!("other.{i}"), "animation.item", "1", "", 0.0);
            }
            scene.tick(None);
        }
        scene
    }

    /// Sends one server animation to the fixture actor.
    fn play(&mut self, controller: &str, animation: &str, stop: &str, next: &str, blend: f32) {
        let request = self
            .store
            .prepare_server_animation(&protocol::ActorActionEvent {
                actor_runtime_ids: Arc::from([self.runtime_id()]),
                kind: protocol::ActorActionKind::Custom {
                    animation: animation.into(),
                    controller: controller.into(),
                    next_state: next.into(),
                    stop_expression: stop.into(),
                    stop_expression_version: 0,
                },
                data: blend,
                swing_source: None,
            })
            .unwrap();
        self.store
            .start_server_animation(self.runtime_id(), request);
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

    fn runtime_id(&self) -> u64 {
        *self.actors.keys().next().unwrap()
    }

    /// Advances one tick as the local actor, which keeps what a refresh replays it from.
    fn local_tick(&mut self) {
        self.store
            .advance_tick(&self.actors, None, None, true, false, local_context);
    }

    /// Evaluates the completed local tick again.
    fn refresh(&mut self) {
        self.store
            .refresh_local_view(&self.actors, self.runtime_id(), local_context);
    }

    fn state(&self) -> &ActorRigState {
        self.store.rigs.iter().next().unwrap().1
    }

    fn scripts_run(&self) -> f32 {
        let assets = self.store.assets.as_ref().unwrap();
        let slot = self.store.layout.named_slot(assets, "variable.counter");
        self.state().variables.get(slot).unwrap_or(0.0)
    }

    /// The start delay the only animation drew.
    fn delay(&self) -> f32 {
        *self.state().clips.clocks.delays.values().next().unwrap()
    }
}

fn local_context(_: &crate::test_actor::TestActor) -> ActorTickContext {
    ActorTickContext {
        is_local: true,
        ..ActorTickContext::default()
    }
}

/// Appends the expression `ops` compute and returns its index.
fn expression(compiled: &mut CompiledEntityAssets, ops: &[MolangOp]) -> u32 {
    let mut all = compiled.molang_ops.to_vec();
    let mut expressions = compiled.molang_expressions.to_vec();
    let index = expressions.len() as u32;
    expressions.push(CompiledMolangExpression {
        first_op: all.len() as u32,
        op_count: ops.len() as u16,
        max_stack: assets::molang_program_stack(ops).unwrap(),
    });
    all.extend_from_slice(ops);
    compiled.molang_ops = all.into();
    compiled.molang_expressions = expressions.into();
    index
}

/// Gives the only animation the start delay `ops` compute.
fn delay_by(compiled: &mut CompiledEntityAssets, ops: &[MolangOp]) {
    compiled.clip_schedules[0].start_delay = Some(expression(compiled, ops));
}

/// Stops the entity from playing its animation directly.
fn unbind_animation(compiled: &mut CompiledEntityAssets) {
    compiled.rig_animations = Box::new([]);
    compiled.rig_geometries[0].animation_count = 0;
}

/// How many of `spans` make an effect at `time` due.
fn due(spans: &[ActorClipEffects], time: f32) -> usize {
    spans
        .iter()
        .filter(|span| span.after < time && time <= span.until)
        .count()
}

#[test]
fn a_loop_passes_each_event_once_per_repetition() {
    let mut scene = Scene::new(
        EntityAnimationLoop::Loop,
        0.12,
        [0.0, 0.0, 0.04],
        EntityOffscreenUpdate::Hold,
    );
    assert_eq!(scene.ticks(6), [1, 0, 0, 1, 0, 1]);
    assert_eq!(scene.scripts_run(), 3.0);
}

/// Elapsed time lands on a loop end or a rounding step beside it, and either way that loop must
/// finish once: the ticks here cover whole loops of lengths on and off the tick grid.
#[test]
fn a_controller_clip_passes_each_event_once_per_loop_through_every_loop_end() {
    for (length, ticks, loops) in [
        (0.5, 10, 1),
        (0.7, 14, 1),
        (1.0, 20, 1),
        (0.125, 5, 2),
        (5.0 / 24.0, 25, 6),
    ] {
        for effect in [0.04, length - 0.01] {
            let mut scene = Scene::configured(
                EntityAnimationLoop::Loop,
                length,
                [0.0, 0.0, effect],
                EntityOffscreenUpdate::Hold,
                |compiled| {
                    *compiled = crate::rig_plans::tests::with_controller(compiled.clone());
                    unbind_animation(compiled);
                },
            );
            for repeat in 0..4 {
                assert_eq!(
                    scene.ticks(ticks).iter().sum::<usize>(),
                    loops,
                    "effect at {effect} of {length}, repeat {repeat}"
                );
            }
        }
    }
}

#[test]
fn a_loop_shorter_than_a_tick_still_plays_every_tick() {
    let mut scene = Scene::new(
        EntityAnimationLoop::Loop,
        0.025,
        [0.0; 3],
        EntityOffscreenUpdate::Hold,
    );
    assert!(scene.ticks(6).into_iter().all(|played| played > 0));
}

#[test]
fn an_animation_that_plays_once_never_reaches_its_own_end() {
    for (loop_mode, effect, expected) in [
        (EntityAnimationLoop::Once, 0.11, [0, 0, 1, 0, 0]),
        (EntityAnimationLoop::Once, 0.12, [0; 5]),
        (EntityAnimationLoop::HoldOnLastFrame, 0.12, [0, 0, 1, 0, 0]),
    ] {
        let mut scene = Scene::new(
            loop_mode,
            0.12,
            [0.0, 0.0, effect],
            EntityOffscreenUpdate::Hold,
        );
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
        EntityOffscreenUpdate::Hold,
    );
    assert_eq!(scene.ticks(2), [0, 0]);
    assert_eq!(scene.scripts_run(), 0.0);
    assert_eq!(scene.ticks(3), [0, 1, 0]);
    assert_eq!(scene.scripts_run(), 1.0);
}

/// A random delay is drawn when the animation starts, not on every tick it waits.
#[test]
fn a_random_start_delay_holds_until_the_animation_starts_again() {
    let mut scene = Scene::configured(
        EntityAnimationLoop::HoldOnLastFrame,
        0.12,
        [0.0, 0.0, 0.04],
        EntityOffscreenUpdate::Hold,
        |compiled| {
            delay_by(
                compiled,
                &[
                    MolangOp::Push(scalar(0.1)),
                    MolangOp::Push(scalar(0.3)),
                    MolangOp::Call(MolangFunction::Random),
                ],
            );
        },
    );
    let mut started = scene.ticks(1);
    let delay = scene.delay();
    assert!((0.1..=0.3).contains(&delay));
    started.extend(scene.ticks(11));
    assert_eq!(scene.delay(), delay);
    assert_eq!(started.iter().sum::<usize>(), 1);
    assert_eq!(started[..2], [0, 0]);

    let runtime_id = *scene.actors.keys().next().unwrap();
    scene.store.mark_reset(runtime_id);
    let restarted = scene.ticks(12);
    assert_ne!(scene.delay(), delay);
    assert_eq!(restarted.iter().sum::<usize>(), 1);
}

#[test]
fn a_replacing_evaluation_repeats_no_effect() {
    let mut scene = Scene::new(
        EntityAnimationLoop::HoldOnLastFrame,
        0.12,
        [0.0, 0.0, 0.04],
        EntityOffscreenUpdate::Hold,
    );
    scene.local_tick();
    scene.refresh();
    assert_eq!(scene.store.take_clip_effects().len(), 1);
    assert_eq!(scene.scripts_run(), 1.0);
}

/// An authored clock can read inputs that change within the tick, so the evaluations' spans
/// overlap without being equal.
#[test]
fn a_replacing_evaluation_with_a_later_clock_adds_only_the_effects_it_newly_passes() {
    let mut scene = Scene::configured(
        EntityAnimationLoop::HoldOnLastFrame,
        1.0,
        [0.0, 0.0, 0.1],
        EntityOffscreenUpdate::Hold,
        |compiled| {
            compiled.molang_symbols[6].identifier = "variable.attack_time".into();
            let update = expression(
                compiled,
                &[
                    MolangOp::Push(scalar(0.125)),
                    MolangOp::LoadVariable(6),
                    MolangOp::Add,
                ],
            );
            compiled.animation_clips[0].anim_time_update = Some(update);
            let mut events = compiled.clip_schedules[0].events.to_vec();
            events.push(EntityClipEvent {
                time_seconds: scalar(0.5),
                script: None,
            });
            compiled.clip_schedules[0].events = events.into();
        },
    );
    scene.local_tick();
    for swing in [0.5, 0.25, 0.75] {
        let progress = LocalSwingProgress {
            bedrock: [swing; 2],
            java: [swing; 2],
            frame_alpha: None,
        };
        scene.store.sync_local_swing(scene.runtime_id(), progress);
        scene.refresh();
    }
    let spans = scene.store.take_clip_effects();
    assert_eq!([0.1, 0.5].map(|time| due(&spans, time)), [1, 1]);
}

#[test]
fn stopped_server_controllers_leave_room_for_new_animations() {
    for mode in [
        EntityAnimationLoop::HoldOnLastFrame,
        EntityAnimationLoop::Once,
    ] {
        let mut scene = Scene::server(mode);
        for i in 0..=MAX_ACTOR_ACTION_HISTORY {
            let stop = mode == EntityAnimationLoop::HoldOnLastFrame && i < MAX_ACTOR_ACTION_HISTORY;
            scene.play(
                &format!("fixture.{i}"),
                "animation.item",
                if stop { "1" } else { "" },
                "",
                0.0,
            );
            assert_eq!(
                scene.tick(None),
                usize::from(!stop),
                "{mode:?} controller {i}"
            );
            assert_eq!(scene.tick(None), 0);
        }
    }
}

#[test]
fn a_finished_one_shot_can_be_the_next_state_of_a_later_packet() {
    for full in [false, true] {
        let mut scene = Scene::after_one_shot(0.0, full);
        scene.play("c", "wield", "1", "animation.item", 0.0);
        assert_eq!(scene.ticks(2), [0, 1]);
    }
}

#[test]
fn a_finished_one_shot_still_controls_the_incoming_blend() {
    for full in [false, true] {
        let mut scene = Scene::after_one_shot(0.2, full);
        scene.play("c", "wield", "", "", 0.0);
        scene.tick(None);
        let rig = scene.store.get(scene.runtime_id()).unwrap();
        assert_eq!(rig.current[0].translation_scale[0], -4.0);
    }
}

/// A server animation's clock outlives an actor reset, so the replay must also take the clock
/// from before the tick, or its script counts as run while the script's write is replaced.
#[test]
fn a_replaced_reset_tick_keeps_the_writes_of_a_server_animation() {
    let mut scene = Scene::configured(
        EntityAnimationLoop::HoldOnLastFrame,
        1.0,
        [0.0, 0.12, 0.12],
        EntityOffscreenUpdate::Hold,
        unbind_animation,
    );
    scene.local_tick();
    scene.play("fixture.server", "animation.item", "", "", 0.0);
    for _ in 0..2 {
        scene.local_tick();
    }
    assert_eq!(scene.scripts_run(), 0.0);
    scene.store.mark_reset(scene.runtime_id());
    scene.local_tick();
    assert_eq!(scene.scripts_run(), 1.0);
    scene.refresh();
    assert_eq!(scene.scripts_run(), 1.0);
    assert_eq!(due(&scene.store.take_clip_effects(), 0.12), 1);
}

#[test]
fn clearing_the_actors_drops_the_effects_they_queued() {
    let mut scene = Scene::new(
        EntityAnimationLoop::HoldOnLastFrame,
        0.12,
        [0.0, 0.0, 0.04],
        EntityOffscreenUpdate::Hold,
    );
    scene.local_tick();
    scene.store.clear();
    assert!(scene.store.take_clip_effects().is_empty());
}

#[test]
fn effects_name_their_entity_and_animation() {
    let mut scene = Scene::new(
        EntityAnimationLoop::HoldOnLastFrame,
        0.12,
        [0.0, 0.0, 0.04],
        EntityOffscreenUpdate::Hold,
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
fn only_rigs_in_range_that_update_offscreen_play_effects_out_of_view() {
    for (offscreen, away, expected) in [
        (EntityOffscreenUpdate::Hold, HIDDEN, [0, 0, 0, 0]),
        (EntityOffscreenUpdate::Effects, HIDDEN, [0, 0, 1, 0]),
        (EntityOffscreenUpdate::BonesAndEffects, HIDDEN, [0, 0, 1, 0]),
        (EntityOffscreenUpdate::Effects, OUT_OF_RANGE, [0; 4]),
        (EntityOffscreenUpdate::BonesAndEffects, OUT_OF_RANGE, [0; 4]),
    ] {
        let mut scene = Scene::new(
            EntityAnimationLoop::HoldOnLastFrame,
            1.0,
            [0.0, 0.0, 0.12],
            offscreen,
        );
        let views = [None, Some(&away), Some(&away), None];
        assert_eq!(
            views.map(|view| scene.tick(view)),
            expected,
            "{offscreen:?}, radius {}",
            away.entity_radius
        );
        assert_eq!(scene.scripts_run(), 1.0);
    }
}

/// Effects missed beyond the range must not all play at once when the rig is back in range, even
/// if its first tick there finds no budget or is replayed on returning to view.
#[test]
fn a_rig_back_in_range_catches_up_on_scripts_alone() {
    for offscreen in [
        EntityOffscreenUpdate::Effects,
        EntityOffscreenUpdate::BonesAndEffects,
    ] {
        for starved in [false, true] {
            let mut scene = Scene::new(
                EntityAnimationLoop::HoldOnLastFrame,
                1.0,
                [0.0, 0.12, 0.12],
                offscreen,
            );
            let away = [None, Some(&HIDDEN), Some(&OUT_OF_RANGE)];
            assert_eq!(away.map(|view| scene.tick(view)), [0; 3]);
            assert_eq!(scene.scripts_run(), 0.0);
            if starved {
                scene.store.schedule.world_budget = 0;
            }
            let first = scene.tick(Some(&HIDDEN));
            scene.store.schedule.world_budget = MAX_MOLANG_OPS_PER_WORLD_TICK;
            let back = [Some(&HIDDEN), None].map(|view| scene.tick(view));
            assert_eq!((first, back), (0, [0; 2]), "{offscreen:?}, {starved}");
            assert_eq!(scene.scripts_run(), 1.0);
        }
    }
}

/// A failed warm-up is not retried, but the rig still owes its missed scripts to the next tick
/// that evaluates, and must not play the effects it missed there.
#[test]
fn a_rig_whose_warm_up_and_first_tick_fail_still_catches_up_silently() {
    let mut scene = Scene::new(
        EntityAnimationLoop::HoldOnLastFrame,
        1.0,
        [0.0, 0.12, 0.12],
        EntityOffscreenUpdate::Hold,
    );
    let away = [None, Some(&HIDDEN), Some(&HIDDEN)];
    assert_eq!(away.map(|view| scene.tick(view)), [0; 3]);
    // Enough to start both evaluations, but not to finish the script either.
    scene.store.schedule.world_budget = 4;
    assert_eq!(scene.tick(None), 0);
    assert!(!scene.state().culled);
    assert_eq!(scene.scripts_run(), 0.0);
    scene.store.schedule.world_budget = MAX_MOLANG_OPS_PER_WORLD_TICK;
    assert_eq!(scene.tick(None), 0);
    assert_eq!(scene.scripts_run(), 1.0);
}

/// Effects alone out of view must not evaluate the bones, yet play what a visible rig plays and
/// blend back in from the tick before.
#[test]
fn an_effects_only_rig_holds_its_pose_out_of_view_and_rejoins_a_visible_one() {
    let scene = || {
        Scene::configured(
            EntityAnimationLoop::Loop,
            0.12,
            [0.0, 0.0, 0.04],
            EntityOffscreenUpdate::Effects,
            // The bone poses the count of scripts run.
            |compiled| compiled.animation_keyframes[0].expressions = [Some(1), None, None],
        )
    };
    let (mut visible, mut away) = (scene(), scene());
    let mut held: Vec<BoneTransform> = Vec::new();
    for tick in 0..12 {
        let hidden = (3..9).contains(&tick);
        let before = [&visible, &away].map(|scene| scene.store.stats().evaluated_molang_ops);
        let played = [visible.tick(None), away.tick(hidden.then_some(&HIDDEN))];
        assert_eq!(played[0], played[1], "effects at tick {tick}");
        assert_eq!(visible.scripts_run(), away.scripts_run(), "tick {tick}");
        let ops = [&visible, &away].map(|scene| scene.store.stats().evaluated_molang_ops);
        let state = away.state();
        assert_eq!(state.culled, hidden);
        if hidden {
            assert!(ops[1] - before[1] < ops[0] - before[0], "tick {tick}");
            assert_eq!(state.current, held, "tick {tick}");
            assert_eq!(state.previous, held, "tick {tick}");
        } else {
            assert_eq!(state.current, visible.state().current, "tick {tick}");
            assert_eq!(state.previous, visible.state().previous, "tick {tick}");
            held.clone_from(&state.current);
        }
    }
    assert_ne!(visible.state().current, visible.state().rest);
}
