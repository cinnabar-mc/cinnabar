use super::tests::owner_rig;
use super::*;
use assets::*;

/// Compiles incremental scripts and clocks, optionally selecting another geometry or failing its clock.
fn fixture(multiple_geometry: bool, fail_selected: bool) -> Arc<RuntimeEntityAssets> {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.molang_symbols[1].identifier = "query.anim_time".into();
    let mut ops = compiled.molang_ops.into_vec();
    let mut expressions = compiled.molang_expressions.into_vec();
    let script = expressions.len() as u32;
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: 5,
        max_stack: 2,
    });
    ops.extend([
        MolangOp::LoadVariable(7),
        MolangOp::Push(EntityGeometryScalar::new(1.0).unwrap()),
        MolangOp::Add,
        MolangOp::StoreVariable(7),
        MolangOp::Push(EntityGeometryScalar::new(0.0).unwrap()),
    ]);
    compiled.rig_bindings[0].pre_animation = Some(script);
    let clock = expressions.len() as u32;
    let clock_ops = if fail_selected {
        let mut ops = vec![MolangOp::LoadQuery(2)];
        for _ in 0..7 {
            ops.extend([
                MolangOp::Push(EntityGeometryScalar::new(1_000_000.0).unwrap()),
                MolangOp::Multiply,
            ]);
        }
        ops
    } else {
        vec![
            MolangOp::LoadQuery(1),
            MolangOp::Push(EntityGeometryScalar::new(0.25).unwrap()),
            MolangOp::Add,
        ]
    };
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: clock_ops.len() as u16,
        max_stack: 2,
    });
    ops.extend(clock_ops);
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    compiled.animation_clips[0].anim_time_update = Some(clock);
    compiled.animation_clips[0].length_seconds = EntityGeometryScalar::new(100.0).unwrap();
    if multiple_geometry {
        add_pulling_geometry(&mut compiled);
    }
    Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap())
}

/// Selects a second rig geometry when the owner draws the bow.
fn add_pulling_geometry(compiled: &mut CompiledEntityAssets) {
    let mut ops = std::mem::take(&mut compiled.molang_ops).into_vec();
    let mut expressions = std::mem::take(&mut compiled.molang_expressions).into_vec();
    let condition = expressions.len() as u32;
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: 2,
        max_stack: 1,
    });
    ops.extend([MolangOp::LoadQuery(2), MolangOp::Truthy]);
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    let mut geometries = std::mem::take(&mut compiled.geometries).into_vec();
    let mut selected = geometries[0].clone();
    selected.identifier = "geometry.preview".into();
    geometries.push(selected);
    compiled.geometries = geometries.into();
    let mut symbols = std::mem::take(&mut compiled.symbols).into_vec();
    symbols.insert(
        1,
        EntityAssetSymbol {
            mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
            kind: EntityAssetKind::Geometry,
            identifier: "geometry.preview".into(),
            source_index: 2,
            dependencies: Box::new([]),
        },
    );
    compiled.symbols = symbols.into();
    compiled.rig_bindings[0].entity_symbol += 1;
    *compiled.rig_bindings[0].render_controller.as_mut().unwrap() += 1;
    compiled.animation_clips[0].symbol += 1;
    let mut animations = std::mem::take(&mut compiled.rig_animations).into_vec();
    animations.push(animations[0]);
    compiled.rig_animations = animations.into();
    let mut bindings = std::mem::take(&mut compiled.rig_geometries).into_vec();
    bindings.push(EntityRigGeometryBinding {
        geometry: 1,
        condition: Some(condition),
        first_animation: 1,
        ..bindings[0]
    });
    compiled.rig_geometries = bindings.into();
    compiled.rig_bindings[0].geometry_count = 2;
    compiled.animation_clips[0].geometry = None;
}

/// Reads the retained script counter and clip clock directly, before any further evaluation.
fn dynamic_state(runtime: &AttachablesRuntime) -> (f32, f32) {
    let rig = &runtime.states.values().next().unwrap().rig;
    (
        rig.variables
            .get(
                runtime
                    .layout
                    .named_slot(&runtime.assets, "variable.counter"),
            )
            .unwrap_or(0.0),
        rig.clips
            .clocks
            .values()
            .next()
            .map_or(0.0, |clock| clock.time),
    )
}

#[test]
fn attachable_preview_commits_reused_scripts_and_clocks_once() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(fixture(false, false));
    runtime.begin_preview();
    let result = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput::default(),
        )
        .unwrap();
    assert_eq!(result.pose[0].translation_scale[1], 1.0);
    assert_eq!(dynamic_state(&runtime), (0.0, 0.0));
    assert_eq!(runtime.commits, 0);
    runtime.end_preview();
    runtime.finish_preview(true);
    assert_eq!(dynamic_state(&runtime), (1.0, 0.25));
    assert_eq!(runtime.commits, 1);
    runtime.finish_preview(true);
    assert_eq!(runtime.commits, 1);
}

#[test]
fn attachable_preview_changed_source_evaluates_original_committed_scripts_and_clocks() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(fixture(false, false));
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput::default(),
        )
        .unwrap();
    runtime.begin_preview();
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput::default(),
        )
        .unwrap();
    assert_eq!(dynamic_state(&runtime), (1.0, 0.25));
    runtime.end_preview();
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput {
                frame_alpha: 0.5,
                ..Default::default()
            },
        )
        .unwrap();
    runtime.finish_preview(false);
    assert_eq!(dynamic_state(&runtime), (2.0, 0.5));
    assert_eq!(runtime.commits, 2);
}

/// Captures geometry-owned buffers and every selector flag to detect copying or incomplete rollback.
fn geometry_state(
    runtime: &AttachablesRuntime,
) -> (usize, [usize; 7], [bool; 5], EntityRigId, String) {
    let rig = &runtime.states.values().next().unwrap().rig;
    (
        rig.geometry_binding,
        [
            rig.bones.as_ptr() as usize,
            rig.bone_names.as_ptr() as usize,
            rig.controllers.as_ptr() as usize,
            rig.previous.as_ptr() as usize,
            rig.rest.as_ptr() as usize,
            rig.current.as_ptr() as usize,
            rig.ui_pose
                .as_ref()
                .map_or(0, |pose| pose.as_ptr() as usize),
        ],
        [
            rig.may_sample_camera,
            rig.samples_swing_poses,
            rig.samples_render_frames,
            rig.reset_pending,
            rig.rest_reset_pending,
        ],
        rig.rig,
        format!("{:?}", rig.ui_animation),
    )
}

/// Seeds independent UI state so geometry rollback also proves that component is preserved.
fn seed_ui(runtime: &mut AttachablesRuntime, owner: &TestActor) {
    let state = &mut runtime.states.values_mut().next().unwrap().rig;
    let mut world_left = MAX_MOLANG_OPS_PER_ACTOR_TICK;
    let mut budget = EvalBudget {
        actor_left: MAX_MOLANG_OPS_PER_ACTOR_TICK,
        world_left: &mut world_left,
        work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
        used: 0,
        stack: Default::default(),
        static_draw: None,
    };
    let tick = state.completed_tick;
    hud::evaluate(
        &runtime.assets,
        &runtime.layout,
        state,
        None,
        owner,
        &ActorTickContext::default(),
        tick,
        &mut budget,
        false,
        hud::Output::Menu(&mut None),
    );
}

#[test]
fn attachable_preview_geometry_discard_restores_owned_buffers_and_reuse_commits_selected_geometry()
{
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(fixture(true, false));
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput::default(),
        )
        .unwrap();
    seed_ui(&mut runtime, &owner);
    let before = geometry_state(&runtime);
    runtime.begin_preview();
    let selected = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput {
                animation_frame: 1,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(selected.geometry, 1);
    assert_eq!(dynamic_state(&runtime), (1.0, 0.25));
    runtime.end_preview();
    runtime.finish_preview(false);
    assert_eq!(
        geometry_state(&runtime),
        before,
        "rollback restores buffers without cloning them"
    );
    assert_eq!(dynamic_state(&runtime), (1.0, 0.25));
    runtime.begin_preview();
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput {
                animation_frame: 1,
                ..Default::default()
            },
        )
        .unwrap();
    runtime.end_preview();
    runtime.finish_preview(true);
    assert_eq!(
        runtime.states.values().next().unwrap().rig.geometry_binding,
        1
    );
    assert_eq!(runtime.commits, 2);
    assert!(runtime.states.values().next().unwrap().preview.is_none());
}

#[test]
fn attachable_preview_rejected_evaluation_restores_geometry_and_committed_dynamic_state() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(fixture(true, true));
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput::default(),
        )
        .unwrap();
    seed_ui(&mut runtime, &owner);
    let before = geometry_state(&runtime);
    let dynamic = dynamic_state(&runtime);
    runtime.begin_preview();
    assert!(
        runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &owner_rig(),
                AttachableAnimationInput {
                    animation_frame: 1,
                    ..Default::default()
                }
            )
            .is_none()
    );
    runtime.end_preview();
    runtime.finish_preview(true);
    assert_eq!(geometry_state(&runtime), before);
    assert_eq!(dynamic_state(&runtime), dynamic);
    assert_eq!(runtime.commits, 1);
}

#[test]
fn attachable_preview_missing_render_returns_no_draw_and_commits_authored_state_once() {
    let mut compiled = crate::test_support::compiled_fixture();
    let mut expressions = compiled.molang_expressions.into_vec();
    let mut ops = compiled.molang_ops.into_vec();
    let condition = expressions.len() as u32;
    let condition_ops = vec![
        MolangOp::LoadQuery(2),
        MolangOp::JumpIfFalse(9),
        MolangOp::Push(EntityGeometryScalar::new(MAX_MOLANG_LOOP_ITERATIONS as f32).unwrap()),
        MolangOp::LoopStart(9),
        MolangOp::Push(EntityGeometryScalar::new(0.0).unwrap()),
        MolangOp::Pop,
        MolangOp::Push(EntityGeometryScalar::new(0.0).unwrap()),
        MolangOp::Pop,
        MolangOp::LoopNext(4),
        MolangOp::Push(EntityGeometryScalar::new(1.0).unwrap()),
    ];
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: condition_ops.len().try_into().unwrap(),
        max_stack: 1,
    });
    ops.extend(condition_ops);
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    compiled.render.layers[0].condition = Some(condition);
    let mut runtime = AttachablesRuntime::new(Arc::new(
        RuntimeEntityAssets::from_compiled(compiled).unwrap(),
    ));
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    runtime.begin_preview();
    assert!(
        runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &owner_rig(),
                AttachableAnimationInput {
                    animation_frame: 1,
                    ..Default::default()
                },
            )
            .is_none()
    );
    runtime.end_preview();
    runtime.finish_preview(true);
    assert_eq!(
        runtime.commits, 0,
        "an initial budget failure must roll back"
    );
    assert!(!runtime.states.values().next().unwrap().rig.initialized);
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput::default(),
        )
        .unwrap();
    assert!(
        !runtime
            .states
            .values()
            .next()
            .unwrap()
            .rig
            .render
            .is_empty()
    );
    let input = AttachableAnimationInput {
        animation_frame: 1,
        ..Default::default()
    };
    runtime.begin_preview();
    assert!(
        runtime
            .evaluate("minecraft:test_item", &owner, &owner_rig(), input)
            .is_none()
    );
    runtime.end_preview();
    runtime.finish_preview(false);
    assert_eq!(runtime.commits, 1, "rejected readiness remains uncommitted");
    assert!(
        runtime
            .evaluate("minecraft:test_item", &owner, &owner_rig(), input)
            .is_none(),
        "render-budget exhaustion must not return an earlier layer as the current draw"
    );
    assert_eq!(
        runtime.commits, 2,
        "the normal authored evaluation still commits once"
    );
}

#[test]
fn complete_static_attachable_draws_reuse_their_committed_pose() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.rig_geometries[0].animation_count = 0;
    compiled.rig_animations = Box::new([]);
    compiled.rig_bindings[0].initialize = None;
    compiled.rig_bindings[0].pre_animation = None;
    let mut runtime = AttachablesRuntime::new(Arc::new(
        RuntimeEntityAssets::from_compiled(compiled).unwrap(),
    ));
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let rig = owner_rig();
    let pose = runtime
        .evaluate("minecraft:test_item", &owner, &rig, Default::default())
        .unwrap()
        .pose
        .as_ptr();
    assert!(
        runtime
            .states
            .values()
            .next()
            .unwrap()
            .static_draw
            .is_some()
    );
    let next = ActorRigSnapshot {
        completed_tick: rig.completed_tick + 1,
        ..rig
    };
    assert_eq!(
        runtime
            .evaluate("minecraft:test_item", &owner, &next, Default::default(),)
            .unwrap()
            .pose
            .as_ptr(),
        pose
    );
    assert_eq!(
        runtime.states.values().next().unwrap().rig.completed_tick,
        next.completed_tick
    );
}

/// Static reuse may not hide the owner's damage from a constant `is_hurt_color`.
#[test]
fn static_attachable_draws_follow_the_owners_damage_state() {
    const HURT: [f32; 4] = [0.75, 0.0, 0.0, 0.5];
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.rig_geometries[0].animation_count = 0;
    compiled.rig_animations = Box::new([]);
    compiled.rig_bindings[0].initialize = None;
    compiled.rig_bindings[0].pre_animation = None;
    let first = compiled.molang_expressions.len() as u32;
    let mut ops = compiled.molang_ops.into_vec();
    let mut expressions = compiled.molang_expressions.into_vec();
    for value in [HURT[0], HURT[1], HURT[3]] {
        expressions.push(CompiledMolangExpression {
            first_op: ops.len() as u32,
            op_count: 1,
            max_stack: 1,
        });
        ops.push(MolangOp::Push(EntityGeometryScalar::new(value).unwrap()));
    }
    compiled.molang_ops = ops.into();
    compiled.molang_expressions = expressions.into();
    compiled.render.layers[0].hurt_color = Some([first, first + 1, first + 1, first + 2]);
    let mut runtime = AttachablesRuntime::new(Arc::new(
        RuntimeEntityAssets::from_compiled(compiled).unwrap(),
    ));
    let mut owner = crate::tests::actor_with_metadata(HashMap::new());
    let rig = owner_rig();
    let mut overlay = |owner: &TestActor| {
        runtime
            .evaluate("minecraft:test_item", owner, &rig, Default::default())
            .unwrap()
            .render[0]
            .overlay
    };

    assert_eq!(overlay(&owner), [0.0; 4]);
    owner.status.overlay_alpha = 0.6;
    assert_eq!(overlay(&owner), HURT);
    owner.status.overlay_alpha = 0.0;
    assert_eq!(overlay(&owner), [0.0; 4]);
}

/// Compares the committed draw with an independent runtime forced through the VM every time.
fn check_draw(
    cached: &mut AttachablesRuntime,
    reference: &mut AttachablesRuntime,
    rig: &ActorRigSnapshot<'_>,
    input: AttachableAnimationInput<'_>,
    commits: u64,
) -> (u32, [f32; 4]) {
    let actor = crate::tests::actor_with_metadata(HashMap::new());
    for state in reference.states.values_mut() {
        state.static_draw = None;
    }
    let expected = reference
        .evaluate("minecraft:test_item", &actor, rig, input)
        .unwrap();
    let actual = cached
        .evaluate("minecraft:test_item", &actor, rig, input)
        .unwrap();
    assert_eq!(actual.geometry, expected.geometry);
    assert_eq!(actual.pose, expected.pose);
    assert_eq!(actual.render, expected.render);
    assert_eq!(actual.visibility, expected.visibility);
    assert_eq!(actual.scale, expected.scale);
    assert_eq!(actual.axis_scale, expected.axis_scale);
    let result = (actual.geometry, actual.pose[0].translation_scale);
    assert_eq!(cached.commits, commits);
    result
}

/// Poses the item from a custom variable assigned by the supplied script.
fn scripted_item(script: &[MolangOp]) -> CompiledEntityAssets {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.molang_symbols[6].identifier = "context.item_slot".into();
    compiled.molang_symbols[7].identifier = "variable.main_hand".into();
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols.push(MolangSymbol {
        kind: MolangSymbolKind::String,
        identifier: "main_hand".into(),
    });
    compiled.molang_symbols = symbols.into();
    let mut ops = compiled.molang_ops.into_vec();
    let mut expressions = compiled.molang_expressions.into_vec();
    compiled.rig_bindings[0].pre_animation = Some(expressions.len() as u32);
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: script.len() as u16,
        max_stack: molang_program_stack(script).unwrap(),
    });
    compiled.molang_expressions = expressions.into();
    ops.extend_from_slice(script);
    compiled.molang_ops = ops.into();
    compiled
}

/// Both runtimes retain script state, even across a geometry change.
fn pair(compiled: CompiledEntityAssets) -> (AttachablesRuntime, AttachablesRuntime) {
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    (
        AttachablesRuntime::new(Arc::clone(&assets)),
        AttachablesRuntime::new(assets),
    )
}

#[test]
fn converter_slot_assignments_override_inherited_values_before_reuse() {
    let compiled = scripted_item(&[
        MolangOp::LoadVariable(6),
        MolangOp::PushString(8),
        MolangOp::Equal,
        MolangOp::StoreVariable(7),
        MolangOp::Push(crate::test_support::scalar(0.0)),
    ]);
    let (mut cached, mut reference) = pair(compiled);
    for (off_hand, commits) in [(false, 1), (true, 2), (false, 2)] {
        for value in [3.0, 4.0] {
            let input = AttachableAnimationInput {
                off_hand,
                owner_variables: &[("variable.main_hand", value)],
                ..Default::default()
            };
            let (_, pose) = check_draw(&mut cached, &mut reference, &owner_rig(), input, commits);
            assert_eq!(pose[1], f32::from(!off_hand));
        }
    }
}

#[test]
fn worn_armor_reuses_swing_frames_unless_its_script_reads_attack_time() {
    let mut rig = owner_rig();
    rig.item_animation[1].attack_time = 0.5;
    for reads_swing in [false, true] {
        let mut compiled = scripted_item(&[
            MolangOp::LoadVariable(if reads_swing { 6 } else { 5 }),
            MolangOp::StoreVariable(7),
            MolangOp::Push(crate::test_support::scalar(0.0)),
        ]);
        compiled.molang_symbols[6].identifier = "variable.attack_time".into();
        let (mut cached, mut reference) = pair(compiled);
        for (frame_alpha, commits) in [(0.0, 1), (0.5, 2), (1.0, 3), (1.0, 3)] {
            let input = AttachableAnimationInput {
                worn: true,
                worn_slot: 1,
                frame_alpha,
                ..Default::default()
            };
            let (_, pose) = check_draw(
                &mut cached,
                &mut reference,
                &rig,
                input,
                if reads_swing { commits } else { 1 },
            );
            assert_eq!(pose[1], if reads_swing { frame_alpha * 0.5 } else { 0.0 });
        }
    }
}

#[test]
fn attack_time_reuses_only_the_exact_interpolated_swing() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.rig_bindings[0].pre_animation = None;
    compiled.molang_symbols[7].identifier = "variable.attack_time".into();
    let (mut cached, mut reference) = pair(compiled);
    let mut rig = owner_rig();
    rig.item_animation[0].attack_time = 0.75;
    rig.item_animation[1].attack_time = 0.0;
    for (frame_alpha, local, commits, expected) in [
        (0.0, None, 1, 0.75),
        (0.5, None, 2, 0.875),
        (0.5, None, 2, 0.875),
        (0.5, Some(0.25), 3, 0.8125),
        (1.0, Some(0.25), 3, 0.8125),
    ] {
        rig.java.local_swing_alpha = local;
        let input = AttachableAnimationInput {
            frame_alpha,
            ..Default::default()
        };
        let (_, pose) = check_draw(&mut cached, &mut reference, &rig, input, commits);
        assert_eq!(pose[1], expected);
    }
}

#[test]
fn owner_copy_replaces_an_initialize_only_variable_on_later_draws() {
    let mut compiled = scripted_item(&[
        MolangOp::Push(crate::test_support::scalar(1.0)),
        MolangOp::StoreVariable(7),
        MolangOp::Push(crate::test_support::scalar(0.0)),
    ]);
    compiled.rig_bindings[0].initialize = compiled.rig_bindings[0].pre_animation.take();
    let (mut cached, mut reference) = pair(compiled);
    let assets = Arc::clone(&cached.assets);
    let layout = VariableLayout::new(&assets);
    let mut values = layout.fresh(1);
    for (value, commits) in [(None, 1), (None, 2), (Some(0.5), 3), (Some(0.0), 4)] {
        if let Some(value) = value {
            values.set(layout.named_slot(&assets, "variable.main_hand"), value);
        }
        let rig = ActorRigSnapshot {
            animation_variables: ActorAnimationVariables::new(Some(&assets), &values, 20, 0),
            ..owner_rig()
        };
        let (_, pose) = check_draw(
            &mut cached,
            &mut reference,
            &rig,
            Default::default(),
            commits,
        );
        assert_eq!(pose[1], value.unwrap_or(1.0));
    }
}

#[test]
fn skipped_preparation_cannot_hide_a_changed_owner_value() {
    let compiled = scripted_item(&[
        MolangOp::LoadVariable(5),
        MolangOp::JumpIfFalse(4),
        MolangOp::Push(crate::test_support::scalar(1.0)),
        MolangOp::StoreVariable(7),
        MolangOp::Push(crate::test_support::scalar(0.0)),
    ]);
    let (mut cached, mut reference) = pair(compiled);
    for (value, commits) in [(0.25, 1), (0.5, 2)] {
        let input = AttachableAnimationInput {
            owner_variables: &[("variable.main_hand", value)],
            ..Default::default()
        };
        let (_, pose) = check_draw(&mut cached, &mut reference, &owner_rig(), input, commits);
        assert_eq!(pose[1], value);
    }
}

#[test]
fn geometry_conditions_observe_the_previous_draw_before_preparation() {
    let mut compiled = scripted_item(&[
        MolangOp::Push(crate::test_support::scalar(1.0)),
        MolangOp::StoreVariable(7),
        MolangOp::Push(crate::test_support::scalar(0.0)),
    ]);
    add_pulling_geometry(&mut compiled);
    let condition = compiled.rig_geometries[1].condition.unwrap() as usize;
    let first = compiled.molang_expressions[condition].first_op as usize;
    compiled.molang_ops[first] = MolangOp::LoadVariable(7);
    let (mut cached, mut reference) = pair(compiled);
    for (geometry, commits) in [(0, 1), (1, 2)] {
        let (selected, _) = check_draw(
            &mut cached,
            &mut reference,
            &owner_rig(),
            Default::default(),
            commits,
        );
        assert_eq!(selected, geometry);
    }
}

#[test]
fn bow_geometry_reuses_steady_draws_and_reselects_on_frame_changes() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.rig_bindings[0].pre_animation = None;
    compiled.animation_keyframes[0].expressions = [None, Some(3), None];
    add_pulling_geometry(&mut compiled);
    let (mut cached, mut reference) = pair(compiled);
    for (frame, commits) in [(0, 1), (0, 1), (1, 2), (1, 2), (2, 3), (0, 4), (0, 4)] {
        let input = AttachableAnimationInput {
            animation_frame: frame,
            ..Default::default()
        };
        let (geometry, pose) =
            check_draw(&mut cached, &mut reference, &owner_rig(), input, commits);
        assert_eq!(geometry, u32::from(frame > 0));
        assert_eq!(pose[1], frame as f32);
    }
}
