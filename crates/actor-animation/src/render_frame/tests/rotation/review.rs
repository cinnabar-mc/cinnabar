use super::*;
use protocol_ids::ActorFlag;

mod cache;
mod selected_geometry;
use assets::{
    CompiledEntityAssets, EntityAssetKind, EntityAssetSymbol, MolangSymbol, MolangSymbolKind,
};

/// Adds a query or variable to this fixture's sorted symbol table and shifts existing reads.
fn symbol(compiled: &mut CompiledEntityAssets, kind: MolangSymbolKind, name: &str) -> u32 {
    let mut symbols = compiled.molang_symbols.to_vec();
    let index = symbols
        .partition_point(|symbol| (symbol.kind, symbol.identifier.as_ref()) < (kind, name))
        as u32;
    symbols.insert(
        index as usize,
        MolangSymbol {
            kind,
            identifier: name.into(),
        },
    );
    compiled.molang_symbols = symbols.into();
    for op in &mut compiled.molang_ops {
        let slot = match op {
            MolangOp::LoadQuery(slot)
            | MolangOp::LoadVariable(slot)
            | MolangOp::StoreVariable(slot) => slot,
            MolangOp::CallQuery(call) => &mut call.symbol,
            _ => continue,
        };
        if *slot >= index {
            *slot += 1;
        }
    }
    index
}

/// Appends an authored expression without changing earlier bytecode ranges.
fn expression(compiled: &mut CompiledEntityAssets, ops: &[MolangOp], max_stack: u8) -> u32 {
    let mut expressions = compiled.molang_expressions.to_vec();
    let index = expressions.len() as u32;
    expressions.push(CompiledMolangExpression {
        first_op: compiled.molang_ops.len() as u32,
        op_count: ops.len() as u16,
        max_stack,
    });
    compiled.molang_expressions = expressions.into();
    let mut code = compiled.molang_ops.to_vec();
    code.extend_from_slice(ops);
    compiled.molang_ops = code.into();
    index
}

/// Appends a scalar binary-operation tail, which needs two stack slots.
fn extend(compiled: &mut CompiledEntityAssets, index: u32, tail: &[MolangOp]) -> u32 {
    let original = compiled.molang_expressions[index as usize];
    let first = original.first_op as usize;
    let mut ops = compiled.molang_ops[first..first + usize::from(original.op_count)].to_vec();
    ops.extend_from_slice(tail);
    expression(compiled, &ops, original.max_stack.max(2))
}

/// Adds a reachable camera clip with an authored constant activation weight.
fn camera_clip(compiled: &mut CompiledEntityAssets, active: bool) {
    let query = symbol(compiled, MolangSymbolKind::Query, "query.camera_rotation");
    let camera = expression(
        compiled,
        &[
            MolangOp::Push(crate::test_support::scalar(0.0)),
            MolangOp::CallQuery(MolangCall {
                symbol: query,
                arguments: 1,
            }),
        ],
        1,
    );
    let weight = expression(
        compiled,
        &[MolangOp::Push(crate::test_support::scalar(f32::from(
            active,
        )))],
        1,
    );
    let mut symbols = compiled.symbols.to_vec();
    let index = symbols.partition_point(|symbol| symbol.kind <= EntityAssetKind::Animation) as u32;
    symbols.insert(
        index as usize,
        EntityAssetSymbol {
            kind: EntityAssetKind::Animation,
            identifier: "animation.zz_camera".into(),
            source_index: 0,
            dependencies: Box::new([]),
            mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
        },
    );
    compiled.symbols = symbols.into();
    for binding in &mut compiled.rig_bindings {
        if let Some(controller) = binding.render_controller.as_mut()
            && *controller >= index
        {
            *controller += 1;
        }
    }
    let mut keys = compiled.animation_keyframes.to_vec();
    let mut key = keys[0];
    key.expressions = [Some(camera), None, None];
    let first_keyframe = keys.len() as u32;
    keys.push(key);
    compiled.animation_keyframes = keys.into();
    let mut channels = compiled.animation_channels.to_vec();
    let mut channel = channels[0].clone();
    channel.first_keyframe = first_keyframe;
    let first_channel = channels.len() as u32;
    channels.push(channel);
    compiled.animation_channels = channels.into();
    let mut clips = compiled.animation_clips.to_vec();
    let clip = clips.len() as u32;
    clips.push(assets::EntityAnimationClip {
        symbol: index,
        first_channel,
        channel_count: 1,
        ..clips[0]
    });
    compiled.animation_clips = clips.into();
    let mut bindings = compiled.rig_animations.to_vec();
    bindings.push(assets::EntityRigAnimationBinding {
        name: 0,
        clip,
        weight: Some(weight),
        order: 1,
    });
    compiled.rig_animations = bindings.into();
    compiled.rig_geometries[0].animation_count += 1;
}

#[test]
fn a_dormant_camera_clip_does_not_collapse_turning_players_walk_endpoints() {
    let mut compiled = compiled_fixture(180.0);
    camera_clip(&mut compiled, false);
    let (mut store, mut actors) = fixture_with(compiled, 0.0, Default::default());
    actors.get_mut(&1).unwrap().yaw = 90.0;
    actors.get_mut(&1).unwrap().head_yaw = 90.0;
    store.advance_tick(&actors, None, None, true, true, |_| Default::default());
    let rig = store.get(1).unwrap();
    let previous = rig.previous[0].rotation;
    let current = rig.current[0].rotation;
    assert_ne!(previous, current);
    let authored = authored_state(&store);
    for alpha in [0.25, 0.75] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let sampled = store
            .render_layers(
                &actors[&1],
                alpha,
                [10.0, 20.0],
                [4.0, 3.0, 0.0],
                &mut budget,
                false,
            )
            .unwrap();
        assert_eq!(sampled.render[0].previous_pose[0].rotation, previous);
        assert_eq!(sampled.render[0].pose[0].rotation, current);
        assert_angles(
            sampled.render[0].pose[0].translation_scale,
            [56.25 * alpha, 0.0, 33.75 * alpha],
        );
        assert_eq!(authored_state(&store), authored);
    }
}

/// Supplies a persona atlas on a named layer with its own pivot beside the base skin.
fn persona_source() -> Arc<render_api::SkinGeometrySource> {
    Arc::new(render_api::SkinGeometrySource {
        resource_patch: r#"{"geometry":{"default":"geometry.rotation_body","animated_32x32":"geometry.rotation_layer"}}"#.into(),
        geometry_data: r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.rotation_body","texture_width":32,"texture_height":32},"bones":[{"name":"rightitem","pivot":[0,0,0],"cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]}]},{"description":{"identifier":"geometry.rotation_layer","texture_width":32,"texture_height":32},"bones":[{"name":"rightitem","pivot":[0,2,0],"cubes":[{"origin":[0,2,0],"size":[1,1,1],"uv":[0,0]}]}]}]}"#.into(),
        animations: Arc::from([render_api::SkinAnimation {
            kind: render_api::SkinAnimationKind::Body32,
            width: 32,
            height: 64,
            rgba8: vec![255; 32 * 64 * 4].into(),
            frames: 2,
            blinking: false,
        }]),
    })
}

#[test]
fn java_keeps_controller_and_item_outputs_without_sampling_native_bones() {
    for local in [false, true] {
        let context = ActorTickContext {
            is_local: local,
            is_local_player: local,
            skin_geometry: Some(persona_source()),
            ..Default::default()
        };
        let mut compiled = compiled_fixture(180.0);
        compiled.rig_bindings[0].held_item_scale = Some(3);
        let (mut store, mut actors) = fixture_with(compiled, 0.0, context.clone());
        actors.get_mut(&1).unwrap().head_yaw = 90.0;
        store.advance_tick(&actors, None, local.then_some(1), true, true, |_| {
            context.clone()
        });
        let authored = authored_state(&store);
        for alpha in [0.25, 0.75] {
            let frame = || ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], alpha);
            pose::work::take();
            let native =
                crate::render_frame::cache::uncached(|| frame().layers_with_skin(1).unwrap());
            assert!(pose::work::take().0 > 0);
            assert!(!native.render[0].pose.is_empty());
            assert_eq!(native.skin.len(), 1);
            let mut live = frame();
            let java = live.java_layers(1).unwrap();
            assert_java_style(&native, &java);
            assert!(java.owned_skin_sample().is_none());
            let item = live.sample_equipment_properties(store.get(1).unwrap());
            assert_eq!(item.held_item_scale, native.held_item_scale);
            assert_eq!(pose::work::take(), (0, 0));

            // A native request in the same frame must still get both endpoints.
            let restored = live.layers_with_skin(1).unwrap();
            assert_eq!(restored.render, native.render);
            assert_eq!(restored.skin[0].previous, native.skin[0].previous);
            assert_eq!(restored.skin[0].current, native.skin[0].current);
            assert_eq!(authored_state(&store), authored);
        }
    }
}

/// A face-only controller publishes its tick writes without a second body pose.
#[test]
fn java_reuses_transition_only_blink_effects() {
    let mut compiled = crate::rig_plans::tests::with_controller(compiled_fixture(180.0));
    compiled.symbols[compiled.controllers[0].symbol as usize].identifier =
        "controller.animation.persona.blink".into();
    compiled.rig_controllers = Box::new([]);
    compiled.rig_geometries[0].controller_count = 0;
    compiled.controller_states[0].animation_count = 0;
    compiled.controller_animations = Box::new([]);
    compiled.controller_transitions = vec![assets::EntityControllerTransition {
        condition: 0,
        target_state: 0,
    }]
    .into();
    compiled.controller_states[0].transition_count = 1;
    let mut source = persona_source();
    let skin = Arc::make_mut(&mut source);
    skin.resource_patch = skin
        .resource_patch
        .replace("animated_32x32", "animated_face")
        .into();
    let face = &mut Arc::make_mut(&mut skin.animations)[0];
    face.kind = render_api::SkinAnimationKind::Face;
    face.blinking = true;
    let context = ActorTickContext {
        skin_geometry: Some(source),
        ..Default::default()
    };
    let (mut store, mut actors) = fixture_with(compiled, 0.0, context.clone());
    actors.get_mut(&1).unwrap().head_yaw = 90.0;
    store.advance_tick(&actors, None, None, true, true, |_| context.clone());
    let state = store.rigs.values().next().unwrap();
    assert_eq!(state.controllers.len(), 1);
    assert!(
        !state
            .render_frame
            .as_ref()
            .unwrap()
            .selection_effects
            .is_empty()
    );
    let frame = || ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.5);
    let native = crate::render_frame::cache::uncached(|| frame().layers_with_skin(1).unwrap());
    assert_eq!(native.skin.len(), 1);
    pose::work::take();
    let java = frame().java_layers(1).unwrap();
    assert_eq!(pose::work::take(), (0, 0));
    assert_java_style(&native, &java);
}

#[test]
fn java_replays_native_clips_that_write_controller_inputs() {
    let mut compiled = compiled_fixture(180.0);
    compiled.animation_keyframes[0].expressions[1] = Some(0);
    let (mut store, mut actors) = fixture_with(compiled, 0.0, Default::default());
    actors.get_mut(&1).unwrap().head_yaw = 90.0;
    store.advance_tick(&actors, None, None, true, true, |_| Default::default());
    let frame = || ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.5);
    let expected = crate::render_frame::cache::uncached(|| frame().layers_with_skin(1).unwrap());
    pose::work::take();
    let actual = frame().java_layers(1).unwrap();
    assert!(pose::work::take().0 > 0);
    assert_eq!(actual.render, expected.render);
}

#[test]
fn persona_layer_can_follow_a_rig_bone_missing_from_the_uploaded_body() {
    let sample = |source| {
        let context = ActorTickContext {
            skin_geometry: Some(source),
            ..Default::default()
        };
        let (mut store, mut actors) = fixture_with(compiled_fixture(180.0), 0.0, context.clone());
        actors.get_mut(&1).unwrap().head_yaw = 90.0;
        store.advance_tick(&actors, None, None, true, true, |_| context.clone());
        let rig = store.get(1).unwrap();
        assert_ne!(rig.skin_layers[0].previous, rig.skin_layers[0].current);
        Arc::clone(&rig.skin_layers[0].current)
    };
    let mut source = persona_source();
    Arc::make_mut(&mut source).geometry_data =
        source.geometry_data.replacen("rightitem", "body", 1).into();
    assert_eq!(sample(source), sample(persona_source()));
}

#[test]
fn retained_remote_persona_shares_the_original_sample() {
    let context = ActorTickContext {
        skin_geometry: Some(persona_source()),
        ..Default::default()
    };
    let (mut store, mut actors) = fixture_with(compiled_fixture(180.0), 0.0, context.clone());
    actors.get_mut(&1).unwrap().head_yaw = 90.0;
    store.advance_tick(&actors, None, None, true, true, |_| context.clone());
    let snapshots = Snapshots(&actors, 1);
    let sample = || {
        let mut frame = ActorRenderFrame::new(&store, &snapshots, [0.0; 2], [0.0; 3], 0.5);
        frame.sample_remote_players(&[1]);
        frame
            .layers_with_skin(1)
            .unwrap()
            .owned_skin_sample()
            .unwrap()
    };
    let first = sample();
    assert_eq!(first.skin.len(), 1);
    let again = sample();
    assert!(std::ptr::eq(&*first, &*again));
    assert_eq!(first.skin.as_ptr(), again.skin.as_ptr());
}

#[test]
fn persona_layers_keep_both_walk_endpoints_while_the_player_turns() {
    let context = ActorTickContext {
        is_local: true,
        is_local_player: true,
        skin_geometry: Some(persona_source()),
        ..Default::default()
    };
    let (mut store, mut actors) = fixture_with(compiled_fixture(180.0), 0.0, context.clone());
    actors.get_mut(&1).unwrap().yaw = 90.0;
    actors.get_mut(&1).unwrap().head_yaw = 90.0;
    store.advance_tick(&actors, None, Some(1), true, true, |_| context.clone());
    let rig = store.get(1).unwrap();
    assert_eq!(rig.skin_layers.len(), 1);
    let previous = Arc::clone(&rig.skin_layers[0].previous);
    let current = Arc::clone(&rig.skin_layers[0].current);
    assert_ne!(previous[0].rotation, current[0].rotation);
    let authored = authored_state(&store);
    for alpha in [0.0, 0.5, 1.0] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let sampled = store
            .render_layers(&actors[&1], alpha, [0.0; 2], [0.0; 3], &mut budget, true)
            .unwrap();
        assert_eq!(sampled.skin[0].previous[0].rotation, previous[0].rotation);
        assert_eq!(sampled.skin[0].current[0].rotation, current[0].rotation);
        assert_eq!(
            sampled.skin[0].previous[0].rotation,
            sampled.render[0].previous_pose[0].rotation
        );
        assert_eq!(
            sampled.skin[0].current[0].rotation,
            sampled.render[0].pose[0].rotation
        );
        assert_eq!(authored_state(&store), authored);
    }
    let retained = store.get(1).unwrap();
    assert!(Arc::ptr_eq(&retained.skin_layers[0].previous, &previous));
    assert!(Arc::ptr_eq(&retained.skin_layers[0].current, &current));
}

#[test]
fn draw_only_refreshes_retain_rotation_history_after_perspective_changes_and_resets() {
    for perspective_change in [false, true] {
        let (mut store, mut actors) = fixture(180.0, 0.0);
        let actor = actors.get_mut(&1).unwrap();
        actor.yaw = 90.0;
        actor.head_yaw = 90.0;
        actor.pitch = 40.0;
        actor.metadata.insert(
            0,
            protocol::ActorMetadataValue::Flags(1 << ActorFlag::UsingItem.wire_value()),
        );
        let mut context = ActorTickContext {
            is_local: true,
            is_local_player: true,
            is_local_first_person: perspective_change,
            ..Default::default()
        };
        store.advance_tick(&actors, None, Some(1), true, true, |_| context.clone());
        if perspective_change {
            context.is_local_first_person = false;
        } else {
            store.mark_reset(1);
        }
        context.animation_elapsed_ticks = Some(0);
        store.prepare_frame(&actors, None, Some(1), true, |_| context.clone());
        let tick = store.get(1).unwrap().completed_tick;
        for use_ticks in [1, 2] {
            context.local_item_use_ticks = Some(use_ticks);
            store.prepare_frame(&actors, None, Some(1), true, |_| context.clone());
            for alpha in [0.0, 0.5, 1.0] {
                assert_angles(
                    sample(&store, &actors[&1], alpha).pose[0].translation_scale,
                    [56.25, 40.0, 33.75],
                );
            }
            assert_eq!(store.get(1).unwrap().completed_tick, tick);
        }
    }
}

#[test]
fn isolated_motion_completes_spear_inputs_before_channel_and_weight_sampling() {
    for weight in [false, true] {
        let mut compiled = compiled_fixture(180.0);
        for (axis, name) in [
            "variable.melee_spear_equipped",
            "variable.tp_melee_spear_use_arm_rotation_x",
            "variable.tp_melee_spear_attack_arm_rotation_x",
        ]
        .into_iter()
        .enumerate()
        {
            let slot = symbol(&mut compiled, MolangSymbolKind::Variable, name);
            let original = compiled.animation_keyframes[0].expressions[axis].unwrap();
            let combined = extend(
                &mut compiled,
                original,
                &[
                    MolangOp::LoadVariable(slot),
                    // Authored X offsets are mirrored when the pose is composed.
                    if axis == 0 {
                        MolangOp::Subtract
                    } else {
                        MolangOp::Add
                    },
                ],
            );
            compiled.animation_keyframes[0].expressions[axis] = Some(combined);
        }
        if weight {
            let equipped = compiled
                .molang_symbols
                .iter()
                .position(|symbol| symbol.identifier.as_ref() == "variable.melee_spear_equipped")
                .unwrap() as u32;
            let query = compiled.animation_keyframes[0].expressions[2].unwrap();
            let gate = extend(
                &mut compiled,
                query,
                &[
                    MolangOp::Push(crate::test_support::scalar(0.0)),
                    MolangOp::Multiply,
                    MolangOp::LoadVariable(equipped),
                    MolangOp::Add,
                ],
            );
            compiled.rig_animations[0].weight = Some(gate);
        }
        let (mut store, mut actors) = fixture_with(compiled, 0.0, Default::default());
        actors.get_mut(&1).unwrap().yaw = 90.0;
        actors.get_mut(&1).unwrap().head_yaw = 90.0;
        actors.get_mut(&1).unwrap().pitch = 40.0;
        actors.get_mut(&1).unwrap().metadata.insert(
            0,
            protocol::ActorMetadataValue::Flags(1 << ActorFlag::UsingItem.wire_value()),
        );
        store.sync_local_swing(
            1,
            LocalSwingProgress {
                bedrock: [0.0, 0.15],
                java: [0.0, 0.15],
                frame_alpha: None,
            },
        );
        let context = ActorTickContext {
            is_local: true,
            is_local_player: true,
            main_hand_is_spear: true,
            local_item_use_ticks: Some(5),
            main_hand_kinetic: Some(protocol::KineticWeaponTiming {
                delay_ticks: 12,
                dismount_ticks: 50,
                knockback_ticks: 135,
                damage_ticks: 225,
            }),
            ..Default::default()
        };
        store.advance_tick(&actors, None, Some(1), true, true, |_| context.clone());
        let rig = store.get(1).unwrap();
        let expected = rig.current[0].translation_scale;
        assert!(
            (expected[0] - (90.0 - rig.body_yaw + 1.0)).abs() < 1.0e-4,
            "equipped spear adds one model unit"
        );
        assert_ne!(expected[1], 40.0, "use pose must be active");
        assert_ne!(expected[2], rig.body_yaw, "attack pose must be active");
        let authored = authored_state(&store);
        let sampled = sample(&store, &actors[&1], 1.0);
        assert_angles(
            sampled.pose[0].translation_scale,
            [expected[0], expected[1], expected[2]],
        );
        assert_eq!(authored_state(&store), authored);
    }
}

#[test]
fn camera_sampling_completes_spear_posture_with_the_interpolated_pitch() {
    let mut compiled = compiled_fixture(180.0);
    camera_clip(&mut compiled, true);
    let slot = symbol(
        &mut compiled,
        MolangSymbolKind::Variable,
        "variable.tp_melee_spear_base_arm_rotation_x",
    );
    let pitch = compiled.animation_keyframes[0].expressions[1].unwrap();
    let combined = extend(
        &mut compiled,
        pitch,
        &[MolangOp::LoadVariable(slot), MolangOp::Add],
    );
    compiled.animation_keyframes[0].expressions[1] = Some(combined);
    let (mut store, mut actors) = fixture_with(compiled, 0.0, Default::default());
    let actor = actors.get_mut(&1).unwrap();
    actor.yaw = 90.0;
    actor.head_yaw = 90.0;
    actor.pitch = 40.0;
    actor.metadata.insert(
        0,
        protocol::ActorMetadataValue::Flags(1 << ActorFlag::Swimming.wire_value()),
    );
    store.advance_tick(&actors, None, None, true, true, |_| Default::default());
    let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
    let sampled = store
        .render_layers(
            &actors[&1],
            0.5,
            [0.0; 2],
            [4.0, 0.0, 0.0],
            &mut budget,
            false,
        )
        .unwrap();
    assert!((sampled.render[0].pose[0].translation_scale[1] + 115.0).abs() < 1.0e-4);
}

#[test]
fn inactive_swing_consumers_preserve_turning_players_walk_endpoints() {
    for visibility in [false, true] {
        let mut compiled = compiled_fixture(180.0);
        camera_clip(&mut compiled, false);
        let attack = symbol(
            &mut compiled,
            MolangSymbolKind::Variable,
            "variable.attack_time",
        );
        let attack = expression(&mut compiled, &[MolangOp::LoadVariable(attack)], 1);
        if visibility {
            compiled.render.visibility = vec![assets::EntityRenderVisibility {
                pattern: "rightitem".into(),
                condition: attack,
                hide_only: false,
            }]
            .into();
            compiled.render.layers[0].visibility_count = 1;
        } else {
            let key = compiled.animation_keyframes.last_mut().unwrap();
            key.expressions = [Some(attack), None, None];
        }
        let context = ActorTickContext {
            is_local: true,
            is_local_player: true,
            ..Default::default()
        };
        let (mut store, mut actors) = fixture_with(compiled, 0.0, context.clone());
        actors.get_mut(&1).unwrap().yaw = 90.0;
        actors.get_mut(&1).unwrap().head_yaw = 90.0;
        store.advance_tick(&actors, None, Some(1), true, true, |_| context.clone());
        let rig = store.get(1).unwrap();
        let previous = rig.previous[0].rotation;
        let current = rig.current[0].rotation;
        assert_ne!(previous, current);
        store.sync_local_swing(
            1,
            LocalSwingProgress {
                bedrock: [0.0, 0.5],
                java: [0.0, 0.5],
                frame_alpha: None,
            },
        );
        for alpha in [0.0, 0.25, 0.75] {
            let layer = sample(&store, &actors[&1], alpha);
            assert_eq!(layer.previous_pose[0].rotation, previous);
            assert_eq!(layer.pose[0].rotation, current);
            if visibility {
                assert_eq!(layer.hidden_bones.is_empty(), alpha > 0.0);
            }
        }
    }
}

#[test]
fn body_sampling_retains_render_layers_under_the_same_frame_budget() {
    let (mut store, mut actors) = fixture(10.0, 0.0);
    actors.get_mut(&1).unwrap().head_yaw = 90.0;
    store.advance_tick(&actors, None, None, true, true, |_| Default::default());
    let mut frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.05);
    let body = frame.layers_with_skin(1).unwrap();
    frame.set_remaining_ops(0);
    let render = frame.layers(1).unwrap();
    assert_eq!(render, body.render);
    assert_eq!(frame.remaining_ops(), 0);
}

#[test]
fn material_choices_gate_layers_before_consumers_pick_the_first_texture() {
    use assets::EntityRenderMaterialSelection as Node;
    let mut compiled = compiled_fixture(180.0);
    let frame_alpha = compiled
        .molang_symbols
        .iter()
        .position(|symbol| symbol.identifier.as_ref() == "query.frame_alpha")
        .unwrap() as u32;
    let choice = expression(&mut compiled, &[MolangOp::LoadQuery(frame_alpha)], 1);
    compiled.render.material_selections = vec![
        Node::Branch {
            condition: choice,
            yes: 1,
            no: 2,
        },
        Node::Raster {
            material: assets::EntityRenderMaterial::Default,
            state: None,
            definition: None,
            masks: None,
            uv_anim: false,
        },
        Node::Raster {
            material: assets::EntityRenderMaterial::Dragon,
            state: None,
            definition: None,
            masks: None,
            uv_anim: true,
        },
    ]
    .into();
    let uv = expression(
        &mut compiled,
        &[MolangOp::Push(crate::test_support::scalar(0.25))],
        1,
    );
    compiled.render.layers[0].uv_anim = Some([uv; 4]);
    compiled.render.layers[0].material_selection = Some(0);
    let (store, actors) = fixture_with(compiled, 0.0, Default::default());
    for (alpha, expected) in [
        (0.0, assets::EntityRenderMaterial::Dragon),
        (1.0, assets::EntityRenderMaterial::Default),
    ] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let layers = store
            .render_layers(&actors[&1], alpha, [0.0; 2], [0.0; 3], &mut budget, false)
            .unwrap();
        assert_eq!(layers.render.len(), 1);
        assert_eq!(
            layers.render[0].uv_anim,
            if alpha == 0.0 {
                [0.25; 4]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            }
        );
        assert_eq!(
            layers
                .render
                .iter()
                .find(|layer| layer.texture_slot == 0)
                .unwrap()
                .material,
            expected
        );
    }
}

#[test]
fn selected_material_decides_whether_textures_group_into_one_draw() {
    use assets::EntityRenderMaterialSelection as Node;
    let mut compiled = compiled_fixture(180.0);
    let frame_alpha = compiled
        .molang_symbols
        .iter()
        .position(|symbol| symbol.identifier.as_ref() == "query.frame_alpha")
        .unwrap() as u32;
    let choice = expression(&mut compiled, &[MolangOp::LoadQuery(frame_alpha)], 1);
    compiled.render.material_selections = vec![
        Node::Branch {
            condition: choice,
            yes: 1,
            no: 2,
        },
        Node::Raster {
            material: assets::EntityRenderMaterial::Default,
            state: None,
            definition: None,
            masks: None,
            uv_anim: true,
        },
        Node::Raster {
            material: assets::EntityRenderMaterial::Default,
            state: Some(assets::EntityRenderMaterialState {
                multitexture: true,
                ..Default::default()
            }),
            definition: None,
            masks: None,
            uv_anim: true,
        },
    ]
    .into();
    // Give the first layer three samplers while keeping every layer's slot and candidate ranges
    // contiguous, as compiled carriers lay them out.
    let mut layers = compiled.render.layers.to_vec();
    let (mut slots, mut candidates) = (Vec::new(), Vec::new());
    for (index, layer) in layers.iter_mut().enumerate() {
        let first = layer.first_slot as usize;
        let mut own = compiled.render.slots[first..first + usize::from(layer.slot_count)].to_vec();
        if index == 0 {
            own = vec![own[0]; 3];
            layer.slot_count = 3;
            layer.material_state = None;
            layer.material_selection = Some(0);
        }
        layer.first_slot = slots.len() as u32;
        for mut slot in own {
            let first = slot.first_candidate as usize;
            let range = first..first + usize::from(slot.candidate_count);
            slot.first_candidate = candidates.len() as u32;
            candidates.extend_from_slice(&compiled.render.candidates[range]);
            slots.push(slot);
        }
    }
    compiled.render.layers = layers.into();
    compiled.render.slots = slots.into();
    compiled.render.candidates = candidates.into();
    let (store, actors) = fixture_with(compiled, 0.0, Default::default());
    for (alpha, grouped) in [(0.0, true), (1.0, false)] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let layers = store
            .render_layers(&actors[&1], alpha, [0.0; 2], [0.0; 3], &mut budget, false)
            .unwrap();
        // Either way one draw: later slots are samplers, read only by a multitexture material.
        assert_eq!(layers.render.len(), 1, "{alpha}");
        assert_eq!(layers.render[0].multitexture.is_some(), grouped, "{alpha}");
    }
}

#[test]
fn material_decisions_preserve_one_controller_execution_with_script_effects() {
    use assets::EntityRenderMaterialSelection as Node;
    let mut compiled = compiled_fixture(180.0);
    let names = [
        "variable.activation_calls",
        "variable.material_choice",
        "variable.visibility_calls",
    ];
    for name in names {
        symbol(&mut compiled, MolangSymbolKind::Variable, name);
    }
    let [calls, choice, visible] = names.map(|name| {
        compiled
            .molang_symbols
            .iter()
            .position(|symbol| symbol.identifier.as_ref() == name)
            .unwrap() as u32
    });
    let zero = MolangOp::Push(crate::test_support::scalar(0.0));
    let one = MolangOp::Push(crate::test_support::scalar(1.0));
    let reset = expression(
        &mut compiled,
        &[
            zero,
            MolangOp::StoreVariable(calls),
            zero,
            MolangOp::StoreVariable(choice),
            zero,
            MolangOp::StoreVariable(visible),
            zero,
        ],
        1,
    );
    compiled.rig_bindings[0].pre_animation = Some(reset);
    let activation = expression(
        &mut compiled,
        &[
            MolangOp::LoadVariable(calls),
            one,
            MolangOp::Add,
            MolangOp::StoreVariable(calls),
            one,
            MolangOp::Return,
        ],
        2,
    );
    let select = expression(&mut compiled, &[MolangOp::LoadVariable(choice)], 1);
    let visibility = expression(
        &mut compiled,
        &[
            one,
            MolangOp::StoreVariable(choice),
            MolangOp::LoadVariable(visible),
            one,
            MolangOp::Add,
            MolangOp::StoreVariable(visible),
            one,
            MolangOp::Return,
        ],
        2,
    );
    let read_calls = expression(&mut compiled, &[MolangOp::LoadVariable(calls)], 1);
    let read_visible = expression(&mut compiled, &[MolangOp::LoadVariable(visible)], 1);
    let read_choice = expression(&mut compiled, &[MolangOp::LoadVariable(choice)], 1);
    let alpha = expression(&mut compiled, &[one], 1);
    compiled.render.material_selections = vec![
        Node::Branch {
            condition: select,
            yes: 1,
            no: 2,
        },
        Node::Raster {
            material: assets::EntityRenderMaterial::Default,
            state: None,
            definition: None,
            masks: None,
            uv_anim: true,
        },
        Node::Raster {
            material: assets::EntityRenderMaterial::Dragon,
            state: None,
            definition: None,
            masks: None,
            uv_anim: true,
        },
    ]
    .into();
    let mut body = compiled.render.layers[0];
    body.condition = Some(activation);
    body.material_selection = Some(0);
    body.visibility_count = 1;
    let witness = assets::EntityRenderLayer {
        material: assets::EntityRenderMaterial::Glint,
        condition: None,
        material_selection: None,
        first_slot: 1,
        first_visibility: 1,
        visibility_count: 0,
        color: Some([read_calls, read_visible, read_choice, alpha]),
        ..body
    };
    compiled.render.layers = vec![body, witness].into();
    compiled.render.visibility = vec![assets::EntityRenderVisibility {
        pattern: "*".into(),
        condition: visibility,
        hide_only: false,
    }]
    .into();
    let slot = compiled.render.slots[0];
    compiled.render.slots = vec![
        slot,
        assets::EntityRenderSlot {
            first_candidate: 1,
            ..slot
        },
    ]
    .into();
    compiled.render.candidates = compiled.render.candidates.repeat(2).into();
    let (store, actors) = fixture_with(compiled, 0.0, Default::default());
    let assert_layers = |layers: &[RenderTextureLayer]| {
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].material, assets::EntityRenderMaterial::Dragon);
        assert_eq!(layers[1].color, [1.0; 4]);
    };
    assert_layers(store.get(1).unwrap().render);
    for alpha in [0.0, 0.5, 1.0] {
        let mut budget = MAX_MOLANG_OPS_PER_RENDER_FRAME;
        let layers = store
            .render_layers(&actors[&1], alpha, [0.0; 2], [0.0; 3], &mut budget, false)
            .unwrap();
        assert_layers(&layers.render);
    }
}

#[test]
fn hide_only_visibility_hides_bones_but_never_reveals_them() {
    for (choices, hidden) in [
        // A later hide-only rule that holds leaves an earlier hide in place.
        ([(false, false), (true, true)], true),
        // A hide-only rule that does not hold hides a shown bone.
        ([(true, false), (false, true)], true),
        // A hide-only rule that holds leaves a shown bone shown.
        ([(true, false), (true, true)], false),
    ] {
        let mut compiled = compiled_fixture(180.0);
        let rules = choices.map(|(holds, hide_only)| {
            let value = crate::test_support::scalar(if holds { 1.0 } else { 0.0 });
            assets::EntityRenderVisibility {
                pattern: "rightitem".into(),
                condition: expression(&mut compiled, &[MolangOp::Push(value)], 1),
                hide_only,
            }
        });
        compiled.render.visibility = rules.into();
        compiled.render.layers[0].visibility_count = 2;
        let (mut store, actors) = fixture_with(compiled, 0.0, Default::default());
        store.advance_tick(&actors, None, None, true, true, |_| Default::default());
        let layer = sample(&store, &actors[&1], 0.0);
        assert_eq!(!layer.hidden_bones.is_empty(), hidden, "{choices:?}");
    }
}
