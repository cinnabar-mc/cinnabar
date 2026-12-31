use super::*;

mod combat;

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
fn unchanged_frame_inputs_run_no_layer_bytecode() {
    let (store, actor) = fixture();
    let first = sample(&store, &actor, 0.25);
    evaluation::take_expression_work();
    assert_eq!(sample(&store, &actor, 0.25), first);
    assert_eq!(evaluation::take_expression_work().iter().sum::<usize>(), 0);
}

/// The body, its equipment and its layers read one sample; none of them copies its poses.
#[test]
fn every_consumer_of_a_frame_shares_one_sample() {
    let (store, actor) = fixture();
    let actors = HashMap::from([(actor.runtime_id, actor)]);
    let frame = |alpha| ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], alpha);
    let mut first = frame(0.25);
    let body = first.layers_with_skin(1).unwrap();
    assert!(matches!(body.render, Cow::Owned(_)), "sampled this frame");
    let remaining = first.remaining_ops();
    for _ in 0..3 {
        assert!(std::ptr::eq(&*body, &*first.layers_with_skin(1).unwrap()));
    }
    assert_eq!(first.remaining_ops(), remaining);
    let mut replay = frame(0.25);
    replay.reserve_layers(1);
    let (again, allocations) = test_alloc::measure(|| replay.layers_with_skin(1).unwrap());
    assert_eq!(allocations, test_alloc::Allocations::default());
    assert!(std::ptr::eq(&*body, &*again));
    let mut later = frame(0.75);
    let later = later.layers_with_skin(1).unwrap();
    assert!(!std::ptr::eq(&*body, &*later));
    assert_ne!(later.render[1].color, body.render[1].color);
}

/// A crowd that only draws completed ticks shares its layers without an allocation per actor.
#[test]
fn completed_layers_are_shared_without_allocating() {
    let (store, _) = fixture();
    let rig = store.get(1).unwrap();
    let completed = ActorRenderLayers {
        render: Cow::Borrowed(rig.render),
        visibility: rig.visibility,
        skin: Cow::Borrowed(rig.skin_layers),
        held_item_scale: rig.held_item_scale,
        head_rotation: None,
    };
    let ((first, second), allocated) = test_alloc::measure(|| {
        let first = SharedRenderLayers::from(completed);
        let second = first.clone();
        (first, second)
    });
    assert_eq!(allocated, test_alloc::Allocations::default());
    assert!(!first.render.is_empty());
    assert!(std::ptr::eq(first.render.as_ptr(), second.render.as_ptr()));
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

/// A walking player tinted by a literal name query and the frame fraction.
fn literal_query_fixture() -> (ActorAnimationStore, HashMap<u64, TestActor>) {
    let (mut store, mut actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        compiled.molang_symbols[2].identifier = "query.is_name_any".into();
        let mut symbols = compiled.molang_symbols.to_vec();
        let literal = symbols.len() as u32;
        symbols.push(assets::MolangSymbol {
            kind: assets::MolangSymbolKind::String,
            identifier: "selected".into(),
        });
        compiled.molang_symbols = symbols.into();
        let mut ops = compiled.molang_ops.to_vec();
        let mut expressions = compiled.molang_expressions.to_vec();
        let tint = expressions.len() as u32;
        expressions.push(assets::CompiledMolangExpression {
            first_op: ops.len() as u32,
            op_count: 2,
            max_stack: 1,
        });
        ops.extend([
            MolangOp::PushString(literal),
            MolangOp::CallQuery(assets::MolangCall {
                symbol: 2,
                arguments: 1,
            }),
        ]);
        compiled.molang_ops = ops.into();
        compiled.molang_expressions = expressions.into();
        compiled.render.layers[0].color = Some([tint, 3, 3, 3]);
    });
    for step in 0..3 {
        let actor = actors.get_mut(&1).unwrap();
        actor.previous_position = actor.position;
        actor.position[0] += 0.2;
        store.advance_tick(&actors, None, None, true, step == 0, |_| Default::default());
    }
    (store, actors)
}

#[test]
fn a_changed_key_skips_validation_and_discards_the_previous_query_values() {
    let (store, actors) = literal_query_fixture();
    let state = store.rigs.values().next().unwrap();
    let frame = state.render_frame.as_ref().unwrap();
    let evaluator = Evaluator {
        assets: store.assets.as_deref().unwrap(),
        pack: false,
        layout: &store.layout,
        program: None,
        actor: &actors[&1],
        input: &frame.motion.input,
        context: &frame.motion.context,
        anim_tick: frame.motion.anim_tick,
        anim_time: None,
        swell_amount: None,
        frame: None,
        presentation_alpha: None,
        query_history: None,
        life_tick: frame.motion.life_tick,
        finished: (false, false),
        state_time: 0.0,
        rest_pivots: None,
        bones: &[],
        bone_names: &[],
        camera_read: None,
    };
    let mut sample = retained::Sample::new(&evaluator, state, frame);
    let mut probe = |skin, work_left| {
        let key = retained::Key::new(&evaluator, state, true, None, skin, false, None);
        let mut budget = EvalBudget {
            actor_left: 0,
            world_left: &mut 0,
            work_left,
            used: 0,
            stack: Default::default(),
            static_draw: None,
        };
        evaluation::take_query_work();
        let hit = sample
            .get(key, &evaluator, &frame.motion.variables, &mut budget)
            .is_some();
        if !hit {
            sample.store(
                ActorRenderLayers {
                    render: Cow::Borrowed(&[]),
                    visibility: state.visibility,
                    skin: Cow::Borrowed(&[]),
                    held_item_scale: None,
                    head_rotation: None,
                },
                false,
            );
        }
        (hit, evaluation::take_query_work(), budget.work_left)
    };
    // A change to skin sampling leaves all three query results identical.
    assert_eq!(probe(true, 8), (false, 3, 4));
    assert_eq!(probe(true, 8), (true, 3, 4));
    assert_eq!(probe(false, 8), (false, 0, 8));
    assert_eq!(probe(false, 8), (false, 3, 4));
    assert_eq!(probe(false, 8), (true, 3, 4));
    // The alpha read is still charged when the literal would crowd out the walk read.
    assert_eq!(probe(false, 3), (false, 1, 2));
    assert_eq!(probe(false, 8), (false, 3, 4));
}

/// A parameterized call must hit the whole-frame cache and invalidate on a live name change.
#[test]
fn retained_literal_queries_match_uncached_pose_bits() {
    let (store, mut actors) = literal_query_fixture();
    for (name, red) in [("other", 0.0), ("selected", 1.0), ("other", 0.0)] {
        actors.get_mut(&1).unwrap().metadata.insert(
            protocol_ids::ActorDataKey::Name.wire_value(),
            ActorMetadataValue::String(name.into()),
        );
        let frame = || ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.45);
        let expected = cache::uncached(|| frame().layers_with_skin(1).unwrap());
        let first = frame().layers_with_skin(1).unwrap();
        let hit = frame().layers_with_skin(1).unwrap();
        assert!(std::ptr::eq(&*first, &*hit));
        assert_eq!(hit.render[0].color[0], red);
        assert_eq!(hit.render, expected.render);
        for (a, b) in hit.render.iter().zip(expected.render.iter()) {
            for (a, b) in a
                .pose
                .iter()
                .chain(a.previous_pose.iter())
                .zip(b.pose.iter().chain(b.previous_pose.iter()))
            {
                assert_eq!(
                    a.translation_scale.map(f32::to_bits),
                    b.translation_scale.map(f32::to_bits)
                );
                assert_eq!(a.rotation.map(f32::to_bits), b.rotation.map(f32::to_bits));
                assert_eq!(
                    a.axis_scale.map(f32::to_bits),
                    b.axis_scale.map(f32::to_bits)
                );
            }
        }
    }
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
fn remote_pose_rates_follow_elapsed_time_even_inside_the_alpha_reuse_window() {
    // Keep a single snapshot so the tint identifies every sample independently of tick wakes.
    for (fps, display, distance, expected) in [
        (60, 60, 8.0, 60),
        (120, 120, 8.0, 120),
        (144, 144, 8.0, 144),
        (165, 165, 8.0, 165),
        (240, 240, 8.0, 240),
        (360, 360, 8.0, 360),
        (900, 0, 8.0, 240),
        (900, 30, 8.0, 120),
        (900, 75, 8.0, 150),
        (900, 144, 8.0, 240),
        (900, 240, 8.0, 240),
        (900, 360, 8.0, 240),
        (900, 360, 24.0, 240),
        (900, 360, 60.0, 60),
        (900, 360, 90.0, 30),
        // Looking straight at a distant player keeps the combat cadence beyond the near tier.
        (1_100, 75, -60.0, 240),
        (1_100, 240, -60.0, 240),
        (1_100, 360, -60.0, 240),
    ] {
        let (mut store, actors) = moving_fixture();
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
        let tracked = Snapshots(&actors, 1);
        let mut samples = 0;
        for index in 0..=fps {
            let alpha = (index + 1) as f32 / (fps + 2) as f32;
            let mut frame =
                ActorRenderFrame::new(&store, &tracked, [0.0; 2], [0.0, 0.0, distance], alpha);
            frame.set_animation_lod(AnimationLod {
                refresh: render_model::FrameRate::from_hz(display),
                ..AnimationLod::at_fps(u64::from(index), 1, fps)
            });
            frame.sample_remote_players(&[1]);
            let fresh = frame.layers_with_skin(1).unwrap().render[0].color[0] == alpha;
            assert_eq!(fresh, frame.animation_work().held == 0, "frame {index}");
            if index > 0 && fresh {
                samples += 1;
            }
        }
        assert_eq!(
            samples, expected,
            "{fps} FPS, {display} Hz, {distance} blocks"
        );
        assert_eq!(store.frame_fallbacks(), 0);
    }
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

#[test]
fn remote_worn_overrides_reuse_samples_unless_the_script_or_condition_reads_live_inputs() {
    use crate::test_support::{scalar, setup_program};
    use MolangOp::*;
    use assets::MolangSymbolKind::{Query, Variable};
    let constant = setup_program(
        &[(Variable, "variable.attack_time")],
        &[Push(scalar(0.0)), StoreVariable(0), Push(scalar(0.0))],
    );
    let live = setup_program(
        &[
            (Query, "query.frame_alpha"),
            (Variable, "variable.attack_time"),
        ],
        &[LoadQuery(0), StoreVariable(1), Push(scalar(0.0))],
    );
    for (program, live_condition, expected) in [
        (None, false, 0.1),
        (Some(constant.clone()), false, 0.1),
        (Some(constant), true, 0.2),
        (Some(live), false, 0.2),
    ] {
        let (mut store, actors) = moving_fixture();
        let mut compiled = crate::test_support::compiled_fixture();
        if live_condition {
            compiled.molang_symbols[1].identifier = "query.distance_from_camera".into();
            compiled.molang_ops[13] = LoadQuery(1);
            compiled.rig_bindings[0].item_condition = Some(3);
        }
        let mut pack = RuntimeEntityAssets::from_compiled(compiled).unwrap();
        pack.bind_parent_setup("minecraft:elytra", 0, program);
        store.set_pack(Some((Arc::new(pack), vec![])));
        store.insert(1, 0, &actors[&1]);
        let mut items = SlotItems::default();
        items.armor[1] = Some("minecraft:elytra".into());
        store.advance_tick(&actors, None, None, true, false, |_| ActorTickContext {
            slot_items: Some(Arc::new(items.clone())),
            ..Default::default()
        });
        let camera = ([0.0; 2], [0.0, 0.0, 90.0]);
        assert_eq!(remote_layer(&store, &actors, camera, 0.1).color[0], 0.1);
        assert_eq!(
            remote_layer(&store, &actors, camera, 0.2).color[0],
            expected
        );
    }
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
fn remote_batch_reuses_an_idle_players_spear_and_shield_pose() {
    let (mut store, actors) = moving_fixture();
    store.advance_tick(&actors, None, None, true, false, |_| ActorTickContext {
        main_hand: Some("minecraft:iron_spear".into()),
        main_hand_is_spear: true,
        off_hand: Some("minecraft:shield".into()),
        ..Default::default()
    });
    let camera = ([0.0; 2], [0.0, 0.0, 90.0]);
    let first = remote_layer(&store, &actors, camera, 0.2);
    assert_eq!(first.color[0], 0.2);
    assert_eq!(remote_layer(&store, &actors, camera, 0.25), first);
}

#[test]
fn urgent_remote_batches_hold_between_combat_samples_but_local_draws_stay_exact() {
    use protocol_ids::{ActorDataKey, ActorFlag};

    for action in [
        "local",
        "local player",
        "first person",
        "targeted",
        "swing",
        "hurt",
        "using item",
        "riding",
    ] {
        let (mut store, mut actors) = moving_fixture();
        let actor = actors.get_mut(&1).unwrap();
        match action {
            "swing" => store.start_swing(1, ACTOR_SWING_TICKS, ACTOR_SWING_TICKS),
            "hurt" => actor.status.hurt_time = 3,
            "using item" => {
                actor.metadata.insert(
                    ActorDataKey::Flags.wire_value(),
                    ActorMetadataValue::Flags(1 << ActorFlag::UsingItem.wire_value()),
                );
            }
            _ => {}
        }
        for _ in 0..3 {
            store.advance_tick(&actors, None, None, true, false, |_| ActorTickContext {
                is_local: action == "local",
                is_local_player: action == "local player",
                is_local_first_person: action == "first person",
                is_riding: action == "riding",
                ..Default::default()
            });
        }
        let tracked = Snapshots(&actors, 1);
        let camera = [0.0, 0.0, if action == "targeted" { -60.0 } else { 60.0 }];
        let local = matches!(action, "local" | "local player" | "first person");
        let frames = 900 / simulation_clock::TICKS_PER_SECOND;
        let mut last_alpha = None;
        let mut samples = 0;
        for index in 0..frames {
            let alpha = (index + 1) as f32 / (frames + 1) as f32;
            let mut frame = ActorRenderFrame::new(&store, &tracked, [0.0; 2], camera, alpha);
            frame.set_animation_lod(AnimationLod::at_fps(u64::from(index), 1, 900));
            frame.sample_remote_players(&[1]);
            let work = frame.animation_work();
            assert_eq!(work.high, usize::from(!local), "{action}");
            if work.held == 0 {
                last_alpha = Some(alpha);
                samples += 1;
            } else {
                assert!(!local, "{action}, frame {index}");
                assert_eq!(frame.remaining_ops(), MAX_MOLANG_OPS_PER_RENDER_FRAME);
            }
            assert_eq!(
                frame.layers_with_skin(1).unwrap().render[0].color[0],
                last_alpha.unwrap(),
                "{action}, frame {index}"
            );
        }
        if !local {
            assert!((12..=13).contains(&samples), "{action}: {samples} samples");
        }
    }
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

/// Position of the setup script [`setup_fixture`] adds.
const SETUP: usize = 5;

/// The moving player with a setup script storing query symbol `read` for the bone and tint.
fn setup_fixture(read: u32) -> (ActorAnimationStore, HashMap<u64, TestActor>) {
    moving_fixture_with("query.frame_alpha", |compiled| {
        let mut expressions = compiled.molang_expressions.to_vec();
        assert_eq!(expressions.len(), SETUP);
        expressions.push(assets::CompiledMolangExpression {
            first_op: compiled.molang_ops.len() as u32,
            op_count: 3,
            max_stack: 1,
        });
        let mut ops = compiled.molang_ops.to_vec();
        ops.extend([
            MolangOp::LoadQuery(read),
            MolangOp::StoreVariable(5),
            MolangOp::Push(crate::test_support::scalar(0.0)),
        ]);
        compiled.molang_ops = ops.into();
        compiled.molang_expressions = expressions.into();
        compiled.rig_bindings[0].pre_animation = Some(SETUP as u32);
        compiled.animation_keyframes[0].expressions = [Some(2), Some(4), None];
        compiled.render.layers[0].color = Some([2, 3, 3, 3]);
    })
}

/// Walks the player `step` blocks and completes the tick.
fn walk(store: &mut ActorAnimationStore, actors: &mut HashMap<u64, TestActor>, step: f32) {
    let actor = actors.get_mut(&1).unwrap();
    actor.previous_position = actor.position;
    actor.position[0] += step;
    store.advance_tick(actors, None, None, true, false, |_| {
        ActorTickContext::default()
    });
}

/// A stride moves with every fraction, so recording what the script read could never pay off.
#[test]
fn a_walking_setup_script_is_never_recorded_and_matches_an_uncached_sample() {
    let (mut store, mut actors) = setup_fixture(4);
    for tick in 0..9 {
        if tick % 4 == 3 {
            store.start_swing(1, 6, 6);
        }
        walk(&mut store, &mut actors, 0.1 + tick as f32 * 0.01);
        if tick < 2 {
            continue;
        }
        let authored = authored_state(&store);
        evaluation::frame_cache::take_recorded();
        let mut strides = Vec::new();
        for alpha in [0.2, 0.4, 0.6, 0.8] {
            let cached = sample(&store, &actors[&1], alpha);
            assert_eq!(
                evaluation::frame_cache::take_recorded(),
                0,
                "tick {tick}, fraction {alpha}"
            );
            assert_eq!(
                cached,
                cache::uncached(|| sample(&store, &actors[&1], alpha)),
                "tick {tick}, fraction {alpha}"
            );
            strides.push(cached[0].color[0]);
        }
        assert!(
            strides.windows(2).all(|pair| pair[0] < pair[1]),
            "the stride stays smooth between ticks: {strides:?}"
        );
        assert_eq!(authored_state(&store), authored);
    }
    assert_eq!(store.frame_fallbacks(), 0);
}

/// Standing still leaves the stride alone, so the script's recorded result replays all tick.
#[test]
fn a_still_setup_script_replays_its_recorded_result() {
    let (mut store, mut actors) = setup_fixture(4);
    for _ in 0..3 {
        walk(&mut store, &mut actors, 0.0);
    }
    sample(&store, &actors[&1], 0.2);
    evaluation::frame_cache::take_recorded();
    evaluation::take_expression_work();
    for alpha in [0.4, 0.6, 0.8] {
        let cached = sample(&store, &actors[&1], alpha);
        let work = evaluation::take_expression_work();
        assert_eq!(work.get(SETUP).copied().unwrap_or(0), 0);
        assert_eq!(evaluation::frame_cache::take_recorded(), 0);
        assert_eq!(
            cached,
            cache::uncached(|| sample(&store, &actors[&1], alpha))
        );
        evaluation::take_expression_work();
    }
}

/// Stock players' setup reads a clock that advances even for a player standing still.
#[test]
fn a_clock_reading_setup_script_is_never_recorded() {
    let (mut store, mut actors) = setup_fixture(1);
    for _ in 0..3 {
        walk(&mut store, &mut actors, 0.0);
    }
    evaluation::frame_cache::take_recorded();
    for alpha in [0.2, 0.4, 0.6] {
        let cached = sample(&store, &actors[&1], alpha);
        assert_eq!(evaluation::frame_cache::take_recorded(), 0);
        assert_eq!(cached[0].color[0], alpha);
        assert_eq!(
            cached,
            cache::uncached(|| sample(&store, &actors[&1], alpha))
        );
    }
}

/// Frames of a tick run the same expressions in the same order, so none is searched for again.
#[test]
fn a_repeated_expression_order_is_never_searched() {
    let (mut store, mut actors) = setup_fixture(4);
    for tick in 0..4 {
        walk(&mut store, &mut actors, 0.1 + tick as f32 * 0.01);
    }
    for alpha in [0.2, 0.3] {
        sample(&store, &actors[&1], alpha);
    }
    evaluation::frame_cache::take_searches();
    for alpha in [0.4, 0.6, 0.8] {
        sample(&store, &actors[&1], alpha);
        assert_eq!(evaluation::frame_cache::take_searches(), 0);
    }
}

#[test]
fn idle_layers_share_one_pose_across_fractions_and_due_snapshot_frames() {
    let (mut store, mut actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        compiled.render.layers[0].color = Some([1; 4]);
        compiled.render.layers[0].hurt_color = Some([2; 4]);
    });
    for _ in 0..8 {
        walk(&mut store, &mut actors, 0.0);
    }
    let camera = [3.0, 0.0, -5.0];
    let sample = |alpha| {
        ActorRenderFrame::new(&store, &actors, [0.0; 2], camera, alpha)
            .layers_with_skin(1)
            .unwrap()
    };
    let first = sample(0.05);
    assert!(matches!(first.render, Cow::Owned(_)));
    for index in 1..=11 {
        let alpha = index as f32 / 12.0;
        let hit = sample(alpha);
        assert!(std::ptr::eq(&*first, &*hit));
        assert_eq!(hit.render, cache::uncached(|| sample(alpha)).render);
    }
    let snapshots = [Snapshots(&actors, 7), Snapshots(&actors, 8)];
    let due = |snapshot: usize, index, alpha| {
        let mut frame =
            ActorRenderFrame::new(&store, &snapshots[snapshot], [0.0; 2], camera, alpha);
        frame.set_animation_lod(AnimationLod::at_fps(index, 1, 120));
        frame.sample_remote_players(&[1]);
        assert_eq!(frame.animation_work().high, 1);
        assert_eq!(frame.animation_work().held, 0);
        frame.layers_with_skin(1).unwrap()
    };
    let baseline = due(0, 1, 0.1);
    evaluation::take_query_work();
    let hit = due(0, 2, 0.8);
    assert_eq!(evaluation::take_query_work(), 0);
    assert!(std::ptr::eq(&*baseline, &*hit));
    let mut turned =
        ActorRenderFrame::new(&store, &snapshots[0], [8.0, 30.0], [4.0, 0.0, -5.0], 0.85);
    turned.set_animation_lod(AnimationLod::at_fps(3, 1, 120));
    turned.sample_remote_players(&[1]);
    let turned = turned.layers_with_skin(1).unwrap();
    assert!(std::ptr::eq(&*hit, &*turned));
    let fresh = cache::uncached(|| {
        ActorRenderFrame::new(&store, &snapshots[0], [8.0, 30.0], [4.0, 0.0, -5.0], 0.85)
            .layers_with_skin(1)
            .unwrap()
    });
    assert_eq!(turned.render, fresh.render);
    assert_eq!(turned.visibility, fresh.visibility);
    assert_eq!(turned.held_item_scale, fresh.held_item_scale);
    let miss = due(1, 4, 0.8);
    assert!(!std::ptr::eq(&*hit, &*miss));
    assert_eq!(miss.render, baseline.render);
}

#[test]
fn lifetime_queries_invalidate_stationary_layers_between_ticks() {
    let (mut store, mut actors) = moving_fixture_with("query.frame_alpha", |compiled| {
        compiled.molang_symbols[2].identifier = "query.life_time".into();
        compiled.molang_ops[11] = MolangOp::LoadQuery(2);
    });
    for _ in 0..3 {
        walk(&mut store, &mut actors, 0.0);
    }
    let mut previous = None;
    for alpha in [0.1, 0.5, 0.9, 0.1] {
        let sampled = sample(&store, &actors[&1], alpha);
        assert_eq!(
            sampled,
            cache::uncached(|| sample(&store, &actors[&1], alpha))
        );
        assert_ne!(previous, Some(sampled[0].color));
        previous = Some(sampled[0].color);
    }
}

/// A changing tint invalidates one layer while its output buffers remain reusable.
#[test]
fn warmed_changing_frame_tints_reuse_layer_storage() {
    let (store, actor) = fixture();
    let actors = HashMap::from([(actor.runtime_id, actor)]);
    let mut storage = Vec::new();
    for index in 1..=24 {
        let alpha = index as f32 / 32.0;
        let (layers, allocated) = test_alloc::measure(|| {
            ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], alpha)
                .into_layers_reusing(1, false, false, &mut storage)
                .unwrap()
        });
        assert_eq!(layers.render[1].color, [alpha; 4]);
        if index > 4 {
            assert_eq!(
                allocated,
                test_alloc::Allocations::default(),
                "frame {index}"
            );
        }
        storage = layers.render.into_owned();
    }
    assert_eq!(store.frame_fallbacks(), 0);
}
