use super::*;
use assets::{
    CompiledMolangExpression, EntityAnimationProperty, MolangFunction, MolangOp, MolangSymbol,
    MolangSymbolKind,
};

const WALK_STEPS: [f32; 4] = [0.25, 0.0, 0.25, -0.05];
const WALK_FRACTIONS: [(f32, f32); 4] = [(0.0, 0.9), (0.25, 0.99), (0.5, 0.0), (1.0, 0.2)];

#[test]
fn first_person_spear_walk_distance_stays_continuous_when_steps_shorten() {
    for physics_owned in [true, false] {
        let poses = walk_distance_samples("minecraft:wooden_spear", true, true, physics_owned);
        let stop_jump = poses[1][0] - poses[0][3];
        let reverse_jump = poses[3][0] - poses[2][3];
        assert!(
            stop_jump.abs() < 1e-5 && reverse_jump.abs() < 1e-5,
            "walk phase jumps at tick boundaries: stop {stop_jump}, reverse {reverse_jump}"
        );
        assert_walk_distance(poses, false);
    }
}

#[test]
fn bow_and_third_person_spear_keep_their_projected_walk_distance() {
    for physics_owned in [true, false] {
        for (item, first_person, spear) in [
            ("minecraft:bow", true, false),
            ("minecraft:wooden_spear", false, true),
        ] {
            assert_walk_distance(
                walk_distance_samples(item, first_person, spear, physics_owned),
                true,
            );
        }
    }
}

/// Check the full stride curve, including which side of the completed tick it samples.
fn assert_walk_distance(poses: [[f32; 4]; 4], projected: bool) {
    let mut travel = 0.0;
    for (delta, samples) in WALK_STEPS.into_iter().zip(poses) {
        let step = delta.abs();
        let start = if projected { travel + step } else { travel };
        for ((fraction, _), drawn) in WALK_FRACTIONS.into_iter().zip(samples) {
            let expected = render_api::BEDROCK_112.walk_gain * (start + step * fraction);
            assert!(
                (drawn - expected).abs() < 1e-5,
                "travel {travel}, step {delta}, fraction {fraction}: {drawn} vs {expected}"
            );
        }
        travel += step;
    }
}

/// Expose the walk phase as a bone offset, without other motion queries driving frame sampling.
fn walk_distance_samples(
    item: &str,
    first_person: bool,
    spear: bool,
    physics_owned: bool,
) -> [[f32; 4]; 4] {
    use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};

    let mut compiled = crate::test_support::counting_random_compiled("minecraft:player");
    compiled.rig_bindings[0].pre_animation = None;
    compiled.render.layers[0].color = None;
    compiled.molang_symbols[4].identifier = "query.walk_distance".into();
    compiled.molang_ops[11] = MolangOp::LoadQuery(4);
    compiled.animation_keyframes[0].expressions = [None, Some(3), None];
    let assets = RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap();
    let mut store = ActorAnimationStore::with_assets(Arc::new(assets));
    let actor = TestActor {
        kind: ActorKind::Player {
            uuid: [1; 16],
            username: "walker".into(),
        },
        on_ground: Some(true),
        ..Default::default()
    };
    store.insert(1, 0, &actor);
    let mut actors = HashMap::from([(1, actor)]);
    let authority = (
        SessionGeneration::new(1),
        PositionAuthorityGeneration::new(1),
    );
    if physics_owned {
        store.set_local_motion_authority(1, Some(authority));
    }
    let context = ActorTickContext {
        is_local: true,
        is_local_player: true,
        is_local_first_person: first_person,
        main_hand: Some(item.into()),
        main_hand_is_spear: spear,
        ..Default::default()
    };
    store.advance_tick(&actors, None, Some(1), true, true, |_| context.clone());
    let mut tick = 0;
    WALK_STEPS.map(|delta| {
        tick += 1;
        if !physics_owned {
            let actor = actors.get_mut(&1).unwrap();
            actor.previous_position = actor.position;
            actor.position[2] += delta;
        }
        WALK_FRACTIONS.map(|(fraction, actor_fraction)| {
            let alpha = if physics_owned {
                let step = LocalSwingMotionSample {
                    tick,
                    delta: [0.0, 0.0, delta],
                    yaw: 0.0,
                    jumping: false,
                    progress: LocalSwingProgress {
                        frame_alpha: Some(fraction),
                        ..Default::default()
                    },
                };
                store.sync_local_swing_motion(1, authority, [step]);
                actor_fraction
            } else {
                fraction
            };
            if fraction == 0.0 {
                store.advance_tick(&actors, None, Some(1), true, false, |_| context.clone());
            }
            let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
            let layers = store
                .render_layers(&actors[&1], alpha, [0.0; 2], [0.0; 3], &mut budget, false)
                .unwrap();
            let layer = &layers.render[0];
            let rig = store.get(1).unwrap();
            let y = |bones: &[BoneTransform]| bones[0].translation_scale[1];
            let (from, to) = if layer.pose.is_empty() {
                (y(rig.previous), y(rig.current))
            } else {
                (y(&layer.previous_pose), y(&layer.pose))
            };
            from + (to - from) * alpha
        })
    })
}

/// A limb swinging as `cos(stride·38.17)·speed·57.3`, the vanilla walk curve, under a layer
/// tinted by the stride.
fn walk_assets() -> Arc<RuntimeEntityAssets> {
    let scalar = crate::test_support::scalar;
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:player");
    compiled.rig_bindings[0].initialize = None;
    compiled.rig_bindings[0].pre_animation = None;
    compiled.render.layers[0].color = Some([1; 4]);
    compiled.molang_symbols = [
        (MolangSymbolKind::Name, "wield"),
        (MolangSymbolKind::Query, "query.modified_distance_moved"),
        (MolangSymbolKind::Query, "query.modified_move_speed"),
    ]
    .map(|(kind, identifier)| MolangSymbol {
        kind,
        identifier: identifier.into(),
    })
    .into();
    compiled.molang_ops = vec![
        MolangOp::LoadQuery(1),
        MolangOp::Push(scalar(38.17)),
        MolangOp::Multiply,
        MolangOp::Call(MolangFunction::Cos),
        MolangOp::LoadQuery(2),
        MolangOp::Multiply,
        MolangOp::Push(scalar(57.3)),
        MolangOp::Multiply,
        MolangOp::LoadQuery(1),
    ]
    .into();
    compiled.molang_expressions = [(0, 8, 2), (8, 1, 1)]
        .map(|(first_op, op_count, max_stack)| CompiledMolangExpression {
            first_op,
            op_count,
            max_stack,
        })
        .into();
    compiled.animation_channels[0].property = EntityAnimationProperty::Rotation;
    compiled.animation_keyframes[0].expressions = [Some(0), None, None];
    Arc::new(RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap())
}

/// An accelerating walker's store with its previous and current tick inputs.
fn walker(context: ActorTickContext) -> (ActorAnimationStore, TestActor, [ActorTickInput; 2]) {
    let mut actor = TestActor {
        kind: ActorKind::Player {
            uuid: [1; 16],
            username: "walker".into(),
        },
        on_ground: Some(true),
        ..Default::default()
    };
    let mut store = ActorAnimationStore::with_assets(walk_assets());
    store.insert(1, 0, &actor);
    let exempt = context.is_local.then_some(1);
    for step in [0.1, 0.2, 0.25, 0.3, 0.32, 0.35] {
        actor.previous_position = actor.position;
        actor.position[0] += step;
        let actors = HashMap::from([(1, actor.clone())]);
        store.advance_tick(&actors, None, exempt, true, true, |_| context.clone());
    }
    let state = store.rigs.values().next().unwrap();
    let mut recent = state.history.iter().rev();
    let (current, previous) = (*recent.next().unwrap(), *recent.next().unwrap());
    assert_ne!(previous.distance_moved, current.distance_moved);
    (store, actor, [previous, current])
}

/// The drawn limb follows the walk curve at the frame's interpolated stride and speed, not a
/// blend of the two tick poses, in third and first person.
#[test]
fn walking_limbs_evaluate_the_walk_curve_at_the_frame_fraction() {
    let first_person = ActorTickContext {
        is_local: true,
        is_local_player: true,
        is_local_first_person: true,
        ..Default::default()
    };
    for context in [ActorTickContext::default(), first_person] {
        let (store, actor, [previous, current]) = walker(context.clone());
        for alpha in [0.25, 0.5, 0.75] {
            let lerp = |from: f32, to: f32| from + (to - from) * alpha;
            let distance = lerp(previous.distance_moved, current.distance_moved);
            let speed = lerp(previous.move_speed, current.move_speed);
            let angle = (distance * 38.17).to_radians().cos() * speed * 57.3;
            let expected = pose::quat_from_euler([-angle, 0.0, 0.0]);
            let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
            let layers = store
                .render_layers(&actor, alpha, [0.0; 2], [0.0; 3], &mut budget, false)
                .unwrap();
            let rig = store.get(1).unwrap();
            let (from, to) = match &layers.render {
                Cow::Owned(layers) if !layers[0].pose.is_empty() => {
                    (layers[0].previous_pose[0], layers[0].pose[0])
                }
                _ => (rig.previous[0], rig.current[0]),
            };
            for ((from, to), expected) in from.rotation.into_iter().zip(to.rotation).zip(expected) {
                let drawn = from + (to - from) * alpha;
                assert!(
                    (drawn - expected).abs() < 1.0e-4,
                    "walk at {alpha}, first person {}: {drawn} vs {expected}",
                    context.is_local_first_person
                );
            }
        }
    }
}

/// Unblended walk-driven layer values start each tick from the previous stride, at fraction 0 too.
#[test]
fn walk_driven_layer_values_never_jump_at_the_tick_edge() {
    let (store, actor, [previous, current]) = walker(ActorTickContext::default());
    for alpha in [0.0, 0.5, 0.99] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let layers = store
            .render_layers(&actor, alpha, [0.0; 2], [0.0; 3], &mut budget, false)
            .unwrap();
        let expected =
            previous.distance_moved + (current.distance_moved - previous.distance_moved) * alpha;
        assert!(
            (layers.render[0].color[0] - expected).abs() < 1.0e-4,
            "tint at {alpha}: {} vs {expected}",
            layers.render[0].color[0]
        );
    }
}

/// Local legs follow physics interpolation even while the independent actor fraction wraps.
#[test]
fn local_jump_walk_samples_physics_between_actor_ticks() {
    use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};

    let (mut store, mut actor, _) = walker(ActorTickContext {
        is_local: true,
        is_local_player: true,
        ..Default::default()
    });
    let authority = (
        SessionGeneration::new(1),
        PositionAuthorityGeneration::new(1),
    );
    store.set_local_motion_authority(1, Some(authority));
    actor.on_ground = Some(false);
    let before = store.rigs.values().next().unwrap().motion;
    let mut expected_walk = before;
    expected_walk.advance_walk(&MotionInput {
        delta: [0.3, 0.2, 0.0],
        riding: false,
        player: true,
        yaw: 0.0,
        head_yaw: 0.0,
        hurt_or_burning: false,
        jumping: false,
        actor_walk: false,
    });
    let completed = store.completed_tick;
    let authored = authored_state(&store);
    for (physics_alpha, actor_alpha) in [(0.0, 0.9), (0.25, 0.99), (0.5, 0.0), (0.75, 0.1)] {
        let sample = LocalSwingMotionSample {
            tick: 100,
            delta: [0.3, 0.2, 0.0],
            yaw: 0.0,
            jumping: false,
            progress: LocalSwingProgress {
                frame_alpha: Some(physics_alpha),
                ..Default::default()
            },
        };
        store.sync_local_swing_motion(1, authority, [sample]);
        let java = store.get(1).unwrap().java;
        assert_eq!(java.limb_motion(0.0), java.limb_motion(1.0));
        let distance = before.distance + (expected_walk.distance - before.distance) * physics_alpha;
        let speed = before.speed.min(1.0)
            + (expected_walk.speed.min(1.0) - before.speed.min(1.0)) * physics_alpha;
        let angle = (distance * 38.17).to_radians().cos() * speed * 57.3;
        let expected = pose::quat_from_euler([-angle, 0.0, 0.0]);
        for cached in [true, false] {
            let sample_frame = || {
                let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
                store
                    .render_layers(&actor, actor_alpha, [0.0; 2], [0.0; 3], &mut budget, false)
                    .unwrap()
            };
            let layers = if cached {
                sample_frame()
            } else {
                cache::uncached(sample_frame)
            };
            assert_eq!(layers.render[0].color[0], distance);
            for endpoint in [&layers.render[0].previous_pose, &layers.render[0].pose] {
                for (actual, expected) in endpoint[0].rotation.into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 1.0e-4,
                        "physics {physics_alpha}, actor {actor_alpha}: {actual} vs {expected}"
                    );
                }
            }
        }
    }
    assert_eq!(store.completed_tick, completed);
    assert_eq!(authored_state(&store), authored);
}
