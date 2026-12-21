use super::*;
use assets::{
    CompiledMolangExpression, EntityAnimationProperty, EntityAssetKind, EntityAssetSymbol,
    MolangOp, MolangSymbol, MolangSymbolKind,
};

const LOCAL: u64 = 1;
const FRAMES_PER_TICK: usize = 5;
const CAMERA_POSITION: [f32; 3] = [0.0, 1.6, -4.0];

fn player(runtime_id: u64) -> TestActor {
    TestActor {
        unique_id: runtime_id as i64,
        runtime_id,
        kind: ActorKind::Player {
            uuid: [runtime_id as u8; 16],
            username: format!("p{runtime_id}").into(),
        },
        on_ground: Some(true),
        ..Default::default()
    }
}

/// Body bones as `[rotation, translation]` after the shader's endpoint mix at `alpha`.
fn drawn_pose(previous: &[BoneTransform], current: &[BoneTransform], alpha: f32) -> Vec<[f32; 7]> {
    previous
        .iter()
        .zip(current)
        .map(|(previous, current)| {
            let dot: f32 = previous
                .rotation
                .iter()
                .zip(current.rotation)
                .map(|(a, b)| a * b)
                .sum();
            let sign = if dot < 0.0 { -1.0 } else { 1.0 };
            let mix = |from: f32, to: f32| from + (to - from) * alpha;
            let mut out = [0.0; 7];
            for (slot, (from, to)) in out[..4]
                .iter_mut()
                .zip(previous.rotation.iter().zip(current.rotation))
            {
                *slot = mix(*from, to * sign);
            }
            for (slot, (from, to)) in out[4..].iter_mut().zip(
                previous
                    .translation_scale
                    .iter()
                    .zip(current.translation_scale),
            ) {
                *slot = mix(*from, to);
            }
            out
        })
        .collect()
}

/// Walks `players` (the first local, in third person) for 20 sampled ticks and returns every
/// bone whose drawn pose jumps at a tick edge far beyond its in-tick motion.
fn tick_steps(
    assets: &Arc<RuntimeEntityAssets>,
    players: u64,
    look: f32,
    crowd_mode: bool,
) -> Vec<(u64, usize)> {
    let mut actors: HashMap<u64, TestActor> = (1..=players).map(|id| (id, player(id))).collect();
    let mut store = ActorAnimationStore::with_assets(Arc::clone(assets));
    for id in 1..=players {
        store.insert(1, 0, &actors[&id]);
    }
    let camera = |frame: usize| {
        let frame = frame as f32 * look;
        [5.0 + frame * 0.7, 30.0 + frame * 1.3]
    };
    let mut series: HashMap<u64, Vec<Vec<[f32; 7]>>> = HashMap::new();
    for tick in 0..24 {
        for (id, actor) in &mut actors {
            actor.previous_position = actor.position;
            actor.position[0] += 0.08 + *id as f32 * 0.02;
            if id % 3 == 0 {
                actor.yaw += 9.0;
                actor.head_yaw += 9.0;
            }
        }
        store.advance_tick(&actors, None, Some(LOCAL), true, tick == 0, |actor| {
            ActorTickContext {
                is_local: actor.runtime_id == LOCAL,
                is_local_player: actor.runtime_id == LOCAL,
                camera_rotation: camera(tick * FRAMES_PER_TICK),
                camera_position: CAMERA_POSITION,
                ..Default::default()
            }
        });
        if tick < 4 {
            continue;
        }
        for step in 0..FRAMES_PER_TICK {
            let alpha = step as f32 / FRAMES_PER_TICK as f32;
            let frame = tick * FRAMES_PER_TICK + step;
            let mut sampler =
                ActorRenderFrame::new(&store, &actors, camera(frame), CAMERA_POSITION, alpha);
            for id in 1..=players {
                let rig = store.get(id).unwrap();
                if crowd_mode && id != LOCAL {
                    sampler.prefer_remote_player_tick(id);
                }
                let layers = sampler.layers_with_skin(id).unwrap();
                if crowd_mode && id != LOCAL {
                    assert!(matches!(layers.render, Cow::Borrowed(_)));
                    assert_ne!(rig.previous, rig.current);
                }
                // Presentation draws frame-sampled bodies and otherwise the committed tick pair.
                let body = match &layers.render {
                    Cow::Owned(layers) => layers
                        .iter()
                        .find(|layer| layer.geometry.is_none() && !layer.pose.is_empty()),
                    Cow::Borrowed(_) => None,
                };
                series.entry(id).or_default().push(match body {
                    Some(body) => drawn_pose(&body.previous_pose, &body.pose, alpha),
                    None => drawn_pose(rig.previous, rig.current, alpha),
                });
            }
        }
    }
    assert_eq!(
        store.frame_fallbacks(),
        0,
        "ordinary players never fall back"
    );
    let mut steps = Vec::new();
    for (id, frames) in &series {
        for bone in 0..frames[0].len() {
            let deltas: Vec<f32> = frames
                .windows(2)
                .map(|pair| {
                    pair[0][bone]
                        .iter()
                        .zip(pair[1][bone])
                        .map(|(a, b)| (a - b).abs())
                        .sum()
                })
                .collect();
            let stepped = (FRAMES_PER_TICK - 1..deltas.len() - 1)
                .step_by(FRAMES_PER_TICK)
                .any(|edge| deltas[edge] > deltas[edge - 1].max(deltas[edge + 1]) * 3.0 + 1.0e-4);
            if stepped {
                steps.push((*id, bone));
            }
        }
    }
    steps.sort_unstable();
    steps
}

/// Nine walking or turning players, local and remote, never step once per tick, with or
/// without look input moving the camera between frames.
#[test]
fn installed_player_poses_change_every_frame_without_tick_steps() {
    let Some(assets) = crate::test_support::installed_entity_assets("player animation") else {
        return;
    };
    for crowd_mode in [false, true] {
        for look in [0.0, 1.0] {
            let steps = tick_steps(&assets, 9, look, crowd_mode);
            assert!(
                steps.is_empty(),
                "crowd mode {crowd_mode}, look {look}: tick steps (player, bone) {steps:?}"
            );
        }
    }
}

/// A walk variable that another script also writes beside an unrelated camera read keeps the
/// walk clip tick-interpolated while the camera moves.
#[test]
fn camera_reads_beside_a_walk_variable_keep_walking_smooth() {
    assert_smooth_walk(walk_catalog(false));
}

/// A walk clip that genuinely reads the camera still interpolates its motion between ticks.
#[test]
fn camera_dependent_walk_clips_keep_walking_smooth() {
    assert_smooth_walk(walk_catalog(true));
}

fn assert_smooth_walk(assets: Arc<RuntimeEntityAssets>) {
    for players in [1, 9] {
        for look in [0.0, 1.0] {
            let steps = tick_steps(&assets, players, look, false);
            assert!(
                steps.is_empty(),
                "{players} players, look {look}: tick steps (player, bone) {steps:?}"
            );
        }
    }
}

#[test]
fn camera_pan_preserves_idle_animation_with_spear_inputs() {
    assert_idle_pan(player_catalog("query.life_time", true));
}

#[test]
fn blended_walk_and_attack_reuse_matching_pre_animation() {
    exercise_attacks(walk_catalog(false), 1);
}

#[test]
fn installed_attackers_match_full_replay_while_turning() {
    if let Some(assets) = crate::test_support::installed_entity_assets("moving sword attacks") {
        let (selections, full) = exercise_attacks(assets, 1);
        assert!(
            selections * 2 < full,
            "replayed {selections} of {full} selections"
        );
    }
}

#[test]
fn player_setup_follows_weapon_branches_and_snapshot_changes() {
    let Some(assets) = crate::test_support::installed_entity_assets("remote weapon changes") else {
        return;
    };
    let mut store = ActorAnimationStore::with_assets(assets);
    let mut actors = HashMap::from([(2, player(2))]);
    store.insert(1, 0, &actors[&2]);
    for tick in 0..12 {
        let actor = actors.get_mut(&2).unwrap();
        actor.previous_position = actor.position;
        actor.position[0] += 0.17;
        actor.pitch += 3.;
        if tick % 3 == 0 {
            store.start_swing(2, 6, 6);
        }
        let spear = (4..8).contains(&tick);
        let item = if spear {
            "minecraft:iron_spear"
        } else {
            "minecraft:diamond_sword"
        };
        store.advance_tick(&actors, None, None, true, false, |_| ActorTickContext {
            main_hand: Some(item.into()),
            main_hand_is_spear: spear,
            main_hand_swing_seconds: Some(0.95),
            ..Default::default()
        });
        for (stamp, alpha) in [(1, 0.1), (1, 0.6), (2, 0.8), (2, 0.35)] {
            let snapshots = Snapshots(&actors, stamp);
            let sample = || {
                let mut frame = ActorRenderFrame::new(
                    &store,
                    &snapshots,
                    [alpha, 30. * alpha],
                    CAMERA_POSITION,
                    alpha,
                );
                frame.sample_ordered(&[2]);
                let layers = frame.cached_layers(2).unwrap();
                (
                    layers.render.to_vec(),
                    layers.visibility,
                    layers.head_rotation,
                )
            };
            assert_eq!(
                sample(),
                cache::uncached(sample),
                "tick {tick}, alpha {alpha}"
            );
        }
    }
    assert_eq!(store.frame_fallbacks(), 0);
}

/// Make the walk clip depend on a swing gate and an optional additional weight.
fn gated_walk(extra: &[MolangOp]) -> Arc<RuntimeEntityAssets> {
    let mut compiled = player_clips("query.modified_distance_moved", false);
    compiled.molang_symbols[2].identifier =
        assets::entity::EngineVariable::AttackTime.name().into();
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols.insert(
        2,
        MolangSymbol {
            kind: MolangSymbolKind::Query,
            identifier: "query.position".into(),
        },
    );
    compiled.molang_symbols = symbols.into();
    let mut ops = compiled.molang_ops.into_vec();
    // The extra query sorts before all of this player's variables.
    for op in &mut ops {
        if let MolangOp::LoadVariable(symbol) | MolangOp::StoreVariable(symbol) = op {
            *symbol += 1;
        }
    }
    let first = ops.len();
    ops.extend([
        MolangOp::LoadVariable(3),
        MolangOp::Push(crate::test_support::scalar(0.25)),
        MolangOp::Greater,
    ]);
    ops.extend_from_slice(extra);
    let mut expressions = compiled.molang_expressions.into_vec();
    compiled.rig_animations[0].weight = Some(expressions.len() as u32);
    expressions.push(CompiledMolangExpression {
        first_op: first as u32,
        op_count: (ops.len() - first) as u16,
        max_stack: 2,
    });
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    let assets = RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap();
    Arc::new(assets)
}

#[test]
fn moving_clip_gates_keep_each_use_of_the_swing_timer() {
    // Changes above the threshold still affect the weight on the second path.
    let selections = [&[][..], &[MolangOp::LoadVariable(3), MolangOp::Multiply]].map(|ops| {
        let (actual, full) = exercise_attacks(gated_walk(ops), 1);
        assert!(full > 0);
        actual
    });
    assert!(
        selections[0] < selections[1],
        "selection counts {selections:?}"
    );
}

#[test]
fn moving_clips_refresh_position_queries_when_the_snapshot_changes_within_a_tick() {
    let mut store = ActorAnimationStore::with_assets(gated_walk(&[
        MolangOp::Push(crate::test_support::scalar(1.0)),
        MolangOp::CallQuery(assets::MolangCall {
            symbol: 2,
            arguments: 1,
        }),
        MolangOp::Multiply,
    ]));
    let mut actors = HashMap::from([(2, player(2))]);
    store.insert(1, 0, &actors[&2]);
    store.start_swing(2, 6, 6);
    for _ in 0..4 {
        let actor = actors.get_mut(&2).unwrap();
        actor.previous_position = actor.position;
        actor.position[0] += 0.17;
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
    }
    let sample = |actors, stamp, alpha| {
        let snapshots = Snapshots(actors, stamp);
        let mut frame = ActorRenderFrame::new(&store, &snapshots, [0.; 2], CAMERA_POSITION, alpha);
        frame.sample_ordered(&[2]);
        frame.cached_layers(2).unwrap().render.to_vec()
    };
    sample(&actors, 1, 0.6);
    clips::take_replays();
    sample(&actors, 1, 0.7);
    assert_eq!(clips::take_replays(), 0);
    let mut changed = actors.clone();
    changed.get_mut(&2).unwrap().status.network_position_offset = 1.0;
    let updated = sample(&changed, 2, 0.8);
    assert!(clips::take_replays() > 0);
    assert_eq!(updated, cache::uncached(|| sample(&changed, 2, 0.8)));
    assert_ne!(updated, cache::uncached(|| sample(&actors, 1, 0.8)));
}

/// Compare both pose endpoints during stride changes, swing wraps and camera movement.
fn exercise_attacks(assets: Arc<RuntimeEntityAssets>, max_runs: usize) -> (usize, usize) {
    let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
    let mut actors = HashMap::from([(2, player(2))]);
    store.insert(1, 0, &actors[&2]);
    let (mut runs, mut references, mut allocations, mut samples) = (0, 0, 0, 0);
    let (mut selections, mut full_selections) = (0, 0);
    for tick in 0..12 {
        let actor = actors.get_mut(&2).unwrap();
        actor.previous_position = actor.position;
        actor.position[0] += 0.17;
        actor.yaw += 7.;
        actor.head_yaw = actor.yaw + 20.;
        if tick % 2 == 0 {
            store.start_swing(2, 6, 6);
        }
        store.advance_tick(&actors, None, None, true, false, |_| ActorTickContext {
            main_hand: Some("minecraft:diamond_sword".into()),
            ..Default::default()
        });
        let binding = store.rigs.values().next().unwrap().rig_binding;
        let script = assets.rig_bindings()[binding].pre_animation.unwrap() as usize;
        let snapshots = Snapshots(&actors, tick);
        let sample = |alpha: f32| {
            let mut frame = ActorRenderFrame::new(
                &store,
                &snapshots,
                [alpha, 30. * alpha],
                CAMERA_POSITION,
                alpha,
            );
            frame.sample_ordered(&[2]);
            let layers = frame.cached_layers(2).unwrap();
            (
                layers.render.to_vec(),
                layers.visibility,
                layers.held_item_scale,
                layers.head_rotation,
            )
        };
        for alpha in [0.1, 0.25, 0.5, 0.75, 0.95, 0.4] {
            evaluation::take_expression_work();
            clips::take_replays();
            let (actual, alloc) = test_alloc::measure(|| sample(alpha));
            selections += clips::take_replays();
            let work = evaluation::take_expression_work();
            let expected = cache::uncached(|| sample(alpha));
            full_selections += clips::take_replays();
            let baseline = evaluation::take_expression_work();
            assert_eq!(actual, expected, "tick {tick}, alpha {alpha}");
            if tick > 1 {
                runs += work.get(script).copied().unwrap_or(0);
                references += baseline[script];
                samples += 1;
                allocations += alloc.calls;
            }
        }
    }
    eprintln!(
        "attack samples {samples}, pre-animation runs {runs} of {references}, heap calls {allocations}, clip selections {selections} of {full_selections}"
    );
    assert_eq!(store.frame_fallbacks(), 0);
    assert_eq!(references, 3 * samples);
    assert!(
        runs <= max_runs * samples,
        "repeated {runs} setups across {samples} frames"
    );
    (selections, full_selections)
}

#[test]
fn installed_idle_player_reuses_setup_but_samples_each_pose() {
    let Some(assets) = crate::test_support::installed_entity_assets("idle player setup") else {
        return;
    };
    let mut store = ActorAnimationStore::with_assets(assets);
    let actors = HashMap::from([(2, player(2))]);
    store.insert(1, 0, &actors[&2]);
    for _ in 0..5 {
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
    }
    let sample = |stamp, alpha: f32| {
        let snapshots = Snapshots(&actors, stamp);
        let mut frame =
            ActorRenderFrame::new(&store, &snapshots, [0., alpha], [alpha, 1., -4.], alpha);
        evaluation::take_query_work();
        frame.sample_ordered(&[2]);
        let layers = frame.cached_layers(2).unwrap();
        (layers.render.to_vec(), evaluation::take_query_work())
    };
    let (first, _) = sample(1, 0.1);
    let (_, cold) = sample(2, 0.2);
    let (later, warm) = sample(2, 0.8);
    eprintln!("idle player queries per frame, new snapshot {cold}, same snapshot {warm}");
    assert_ne!(first[0].pose, later[0].pose);
    assert_eq!(later, cache::uncached(|| sample(2, 0.8)).0);
    assert_eq!(store.frame_fallbacks(), 0);
    assert!(warm * 2 < cold, "warm {warm}, cold {cold}");
}

#[test]
fn prepared_clip_weights_follow_time_thresholds_and_continuous_inputs() {
    for threshold in [false, true] {
        let mut compiled = player_clips("query.frame_alpha", true);
        // This script supplies the spear gate so no native time-dependent override is needed.
        compiled.molang_symbols[2].identifier = assets::entity::EngineVariable::MeleeSpearEquipped
            .name()
            .into();
        compiled.rig_bindings[0].pre_animation = Some(4);
        if threshold {
            let first = compiled.molang_expressions[4].first_op as usize;
            compiled.molang_ops[first + 1] = MolangOp::Push(crate::test_support::scalar(0.5));
            compiled.molang_ops[first + 2] = MolangOp::Less;
        }
        // The same pre-animation write drives the first clip's weight and bone rotation.
        compiled.rig_animations[0].weight = Some(1);
        let assets =
            RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap();
        let actors = HashMap::from([(2, player(2))]);
        let mut store = ActorAnimationStore::with_assets(Arc::new(assets));
        store.insert(1, 0, &actors[&2]);
        for _ in 0..2 {
            store.advance_tick(&actors, None, None, true, false, |_| {
                ActorTickContext::default()
            });
            let snapshots = Snapshots(&actors, 1);
            let sample = |alpha| {
                let mut frame =
                    ActorRenderFrame::new(&store, &snapshots, [0.; 2], CAMERA_POSITION, alpha);
                frame.sample_ordered(&[2]);
                frame.cached_layers(2).unwrap().render.to_vec()
            };
            let poses = [0.1, 0.3, 0.5, 0.8, 0.2].map(|alpha| {
                clips::take_replays();
                let layers = sample(alpha);
                let reused = threshold && (alpha == 0.3 || alpha == 0.8);
                assert_eq!(
                    clips::take_replays(),
                    usize::from(!reused),
                    "threshold {threshold}, alpha {alpha}"
                );
                assert_eq!(layers, cache::uncached(|| sample(alpha)), "alpha {alpha}");
                layers[0].pose.clone()
            });
            assert_ne!(poses[0], poses[3]);
            assert_eq!(poses[0] == poses[1], threshold);
            assert_eq!(store.frame_fallbacks(), 0);
        }
    }
}

#[test]
fn installed_player_pan_preserves_idle_animation() {
    if let Some(assets) = crate::test_support::installed_entity_assets("camera pan") {
        assert_idle_pan(assets);
    }
}

/// A moving view must draw the same live idle pose as a fixed view at each frame time.
fn assert_idle_pan(assets: Arc<RuntimeEntityAssets>) {
    let actor = player(2);
    let mut store = ActorAnimationStore::with_assets(assets);
    store.insert(1, 0, &actor);
    let actors = HashMap::from([(2, actor)]);
    for _ in 0..5 {
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
    }
    let sample = |yaw, offset, alpha| {
        let mut frame =
            ActorRenderFrame::new(&store, &actors, [0.0, yaw], [offset, 0.0, 0.0], alpha);
        let before = frame.remaining_ops();
        let layers = frame.layers_with_skin(2).unwrap();
        (layers.render.into_owned(), before - frame.remaining_ops())
    };
    sample(0.0, 0.0, 0.1);
    let (still, fixed_work) = sample(0.0, 0.0, 0.4);
    let (turned, pan_work) = sample(3.0, 0.25, 0.4);
    let (later, _) = sample(4.0, 0.4, 0.8);
    assert_eq!(store.frame_fallbacks(), 0);
    assert_eq!(still, turned);
    assert_ne!(
        turned[0].pose, later[0].pose,
        "idle animation still advances between ticks"
    );
    assert!(pan_work <= fixed_work, "pan {pan_work}, fixed {fixed_work}");
}

/// Drive the test player's stride from its distance travelled.
fn walk_catalog(camera_walk: bool) -> Arc<RuntimeEntityAssets> {
    player_catalog("query.modified_distance_moved", camera_walk)
}

/// The primary clip reads a time or distance variable and optionally a spear-use input.
/// An unrelated script also writes the same variable beside a spear read.
fn player_catalog(driver: &str, read_spear: bool) -> Arc<RuntimeEntityAssets> {
    let compiled = player_clips(driver, read_spear);
    Arc::new(RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap())
}

/// Editable player rig with a primary clip and a dormant spear clip.
fn player_clips(driver: &str, read_spear: bool) -> assets::CompiledEntityAssets {
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:player");
    compiled.rig_bindings[0].initialize = None;
    compiled.render.layers[0].color = None;
    let mut symbols = compiled.symbols.into_vec();
    symbols.insert(
        3,
        EntityAssetSymbol {
            kind: EntityAssetKind::Animation,
            identifier: "animation.spear".into(),
            ..symbols[2].clone()
        },
    );
    compiled.symbols = symbols.into();
    *compiled.rig_bindings[0].render_controller.as_mut().unwrap() += 1;
    compiled.molang_symbols = [
        (MolangSymbolKind::Name, "wield"),
        (MolangSymbolKind::Query, driver),
        (MolangSymbolKind::Variable, "variable.spear_copy"),
        (MolangSymbolKind::Variable, "variable.tcos0"),
        (
            MolangSymbolKind::Variable,
            "variable.tp_melee_spear_use_arm_rotation_x",
        ),
    ]
    .map(|(kind, identifier)| MolangSymbol {
        kind,
        identifier: identifier.into(),
    })
    .into();
    let scalar = crate::test_support::scalar;
    let walk = [
        MolangOp::LoadQuery(1),
        MolangOp::Push(scalar(40.0)),
        MolangOp::Multiply,
        MolangOp::StoreVariable(3),
    ];
    compiled.molang_ops = walk
        .into_iter()
        .chain([
            MolangOp::Push(scalar(0.0)),
            MolangOp::LoadVariable(3),
            MolangOp::LoadVariable(4),
            MolangOp::Push(scalar(0.0)),
        ])
        // Another entity's script writes the same walk variable beside a camera read.
        .chain(walk)
        .chain([
            MolangOp::LoadVariable(4),
            MolangOp::StoreVariable(2),
            MolangOp::Push(scalar(0.0)),
        ])
        .collect();
    compiled.molang_expressions = [(0, 5, 2), (5, 1, 1), (6, 1, 1), (7, 1, 1), (8, 7, 2)]
        .map(|(first_op, op_count, max_stack)| CompiledMolangExpression {
            first_op,
            op_count,
            max_stack,
        })
        .into();
    compiled.rig_bindings[0].pre_animation = Some(0);
    compiled.animation_channels[0].property = EntityAnimationProperty::Rotation;
    compiled.animation_keyframes[0].expressions = [Some(1), read_spear.then_some(2), None];
    let mut channels = compiled.animation_channels.into_vec();
    let mut spear = channels[0].clone();
    spear.first_keyframe = 1;
    channels.push(spear);
    compiled.animation_channels = channels.into();
    let mut keys = compiled.animation_keyframes.into_vec();
    let mut spear = keys[0];
    spear.expressions = [Some(2), None, None];
    keys.push(spear);
    compiled.animation_keyframes = keys.into();
    let mut clips = compiled.animation_clips.into_vec();
    let mut spear = clips[0];
    spear.symbol = 3;
    spear.first_channel = 1;
    clips.push(spear);
    compiled.animation_clips = clips.into();
    let mut bindings = compiled.rig_animations.into_vec();
    // The camera clip makes the rig camera-capable but never contributes.
    let mut spear = bindings[0];
    spear.clip = 1;
    spear.order = 1;
    spear.weight = Some(3);
    bindings.push(spear);
    compiled.rig_animations = bindings.into();
    compiled.rig_geometries[0].animation_count += 1;
    compiled
}

/// A frame that runs out of expression budget counts its fallback to the tick pair.
#[test]
fn exhausted_frames_count_their_fallbacks() {
    let actors = HashMap::from([(1, player(1))]);
    let mut store = ActorAnimationStore::with_assets(walk_catalog(true));
    store.insert(1, 0, &actors[&1]);
    for _ in 0..3 {
        store.advance_tick(&actors, None, None, true, true, |_| {
            ActorTickContext::default()
        });
    }
    let mut frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.5);
    frame.set_remaining_ops(0);
    assert!(frame.layers(1).is_some());
    assert_eq!(store.frame_fallbacks(), 1);
}
