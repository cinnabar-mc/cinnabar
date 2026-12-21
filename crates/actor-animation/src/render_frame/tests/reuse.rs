use super::*;

/// Two independently tinted layers; only the second reads the frame fraction.
fn fixture() -> (ActorAnimationStore, TestActor) {
    let actor = TestActor::default();
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    compiled.rig_bindings[0].pre_animation = None;
    compiled.animation_keyframes[0].expressions = [None; 3];
    compiled.render.layers[0].color = Some([1; 4]);
    let mut layers = compiled.render.layers.to_vec();
    let mut layer = layers[0];
    layer.color = Some([3; 4]);
    let mut slots = compiled.render.slots.to_vec();
    let mut candidates = compiled.render.candidates.to_vec();
    let mut slot = slots[0];
    slot.first_candidate = candidates.len() as u32;
    candidates.push(candidates[0]);
    layer.first_slot = slots.len() as u32;
    slots.push(slot);
    compiled.render.slots = slots.into();
    compiled.render.candidates = candidates.into();
    layers.push(layer);
    compiled.render.layers = layers.into();
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let mut store = ActorAnimationStore::with_assets(assets);
    store.insert(1, 0, &actor);
    store.advance_tick(
        &HashMap::from([(1, actor.clone())]),
        None,
        None,
        true,
        false,
        |_| ActorTickContext::default(),
    );
    (store, actor)
}

/// Samples through the store so each new consumer exercises the retained actor state.
fn sample(store: &ActorAnimationStore, actor: &TestActor, alpha: f32) -> Vec<RenderTextureLayer> {
    let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
    store
        .render_layers(actor, alpha, [0.0; 2], [0.0; 3], &mut budget, true)
        .unwrap()
        .render
        .into_owned()
}

#[test]
fn single_input_frame_programs_need_no_per_occurrence_allocation() {
    let (store, _) = fixture();
    let assets = store.assets.as_deref().unwrap();
    // A variable read and a frame query, including a second use of the same symbol.
    for index in [1, 3] {
        let ((plan, next), allocations) = test_alloc::measure(|| {
            let plan = cache::Inputs::new(assets, [index, index]);
            let next = plan.fresh();
            (plan, next)
        });
        assert!(plan.pure() && next.pure());
        assert_eq!(allocations, test_alloc::Allocations::default());
    }
}

#[test]
fn unchanged_frame_inputs_run_no_layer_bytecode() {
    let (store, actor) = fixture();
    let first = sample(&store, &actor, 0.25);
    evaluation::take_expression_work();
    assert_eq!(sample(&store, &actor, 0.25), first);
    assert_eq!(evaluation::take_expression_work().iter().sum::<usize>(), 0);
}

#[test]
fn changed_fraction_evaluates_only_its_dependent_layer() {
    let (store, actor) = fixture();
    let first = sample(&store, &actor, 0.25);
    evaluation::take_expression_work();
    let second = sample(&store, &actor, 0.75);
    let work = evaluation::take_expression_work();
    assert_eq!(second[0], first[0]);
    assert_ne!(second[1].color, first[1].color);
    assert_eq!(work[1], 0);
    assert_eq!(work[3], 1);
}

#[test]
fn render_only_swing_retains_both_completed_body_poses() {
    let actor = TestActor::default();
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols.insert(
        7,
        assets::MolangSymbol {
            kind: assets::MolangSymbolKind::Variable,
            identifier: "variable.attack_time".into(),
        },
    );
    compiled.molang_symbols = symbols.into();
    let mut expressions = compiled.molang_expressions.into_vec();
    let expression = expressions.len() as u32;
    expressions.push(assets::CompiledMolangExpression {
        first_op: compiled.molang_ops.len() as u32,
        op_count: 1,
        max_stack: 1,
    });
    compiled.molang_expressions = expressions.into();
    let mut ops = compiled.molang_ops.into_vec();
    for op in &mut ops {
        if let MolangOp::LoadVariable(symbol) | MolangOp::StoreVariable(symbol) = op
            && *symbol >= 7
        {
            *symbol += 1;
        }
    }
    ops.push(MolangOp::LoadVariable(7));
    compiled.molang_ops = ops.into();
    compiled.render.layers[0].color = Some([expression; 4]);
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let mut store = ActorAnimationStore::with_assets(assets);
    store.insert(1, 0, &actor);
    let actors = HashMap::from([(actor.runtime_id, actor.clone())]);
    let progress = LocalSwingProgress {
        bedrock: [0.25, 0.75],
        java: [0.25, 0.75],
        frame_alpha: None,
    };
    store.sync_local_swing(actor.runtime_id, progress);
    for _ in 0..2 {
        store.advance_tick(&actors, None, None, true, false, |_| Default::default());
    }
    let rig = store.get(actor.runtime_id).unwrap();
    let completed = &rig.render[0];
    assert_ne!(rig.previous, rig.current);
    let authored = authored_state(&store);
    for alpha in [0.25, 0.75, 0.25] {
        let layers = sample(&store, &actor, alpha);
        assert_eq!(layers[0].color, [progress.bedrock_progress(alpha); 4]);
        assert!(Arc::ptr_eq(
            &layers[0].previous_pose,
            &completed.previous_pose
        ));
        assert!(Arc::ptr_eq(&layers[0].pose, &completed.pose));
        assert_eq!(authored_state(&store), authored);
    }
}

/// Walk and attack queries feed separate axes while the layer reads the current frame fraction.
fn moving_fixture() -> (ActorAnimationStore, HashMap<u64, TestActor>) {
    moving_fixture_tinted_by("query.frame_alpha")
}

/// A walking player whose layer colour is the value of `query`.
fn moving_fixture_tinted_by(query: &str) -> (ActorAnimationStore, HashMap<u64, TestActor>) {
    moving_fixture_with(query, |_| {})
}

/// A walking player whose layer colour is the value of `query`, with `edit` applied to its assets.
fn moving_fixture_with(
    query: &str,
    edit: impl FnOnce(&mut assets::CompiledEntityAssets),
) -> (ActorAnimationStore, HashMap<u64, TestActor>) {
    let actor = TestActor {
        kind: ActorKind::Player {
            uuid: [1; 16],
            username: "fixture".into(),
        },
        ..Default::default()
    };
    let mut compiled = crate::test_support::counting_random_compiled(
        assets::facts::VanillaEntity::Player.identifier(),
    );
    compiled.rig_bindings[0].pre_animation = None;
    compiled.molang_symbols[4].identifier = "query.modified_distance_moved".into();
    compiled.molang_symbols[7].identifier = "variable.attack_time".into();
    let tint = compiled
        .molang_symbols
        .iter_mut()
        .find(|symbol| symbol.identifier.as_ref() == "query.frame_alpha")
        .unwrap();
    tint.identifier = query.into();
    let mut ops = compiled.molang_ops.to_vec();
    ops[9] = MolangOp::LoadQuery(4);
    compiled.molang_ops = ops.into();
    let mut expressions = compiled.molang_expressions.to_vec();
    expressions.push(assets::CompiledMolangExpression {
        first_op: compiled.molang_ops.len() as u32,
        op_count: 1,
        max_stack: 1,
    });
    let mut ops = compiled.molang_ops.to_vec();
    ops.push(MolangOp::LoadVariable(7));
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    compiled.animation_keyframes[0].expressions = [Some(1), Some(4), None];
    compiled.render.layers[0].color = Some([3; 4]);
    edit(&mut compiled);
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let mut store = ActorAnimationStore::with_assets(assets);
    store.insert(1, 0, &actor);
    (store, HashMap::from([(1, actor)]))
}

#[test]
fn body_reuses_only_unpublished_storage_and_discards_failed_writes() {
    let (store, _) = fixture();
    let state = store.rigs.values().next().unwrap();
    let mut poses = composition::Compositions::default();
    let mut local = vec![pose::LocalDelta::default(); state.posed_bones().len()];
    let first = poses.body(state, false, &local).unwrap();
    let saved = first.to_vec();
    local[0].translation[0] = 2.0;
    let second = poses.body(state, false, &local).unwrap();
    assert_ne!(&*second, &*first);
    assert_eq!(&*first, saved);
    let expected = second.to_vec();
    drop(second);
    local[0].translation[0] = 3.0;
    let (third, calls) = test_alloc::count(|| poses.body(state, false, &local).unwrap());
    assert_eq!(calls, 0);
    let third_value = third.to_vec();
    assert_ne!(third_value, expected);
    drop(third);
    local.last_mut().unwrap().scale[2] = f32::NAN;
    assert!(poses.body(state, false, &local).is_none());
    local.last_mut().unwrap().scale[2] = 1.0;
    assert_eq!(&*poses.body(state, false, &local).unwrap(), third_value);
}

#[test]
fn cached_walk_and_swing_match_uncached_samples_and_retain_pose_allocations() {
    let (mut store, mut actors) = moving_fixture();
    for tick in 0..12 {
        let actor = actors.get_mut(&1).unwrap();
        actor.previous_position = actor.position;
        actor.position[0] += 0.1 + tick as f32 * 0.01;
        if tick % 3 == 0 {
            store.start_swing(1, 6, 6);
        }
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
        let authored = authored_state(&store);
        for alpha in [0.0, 0.25, 0.5, 0.75, 0.99, 0.25] {
            let cached = sample(&store, &actors[&1], alpha);
            let expected = cache::uncached(|| sample(&store, &actors[&1], alpha));
            assert_eq!(cached, expected, "tick {tick}, fraction {alpha}");
            evaluation::take_expression_work();
            let repeated = sample(&store, &actors[&1], alpha);
            assert_eq!(evaluation::take_expression_work().iter().sum::<usize>(), 0);
            assert!(Arc::ptr_eq(&cached[0].pose, &repeated[0].pose));
            assert!(Arc::ptr_eq(
                &cached[0].previous_pose,
                &repeated[0].previous_pose
            ));
            assert_eq!(authored_state(&store), authored);
        }
    }
}

#[test]
fn cached_random_and_variable_effects_match_the_ordinary_replay() {
    let actor = TestActor::default();
    let mut store = ActorAnimationStore::with_assets(crate::test_support::counting_random_assets());
    store.insert(1, 0, &actor);
    let actors = HashMap::from([(1, actor.clone())]);
    for _ in 0..3 {
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
        let authored = authored_state(&store);
        for alpha in [0.25, 0.25, 0.75, 0.25] {
            let cached = sample(&store, &actor, alpha);
            assert_eq!(cached, cache::uncached(|| sample(&store, &actor, alpha)));
            assert_eq!(authored_state(&store), authored);
        }
    }
}

#[test]
fn held_tick_history_invalidates_a_retained_frame_sample() {
    let (mut store, mut actors) = moving_fixture();
    for position in [0.1, 0.4] {
        let actor = actors.get_mut(&1).unwrap();
        actor.previous_position = actor.position;
        actor.position[0] = position;
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
    }
    let before = sample(&store, &actors[&1], 0.5);
    store
        .rigs
        .values_mut()
        .next()
        .unwrap()
        .render_frame
        .as_mut()
        .unwrap()
        .hold_motion();
    let after = sample(&store, &actors[&1], 0.5);
    assert_eq!(after, cache::uncached(|| sample(&store, &actors[&1], 0.5)));
    assert_ne!(after, before);
}

#[test]
fn unchanged_frames_replay_each_occurrence_of_a_side_effecting_expression() {
    let actor = TestActor::default();
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    compiled.rig_bindings[0].pre_animation = None;
    compiled.animation_keyframes[0].expressions = [None; 3];
    let program = [
        MolangOp::LoadVariable(7),
        MolangOp::Push(crate::test_support::scalar(1.0)),
        MolangOp::Add,
        MolangOp::StoreVariable(7),
        MolangOp::Push(crate::test_support::scalar(0.0)),
        MolangOp::CallQuery(assets::MolangCall {
            symbol: 1,
            arguments: 1,
        }),
        MolangOp::Pop,
        MolangOp::LoadVariable(7),
    ];
    let mut expressions = compiled.molang_expressions.to_vec();
    let expression = expressions.len() as u32;
    expressions.push(assets::CompiledMolangExpression {
        first_op: compiled.molang_ops.len() as u32,
        op_count: program.len() as u16,
        max_stack: 2,
    });
    let mut ops = compiled.molang_ops.to_vec();
    ops.extend(program);
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    compiled.render.layers[0].color = Some([expression; 4]);
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let mut store = ActorAnimationStore::with_assets(assets);
    store.insert(1, 0, &actor);
    store.advance_tick(
        &HashMap::from([(1, actor.clone())]),
        None,
        None,
        true,
        false,
        |_| ActorTickContext::default(),
    );
    let authored = authored_state(&store);
    let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
    let first = store
        .render_layers(&actor, 0.25, [0.0; 2], [0.0; 3], &mut budget, false)
        .unwrap();
    assert!(matches!(first.render, Cow::Owned(_)));
    assert_eq!(first.render[0].color, [1.0, 2.0, 3.0, 4.0]);
    evaluation::take_expression_work();
    assert_eq!(sample(&store, &actor, 0.25), first.render.as_ref());
    assert_eq!(evaluation::take_expression_work().iter().sum::<usize>(), 0);
    assert_eq!(authored_state(&store), authored);
}

/// Publishes a time comparison to a channel, optionally using the same time as a factor.
fn time_gate_fixture(scale: bool) -> (ActorAnimationStore, TestActor, usize) {
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    compiled.rig_bindings[0].initialize = None;
    let mut expressions = compiled.molang_expressions.into_vec();
    let setup = expressions.len();
    let mut ops = compiled.molang_ops.into_vec();
    let first = ops.len();
    ops.extend([
        MolangOp::LoadQuery(1),
        MolangOp::Push(crate::test_support::scalar(0.5)),
        MolangOp::Less,
    ]);
    if scale {
        ops.extend([MolangOp::LoadQuery(1), MolangOp::Multiply]);
    }
    ops.extend([MolangOp::StoreVariable(7), MolangOp::LoadVariable(7)]);
    expressions.push(assets::CompiledMolangExpression {
        first_op: first as u32,
        op_count: (ops.len() - first) as u16,
        max_stack: 2,
    });
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    compiled.rig_bindings[0].pre_animation = Some(setup as u32);
    compiled.animation_keyframes[0].expressions = [None; 3];
    compiled.render.layers[0].color = Some([1, 3, 1, 3]);
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let actor = TestActor::default();
    let mut store = ActorAnimationStore::with_assets(assets);
    store.insert(1, 0, &actor);
    store.advance_tick(
        &HashMap::from([(actor.runtime_id, actor.clone())]),
        None,
        None,
        true,
        false,
        |_| ActorTickContext::default(),
    );
    (store, actor, setup)
}

#[test]
fn a_second_raw_read_invalidates_an_unchanged_comparison() {
    let (store, actor, _) = time_gate_fixture(true);
    for fraction in [0.1, 0.4, 0.5, 0.8, 0.25] {
        let layers = sample(&store, &actor, fraction);
        assert_eq!(layers, cache::uncached(|| sample(&store, &actor, fraction)));
        assert_eq!(
            layers[0].color[0],
            if fraction < 0.5 { fraction } else { 0.0 }
        );
    }
}

/// A clock comparison can stay unchanged while the pose still follows the current fraction.
#[test]
fn time_gate_replays_only_when_its_result_changes() {
    let (store, actor, setup) = time_gate_fixture(false);
    let mut previous = None;
    for fraction in [0.1, 0.4, 0.5, 0.8, 0.25] {
        let expected = cache::uncached(|| sample(&store, &actor, fraction));
        evaluation::take_expression_work();
        evaluation::selection_work::take();
        let layers = sample(&store, &actor, fraction);
        let work = evaluation::take_expression_work();
        let saved = evaluation::selection_work::take().saved;
        assert_eq!(layers, expected);
        let gate = fraction < 0.5;
        assert_eq!(
            work.get(setup).copied().unwrap_or_default(),
            usize::from(previous != Some(gate))
        );
        assert_eq!(saved, 0, "frame scratch already restores every write");
        previous = Some(gate);
    }
}

/// A stable invocation order avoids searches even as frame-dependent channel values change.
#[test]
fn repeated_frame_programs_avoid_index_searches() {
    let (store, actor) = fixture();
    let fractions = [0.15, 0.35, 0.65, 0.85];
    let expected = fractions.map(|alpha| cache::uncached(|| sample(&store, &actor, alpha)));
    sample(&store, &actor, 0.05);
    sample(&store, &actor, 0.1);
    evaluation::frame_cache::take_index_lookups();
    for (alpha, layers) in fractions.into_iter().zip(expected) {
        assert_eq!(sample(&store, &actor, alpha), layers);
    }
    assert_eq!(evaluation::frame_cache::take_index_lookups(), 0);
}

#[test]
fn remote_animation_windows_expire_from_the_original_sample_and_respect_live_changes() {
    let (mut store, mut actors) = moving_fixture();
    let remote =
        |store: &ActorAnimationStore, actors: &HashMap<u64, TestActor>, distance, alpha| {
            let tracked = Snapshots(actors, 1);
            let mut frame =
                ActorRenderFrame::new(store, &tracked, [0.0; 2], [0.0, 0.0, distance], alpha);
            frame.sample_remote_players(&[1]);
            frame.layers_with_skin(1).unwrap().render[0].color[0]
        };
    for (distance, step) in [
        (8.0, 0.05),
        (20.0, 0.1),
        (40.0, 0.2),
        (60.0, 0.4),
        (90.0, 0.45),
    ] {
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
        let first = 0.05;
        assert_eq!(remote(&store, &actors, distance, first), first);
        assert_eq!(remote(&store, &actors, distance, first + step), first);
        let next = first + step * 2.0;
        let expected = if distance > 80.0 { first } else { next };
        assert_eq!(remote(&store, &actors, distance, next), expected);
        assert_eq!(remote(&store, &actors, distance, 0.025), 0.025);
        assert_eq!(remote(&store, &actors, distance, 1.0), 1.0);
    }
    assert_eq!(remote(&store, &actors, 90.0, 0.1), 0.1);
    actors.get_mut(&1).unwrap().status.overlay_alpha = 0.5;
    assert_eq!(remote(&store, &actors, 90.0, 0.2), 0.2);
    actors.get_mut(&1).unwrap().status.overlay_alpha = 0.0;
    store.advance_tick(&actors, None, None, true, false, |_| {
        ActorTickContext::default()
    });
    assert_eq!(remote(&store, &actors, 90.0, 0.3), 0.3);
    assert_eq!(remote(&store, &actors, 90.0, 0.4), 0.3);
    let changed = Snapshots(&actors, 2);
    let mut frame = ActorRenderFrame::new(&store, &changed, [0.0; 2], [0.0, 0.0, 90.0], 0.45);
    frame.sample_remote_players(&[1]);
    assert_eq!(frame.layers_with_skin(1).unwrap().render[0].color[0], 0.45);
    assert_eq!(sample(&store, &actors[&1], 0.5)[0].color[0], 0.5);
}

#[test]
fn a_turning_camera_resamples_only_remote_players_whose_layers_read_it() {
    let sample = |store: &ActorAnimationStore, actors: &HashMap<u64, TestActor>, camera, alpha| {
        let tracked = Snapshots(actors, 1);
        let (rotation, position) = camera;
        let mut frame = ActorRenderFrame::new(store, &tracked, rotation, position, alpha);
        frame.sample_remote_players(&[1]);
        let layers = frame.layers_with_skin(1).unwrap();
        layers.render[0].clone()
    };
    let still = ([0.0; 2], [0.0, 0.0, 60.0]);
    let moved = ([5.0, 30.0], [0.0, 0.0, 61.0]);
    for (query, reads_camera) in [
        ("query.frame_alpha", false),
        ("query.distance_from_camera", true),
    ] {
        let (mut store, actors) = moving_fixture_tinted_by(query);
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
        let first = sample(&store, &actors, still, 0.1);
        evaluation::take_expression_work();
        assert_eq!(sample(&store, &actors, still, 0.2), first);
        assert_eq!(evaluation::take_expression_work().iter().sum::<usize>(), 0);
        let turned = sample(&store, &actors, moved, 0.3);
        let work = evaluation::take_expression_work().iter().sum::<usize>();
        assert_eq!(work > 0, reads_camera, "{query}");
        assert_eq!(turned != first, reads_camera, "{query}");
        if reads_camera {
            let exact = cache::uncached(|| sample(&store, &actors, moved, 0.3));
            assert_eq!(turned, exact, "{query}");
        }
        assert_eq!(store.frame_fallbacks(), 0);
    }
}

/// Samples remote player 1 through a frame at `camera`, returning its first layer.
fn remote_layer(
    store: &ActorAnimationStore,
    actors: &HashMap<u64, TestActor>,
    (rotation, position): ([f32; 2], [f32; 3]),
    alpha: f32,
) -> RenderTextureLayer {
    let tracked = Snapshots(actors, 1);
    let mut frame = ActorRenderFrame::new(store, &tracked, rotation, position, alpha);
    frame.sample_remote_players(&[1]);
    frame.layers_with_skin(1).unwrap().render[0].clone()
}

/// Moves the frame-fraction tint to the next query slot so `query.distance_from_camera` can
/// take its ordered place.
fn camera_symbol_before_tint(compiled: &mut assets::CompiledEntityAssets) {
    let mut symbols = compiled.molang_symbols.to_vec();
    symbols[1].identifier = "query.distance_from_camera".into();
    symbols[2].identifier = "query.frame_alpha".into();
    compiled.molang_symbols = symbols.into();
    let mut ops = compiled.molang_ops.to_vec();
    ops[11] = MolangOp::LoadQuery(2);
    compiled.molang_ops = ops.into();
}

#[test]
fn an_unevaluated_camera_colour_keeps_remote_layers_while_turning() {
    let (mut store, actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        camera_symbol_before_tint(compiled);
        let mut expressions = compiled.molang_expressions.to_vec();
        let hurt = expressions.len() as u32;
        expressions.push(assets::CompiledMolangExpression {
            first_op: compiled.molang_ops.len() as u32,
            op_count: 1,
            max_stack: 1,
        });
        let mut ops = compiled.molang_ops.to_vec();
        ops.push(MolangOp::LoadQuery(1));
        compiled.molang_ops = ops.into();
        compiled.molang_expressions = expressions.into();
        compiled.render.layers[0].hurt_color = Some([hurt; 4]);
    });
    store.advance_tick(&actors, None, None, true, false, |_| {
        ActorTickContext::default()
    });
    let first = remote_layer(&store, &actors, ([0.0; 2], [0.0, 0.0, 60.0]), 0.1);
    evaluation::take_expression_work();
    let turned = remote_layer(&store, &actors, ([5.0, 30.0], [0.0, 0.0, 61.0]), 0.2);
    assert_eq!(evaluation::take_expression_work().iter().sum::<usize>(), 0);
    assert_eq!(turned, first);
    assert_eq!(store.frame_fallbacks(), 0);
}

#[test]
fn an_untaken_camera_branch_keeps_remote_layers_while_turning() {
    let (mut store, actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        camera_symbol_before_tint(compiled);
        let mut expressions = compiled.molang_expressions.to_vec();
        let colour = expressions.len() as u32;
        let program = [
            MolangOp::LoadQuery(2),
            MolangOp::Push(crate::test_support::scalar(0.9)),
            MolangOp::Less,
            MolangOp::JumpIfFalse(6),
            MolangOp::LoadQuery(2),
            MolangOp::Jump(7),
            MolangOp::LoadQuery(1),
        ];
        expressions.push(assets::CompiledMolangExpression {
            first_op: compiled.molang_ops.len() as u32,
            op_count: program.len() as u16,
            max_stack: 2,
        });
        let mut ops = compiled.molang_ops.to_vec();
        ops.extend(program);
        compiled.molang_ops = ops.into();
        compiled.molang_expressions = expressions.into();
        compiled.render.layers[0].color = Some([colour; 4]);
    });
    store.advance_tick(&actors, None, None, true, false, |_| {
        ActorTickContext::default()
    });
    let first = remote_layer(&store, &actors, ([0.0; 2], [0.0, 0.0, 60.0]), 0.1);
    evaluation::take_expression_work();
    let turned = remote_layer(&store, &actors, ([5.0, 30.0], [0.0, 0.0, 61.0]), 0.2);
    assert_eq!(evaluation::take_expression_work().iter().sum::<usize>(), 0);
    assert_eq!(turned, first);
    assert_eq!(store.frame_fallbacks(), 0);
}

#[test]
fn a_turn_after_a_reused_camera_pose_resamples_remote_bones() {
    let (mut store, actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        camera_symbol_before_tint(compiled);
        let mut ops = compiled.molang_ops.to_vec();
        ops[9] = MolangOp::LoadQuery(1);
        compiled.molang_ops = ops.into();
    });
    store.advance_tick(&actors, None, None, true, false, |_| {
        ActorTickContext::default()
    });
    let tick_camera = ([0.0; 2], [0.0; 3]);
    let turned_camera = ([5.0, 30.0], [0.0, 0.0, 61.0]);
    let first = remote_layer(&store, &actors, tick_camera, 0.0);
    let turned = remote_layer(&store, &actors, turned_camera, 0.1);
    let exact = cache::uncached(|| remote_layer(&store, &actors, turned_camera, 0.1));
    assert_ne!(exact.pose, first.pose);
    assert_eq!(turned, exact);
    assert_eq!(store.frame_fallbacks(), 0);
}

#[test]
fn remote_batch_keeps_local_riding_and_swinging_players_at_frame_rate() {
    for (local, riding, swinging) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let (mut store, actors) = moving_fixture();
        for tick in 0..3 {
            if swinging && tick == 0 {
                store.start_swing(1, 6, 6);
            }
            store.advance_tick(&actors, None, local.then_some(1), true, false, |_| {
                ActorTickContext {
                    is_local: local,
                    is_local_player: local,
                    is_riding: riding,
                    ..Default::default()
                }
            });
        }
        let tracked = Snapshots(&actors, 1);
        for alpha in [0.2, 0.25] {
            let mut frame =
                ActorRenderFrame::new(&store, &tracked, [0.0; 2], [0.0, 0.0, 90.0], alpha);
            frame.sample_remote_players(&[1]);
            assert_eq!(frame.layers_with_skin(1).unwrap().render[0].color[0], alpha);
        }
    }
}
