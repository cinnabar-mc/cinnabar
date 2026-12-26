use super::*;
use crate::pose::quat_from_euler;
use crate::test_support::scalar;
use assets::*;
use protocol_ids::{ActorDataKey, ActorFlag};

fn fixture() -> Arc<RuntimeEntityAssets> {
    Arc::new(RuntimeEntityAssets::from_compiled(crate::test_support::compiled_fixture()).unwrap())
}

pub(super) fn owner_rig() -> ActorRigSnapshot<'static> {
    ActorRigSnapshot {
        placement_frame: assets::placement::EntityPlacementFrame::Unresolved,
        actor: ActorLifetimeId {
            session_id: 1,
            dimension: 0,
            runtime_id: 1,
            spawn_revision: 1,
        },
        rig: EntityRigId(0),
        previous: &[],
        current: &[],
        rest: &[],
        rest_completed_tick: 20,
        rest_reset_generation: 0,
        completed_tick: 20,
        reset_generation: 0,
        pose_evaluated: true,
        fallback: EntityRigFallback::Skip,
        scale: 1.0,
        axis_scale: [1.0; 3],
        previous_body_yaw: 0.0,
        body_yaw: 0.0,
        render: &[],
        visibility: RenderVisibility::default(),
        attachments: None,
        bone_names: &[],
        skin_geometry: None,
        skin_mesh: None,
        skin_layers: &[],
        held_item_scale: None,
        hand: [HandPhase::default(); 2],
        item_animation: [ItemAnimationState::default(); 2],
        off_hand_animation: [ItemAnimationState::default(); 2],
        animation_variables: ActorAnimationVariables::default(),
        java: Default::default(),
        main_hand_equipped: None,
        java_equipped: None,
        presentation_revision: Default::default(),
    }
}

#[test]
fn authored_attachable_runs_pre_animation_and_context_pose_at_render_alpha() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(fixture());
    let input = AttachableAnimationInput {
        first_person: true,
        frame_alpha: 0.5,
        use_elapsed_ticks: Some(5),
        max_use_ticks: 100,
        ..AttachableAnimationInput::default()
    };
    let snapshot = runtime
        .evaluate("minecraft:test_item", &owner, &owner_rig(), input)
        .unwrap();
    assert_eq!(snapshot.geometry, 0);
    assert_eq!(snapshot.render[0].source, 4);
    assert!((snapshot.pose[0].translation_scale[0] + 1.0).abs() < 1e-6);
    assert!((snapshot.pose[0].translation_scale[1] - 0.45).abs() < 1e-6);
    let snapshot = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput {
                first_person: false,
                frame_alpha: 0.0,
                ..input
            },
        )
        .unwrap();
    assert_eq!(snapshot.pose[0].translation_scale[0], 0.0);
    assert!((snapshot.pose[0].translation_scale[1] - 0.4).abs() < 1e-6);
    assert!(
        runtime
            .evaluate("minecraft:unknown", &owner, &owner_rig(), input)
            .is_none()
    );
}

#[test]
fn large_attachable_scripts_finish_before_publishing_the_pose() {
    let mut compiled = crate::test_support::compiled_fixture();
    let script = compiled.molang_expressions[0];
    let padding = 6_000;
    let mut ops = compiled.molang_ops.into_vec();
    ops.splice(
        usize::from(script.op_count)..usize::from(script.op_count),
        std::iter::repeat_n(MolangOp::Negate, padding),
    );
    compiled.molang_ops = ops.into();
    compiled.molang_expressions[0].op_count += padding as u16;
    for expression in &mut compiled.molang_expressions[1..] {
        expression.first_op += padding as u32;
    }
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let mut runtime = AttachablesRuntime::new(assets);
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let snapshot = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput {
                first_person: true,
                frame_alpha: 0.5,
                use_elapsed_ticks: Some(5),
                max_use_ticks: 100,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(snapshot.pose[0].translation_scale[0], -1.0);
    assert!((snapshot.pose[0].translation_scale[1] - 0.45).abs() < 1e-6);
}

/// Every admitted owner fits; ended sessions release their retained controller state.
#[test]
fn attachable_states_retain_admitted_owners_and_clear_ended_sessions() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(fixture());
    let input = AttachableAnimationInput {
        first_person: true,
        ..AttachableAnimationInput::default()
    };
    let owners = MAX_ANIMATED_ACTORS as u64;
    // Distinct actors of one session, then one owner per reconnected session.
    for (session_id, runtime_id) in (0..owners)
        .map(|index| (1, 2 + index))
        .chain((0..owners).map(|index| (2 + index, 2 + owners + index)))
    {
        let mut rig = owner_rig();
        rig.actor.session_id = session_id;
        rig.actor.runtime_id = runtime_id;
        assert!(
            runtime
                .evaluate("minecraft:test_item", &owner, &rig, input)
                .is_some(),
            "session {session_id} owner {runtime_id} lost its attachable"
        );
        assert!(runtime.states.len() <= MAX_ATTACHABLE_STATES);
        if session_id == 1 {
            assert_eq!(runtime.states.len() as u64, runtime_id - 1);
        }
    }
    assert_eq!(runtime.states.len(), 1, "ended sessions keep no state");
}

#[test]
fn offhand_equip_clock_starts_low_and_swaps_independently_of_the_main_hand() {
    let assets = fixture();
    let layout = VariableLayout::new(&assets);
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut state = resolve_binding(&assets, &layout, &owner, 0, 0).unwrap();
    assert_eq!(
        state.off_hand_animation.map(|phase| phase.arm_height),
        [0.0; 2]
    );
    let mut context = ActorTickContext {
        main_hand: Some(Arc::from("minecraft:stone")),
        off_hand: Some(Arc::from("minecraft:shield")),
        ..ActorTickContext::default()
    };
    for expected in [0.0, 0.4, 0.8, 1.0] {
        advance_motion(&mut state, &owner, &context, false);
        assert!((state.off_hand_animation[1].arm_height - expected).abs() < 1e-6);
        assert_eq!(state.history.back().unwrap().arm_height, 1.0);
        assert_eq!(state.equipped_off.0, context.off_hand);
    }
    context.main_hand = Some(Arc::from("minecraft:dirt"));
    advance_motion(&mut state, &owner, &context, false);
    assert!((state.history.back().unwrap().arm_height - 0.6).abs() < 1e-6);
    assert_eq!(state.off_hand_animation[1].arm_height, 1.0);
    context.off_hand = Some(Arc::from("minecraft:arrow"));
    for expected in [0.6, 0.2] {
        advance_motion(&mut state, &owner, &context, false);
        assert!((state.off_hand_animation[1].arm_height - expected).abs() < 1e-6);
        assert_eq!(state.equipped_off.0.as_deref(), Some("minecraft:shield"));
    }
    advance_motion(&mut state, &owner, &context, false);
    assert_eq!(state.off_hand_animation[1].arm_height, 0.0);
    assert_eq!(state.equipped_off.0, context.off_hand);
    for expected in [0.4, 0.8, 1.0] {
        advance_motion(&mut state, &owner, &context, false);
        assert!((state.off_hand_animation[1].arm_height - expected).abs() < 1e-6);
    }
    // A pose/geometry reset does not reconstruct the independent item renderer clock.
    state.reset_pending = true;
    advance_motion(&mut state, &owner, &context, true);
    assert_eq!(state.history.len(), 1);
    assert_eq!(
        state.off_hand_animation.map(|phase| phase.arm_height),
        [1.0; 2]
    );
    context.off_hand = None;
    for expected in [0.6, 0.2, 0.0, 0.4] {
        advance_motion(&mut state, &owner, &context, false);
        assert!((state.off_hand_animation[1].arm_height - expected).abs() < 1e-6);
    }
    assert!(state.equipped_off.0.is_none());
    assert!(
        state
            .off_hand_animation
            .iter()
            .all(|phase| phase.attack_time == 0.0)
    );
}

#[test]
fn offhand_arm_context_interpolates_its_own_clock_through_the_shared_vm() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.molang_symbols[7].identifier = "context.player_offhand_arm_height".into();
    let mut symbols = compiled.molang_symbols.to_vec();
    symbols.push(MolangSymbol {
        kind: MolangSymbolKind::Variable,
        identifier: "variable.player_arm_height".into(),
    });
    compiled.molang_symbols = symbols.into_boxed_slice();
    compiled.rig_bindings[0].pre_animation = None;
    let mut ops = compiled.molang_ops.to_vec();
    ops.push(MolangOp::LoadVariable(8));
    compiled.molang_ops = ops.into_boxed_slice();
    let mut expressions = compiled.molang_expressions.to_vec();
    expressions.push(CompiledMolangExpression {
        first_op: 14,
        op_count: 1,
        max_stack: 1,
    });
    compiled.molang_expressions = expressions.into_boxed_slice();
    compiled.animation_keyframes[0].expressions[0] = Some(4);
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let rig = ActorRigSnapshot {
        item_animation: [0.1, 0.3].map(|arm_height| ItemAnimationState {
            arm_height,
            attack_time: 0.0,
        }),
        off_hand_animation: [0.2, 0.8].map(|arm_height| ItemAnimationState {
            arm_height,
            attack_time: 0.0,
        }),
        ..owner_rig()
    };
    let mut runtime = AttachablesRuntime::new(assets);
    for alpha in [0.0, 0.5, 1.0] {
        let snapshot = runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &rig,
                AttachableAnimationInput {
                    first_person: true,
                    off_hand: true,
                    frame_alpha: alpha,
                    ..AttachableAnimationInput::default()
                },
            )
            .unwrap();
        assert!((snapshot.pose[0].translation_scale[0] + 0.1 + 0.2 * alpha).abs() < 1e-6);
        assert!((snapshot.pose[0].translation_scale[1] - 0.2 - 0.6 * alpha).abs() < 1e-6);
    }
}

#[test]
fn owner_name_binding_clears_defaults_but_explicit_binding_keeps_native_origin() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let names = [Box::<str>::from("rightItem")];
    let owner_rig = ActorRigSnapshot {
        attachments: None,
        bone_names: &names,
        ..owner_rig()
    };
    for explicit in [false, true] {
        let mut compiled = crate::test_support::compiled_fixture();
        let bone = &mut compiled.geometries[0].bones[0];
        bone.pivot = Some([scalar(2.0), scalar(12.0), scalar(4.0)]);
        bone.rotation = Some([scalar(0.0), scalar(0.0), scalar(45.0)]);
        if explicit {
            bone.name = "shield".into();
            bone.binding = Some("q.item_slot_to_bone_name(c.item_slot)".into());
        }
        compiled.animation_keyframes[0].value = [scalar(5.0), scalar(6.0), scalar(7.0)];
        compiled.animation_keyframes[0].expressions = [None; 3];
        compiled.rig_bindings[0].pre_animation = None;
        let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
        let mut runtime = AttachablesRuntime::new(Arc::clone(&assets));
        let snapshot = runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &owner_rig,
                AttachableAnimationInput {
                    first_person: true,
                    ..AttachableAnimationInput::default()
                },
            )
            .unwrap();
        if explicit {
            assert_eq!(snapshot.pose[0].translation_scale[..3], [-7.0, -6.0, 11.0]);
            assert_eq!(snapshot.pose[0].rotation, quat_from_euler([0.0, 0.0, 45.0]));
        } else {
            assert_eq!(snapshot.pose[0].translation_scale[..3], [-5.0, 6.0, 7.0]);
            assert_eq!(snapshot.pose[0].rotation, quat_from_euler([0.0; 3]));
        }
        // Pivots remain authored in the catalog: shaders and children still need the bind frame.
        assert_eq!(
            assets.geometries()[0].bones[0]
                .pivot
                .unwrap()
                .map(|v| v.get()),
            [2.0, 12.0, 4.0]
        );
    }
}

/// `root > grip > {strap > buckle, plate}`, where only `strap` and `plate` have bindings.
#[test]
fn a_nested_binding_follows_the_owner_bone_it_names_instead_of_the_holding_hand() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let names = ["rightItem", "leftItem"].map(Box::<str>::from);
    let owner_rig = ActorRigSnapshot {
        attachments: None,
        bone_names: &names,
        ..owner_rig()
    };
    let hands = [3.0, -3.0].map(|x| render_model::RenderBoneTransform {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation_scale: [x, 0.0, 0.0, 1.0],
        axis_scale: render_model::UNIT_AXIS_SCALE,
    });
    let mut compiled = crate::test_support::compiled_fixture();
    let template = compiled.geometries[0].bones[0].clone();
    compiled.geometries[0].bones = [
        ("root", None, None),
        ("grip", Some("root"), None),
        ("strap", Some("grip"), Some("'leftItem'")),
        ("buckle", Some("strap"), None),
        ("plate", Some("grip"), Some("'tail'")),
    ]
    .map(|(name, parent, binding)| {
        let mut bone = template.clone();
        bone.name = name.into();
        bone.parent = parent.map(Into::into);
        bone.binding = binding.map(Into::into);
        bone
    })
    .into();
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let mut runtime = AttachablesRuntime::new(assets);
    let input = AttachableAnimationInput::default();
    let snapshot = runtime
        .evaluate("minecraft:test_item", &owner, &owner_rig, input)
        .unwrap();
    let placed = |index| {
        let root = snapshot.bone_parent(snapshot.geometry, index).unwrap();
        let skeleton = crate::attachment::OwnerSkeleton::body(&hands, &hands, &names);
        crate::attachment::parent_for_root(skeleton, input, root, [1.0; 3])
            .unwrap()
            .translation_scale[0]
    };
    assert_eq!(
        placed(2),
        -3.0,
        "the bone takes the place its binding names"
    );
    assert_eq!(placed(3), -3.0, "its child continues from it");
    assert_eq!(
        placed(4),
        0.0,
        "a binding to a bone the owner lacks leaves the bone on its parents"
    );
}

/// A held root stays with its hand unless its binding names another bone the owner has.
#[test]
fn a_held_root_bound_to_a_bone_the_owner_lacks_stays_in_its_hand() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let names = ["rightItem", "leftItem", "body"].map(Box::<str>::from);
    let owner_rig = ActorRigSnapshot {
        attachments: None,
        bone_names: &names,
        ..owner_rig()
    };
    for (name, binding, expected) in [
        ("root", "'tail'", AttachableBoneParent::BindingExpression),
        ("body", "'tail'", AttachableBoneParent::BindingExpression),
        ("root", "v.side", AttachableBoneParent::BindingExpression),
        ("root", "'body'", AttachableBoneParent::OwnerNamed("body")),
        (
            "root",
            "'leftItem'",
            AttachableBoneParent::OwnerNamed("leftItem"),
        ),
    ] {
        let mut compiled = crate::test_support::compiled_fixture();
        let mut child = compiled.geometries[0].bones[0].clone();
        child.name = "child".into();
        child.parent = Some(name.into());
        let mut root = compiled.geometries[0].bones[0].clone();
        root.name = name.into();
        root.binding = Some(binding.into());
        compiled.geometries[0].bones = [root, child].into();
        let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
        let mut runtime = AttachablesRuntime::new(assets);
        let input = AttachableAnimationInput::default();
        let snapshot = runtime
            .evaluate("minecraft:test_item", &owner, &owner_rig, input)
            .unwrap();
        for index in 0..2 {
            assert_eq!(
                snapshot.bone_parent(snapshot.geometry, index),
                Some(expected),
                "{name} bound to {binding}"
            );
        }
    }
}

#[test]
fn main_hand_queries_are_remaining_ticks_in_actor_and_attachable_contexts() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let input = ActorTickInput {
        item_use_ticks: 5,
        ..ActorTickInput::default()
    };
    let mut context = ActorTickContext {
        main_hand_max_use_ticks: 100,
        ..ActorTickContext::default()
    };
    let read_with_args =
        |context: &ActorTickContext, name: &str, arguments: &[evaluation::MolangValue]| {
            query::named_query(
                &query::QueryInputs {
                    actor: &owner,
                    input: &input,
                    context,
                    anim_tick: 2,
                    anim_time: None,
                    swell_amount: None,
                    life_tick: 10,
                    finished: (false, false),
                    state_time: 0.0,
                    rest_pivots: None,
                    bones: &[],
                    bone_names: &[],
                },
                name,
                arguments,
            )
        };
    let read = |context: &ActorTickContext, name: &str| read_with_args(context, name, &[]);
    assert_eq!(
        read(&context, "query.main_hand_item_use_duration").number(),
        95.0
    );
    context.attachable = Some(AttachableQueryContext {
        worn: false,
        worn_slot: 0,
        first_person: true,
        off_hand: false,
        is_paperdoll: false,
        frame_alpha: 0.5,
        animation_frame: 3,
        delta_seconds: None,
        use_elapsed_ticks: Some(5),
        max_use_ticks: 100,
        owner_life_tick: 10,
    });
    assert_eq!(
        read(&context, "query.main_hand_item_use_duration").number(),
        95.0
    );
    assert_eq!(
        read(&context, "query.main_hand_item_max_duration").number(),
        100.0
    );
    assert_eq!(read(&context, "query.get_animation_frame").number(), 3.0);
    assert_eq!(read(&context, "query.frame_alpha").number(), 0.5);
    assert!((read(&context, "query.life_time").number() - 0.525).abs() < 1e-6);
    assert_eq!(
        read(&context, "query.owner_identifier"),
        evaluation::MolangValue::String("minecraft:test".into())
    );
    assert_eq!(
        read_with_args(
            &context,
            "query.item_slot_to_bone_name",
            &[evaluation::MolangValue::String("main_hand".into())]
        ),
        evaluation::MolangValue::String("rightitem".into())
    );
    context.attachable.as_mut().unwrap().off_hand = true;
    assert_eq!(
        read_with_args(
            &context,
            "query.item_slot_to_bone_name",
            &[evaluation::MolangValue::String("off_hand".into())]
        ),
        evaluation::MolangValue::String("leftitem".into())
    );
    context.attachable.as_mut().unwrap().use_elapsed_ticks = None;
    assert_eq!(
        read(&context, "query.main_hand_item_use_duration").number(),
        0.0
    );
    assert_eq!(
        read(&context, "query.item_slot_to_bone_name"),
        evaluation::MolangValue::String("".into())
    );
    assert_eq!(
        read_with_args(
            &context,
            "query.item_slot_to_bone_name",
            &[evaluation::MolangValue::String("head".into())]
        ),
        evaluation::MolangValue::String("head".into())
    );
}

#[test]
fn owner_variables_copy_by_name_between_catalogs_with_different_slots() {
    let target = fixture();
    let mut compiled = crate::test_support::compiled_fixture();
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols.insert(
        5,
        MolangSymbol {
            kind: MolangSymbolKind::Variable,
            identifier: "context.a_unused".into(),
        },
    );
    compiled.molang_symbols = symbols.into_boxed_slice();
    for op in compiled.molang_ops.iter_mut() {
        if let MolangOp::LoadVariable(index) | MolangOp::StoreVariable(index) = op {
            *index += 1;
        }
    }
    let owner = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let owner_layout = VariableLayout::new(&owner);
    let target_layout = VariableLayout::new(&target);
    let mut values = owner_layout.fresh(1);
    values.set(owner_layout.named_slot(&owner, "variable.counter"), 0.75);
    let inherited = ActorAnimationVariables::new(Some(&owner), &values, 77, 0);
    let mut copied = target_layout.fresh(1);
    inherited.copy_to(&target, &target_layout, &mut copied);
    assert_eq!(
        copied.get(target_layout.named_slot(&target, "variable.counter")),
        Some(0.75)
    );
    assert_eq!(inherited.life_tick(), 77);
}

#[test]
fn shield_predicate_reads_blocking_metadata_and_both_owner_hands() {
    let mut compiled = crate::test_support::compiled_fixture();
    let mut symbols = compiled.molang_symbols.into_vec();
    let blocking = symbols.len() as u32;
    symbols.extend(
        [
            (MolangSymbolKind::Query, "query.blocking"),
            (MolangSymbolKind::Query, "query.is_item_name_any"),
            (MolangSymbolKind::String, "slot.weapon.mainhand"),
            (MolangSymbolKind::String, "slot.weapon.offhand"),
            (MolangSymbolKind::String, "minecraft:shield"),
        ]
        .map(|(kind, identifier)| MolangSymbol {
            kind,
            identifier: identifier.into(),
        }),
    );
    let mut ops = compiled.molang_ops.into_vec();
    let mut expressions = compiled.molang_expressions.into_vec();
    let predicate = expressions.len() as u32;
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: 10,
        max_stack: 3,
    });
    // Shield's exact main-hand predicate; the same production VM evaluates its scripts.
    ops.extend([
        MolangOp::LoadQuery(blocking),
        MolangOp::PushString(blocking + 3),
        MolangOp::PushString(blocking + 4),
        MolangOp::CallQuery(MolangCall {
            symbol: blocking + 1,
            arguments: 2,
        }),
        MolangOp::Not,
        MolangOp::Multiply,
        MolangOp::PushString(blocking + 2),
        MolangOp::PushString(blocking + 4),
        MolangOp::CallQuery(MolangCall {
            symbol: blocking + 1,
            arguments: 2,
        }),
        MolangOp::Multiply,
    ]);
    let mut order = symbols.into_iter().enumerate().collect::<Vec<_>>();
    order.sort_by(|(_, a), (_, b)| (a.kind, &a.identifier).cmp(&(b.kind, &b.identifier)));
    let mut remap = vec![0; order.len()];
    for (new, (old, _)) in order.iter().enumerate() {
        remap[*old] = new as u32;
    }
    for op in &mut ops {
        match op {
            MolangOp::LoadQuery(index)
            | MolangOp::LoadVariable(index)
            | MolangOp::StoreVariable(index)
            | MolangOp::PushString(index) => {
                *index = remap[*index as usize];
            }
            MolangOp::CallQuery(call) => call.symbol = remap[call.symbol as usize],
            _ => {}
        }
    }
    compiled.molang_symbols = order
        .into_iter()
        .map(|(_, symbol)| symbol)
        .collect::<Vec<_>>()
        .into_boxed_slice();
    compiled.molang_ops = ops.into_boxed_slice();
    compiled.molang_expressions = expressions.into_boxed_slice();
    compiled.animation_keyframes[0].expressions[0] = Some(predicate);
    let mut runtime = AttachablesRuntime::new(Arc::new(
        RuntimeEntityAssets::from_compiled(compiled).unwrap(),
    ));
    let key = ActorDataKey::FlagsTwo.wire_value();
    let shield = Some("minecraft:shield");
    for (is_blocking, off_hand, expected) in [
        (false, None, 0.0),
        (true, None, -1.0),
        (true, Some("minecraft:bow"), -1.0),
        (true, shield, 0.0),
    ] {
        let owner = crate::tests::actor_with_metadata(HashMap::from([
            // Sneak alone never overrides the authoritative q.blocking callback.
            (
                0,
                ActorMetadataValue::Flags(1 << ActorFlag::Sneaking.wire_value()),
            ),
            (
                key,
                ActorMetadataValue::FlagsExtended(
                    u64::from(is_blocking) << (ActorFlag::Blocking.wire_value() - 64),
                ),
            ),
        ]));
        let snapshot = runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &owner_rig(),
                AttachableAnimationInput {
                    first_person: true,
                    owner_main_hand: shield,
                    owner_off_hand: off_hand,
                    ..AttachableAnimationInput::default()
                },
            )
            .unwrap();
        assert_eq!(snapshot.pose[0].translation_scale[0], expected);
    }
}

/// Makes one bone's channel true when the rendered slot matches the supplied name.
fn slot_condition_fixture(name: &str) -> CompiledEntityAssets {
    let mut compiled = crate::test_support::compiled_fixture();
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols.insert(
        7,
        MolangSymbol {
            kind: MolangSymbolKind::Variable,
            identifier: "context.item_slot".into(),
        },
    );
    let expected_slot = symbols.len() as u32;
    symbols.push(MolangSymbol {
        kind: MolangSymbolKind::String,
        identifier: name.into(),
    });
    compiled.molang_symbols = symbols.into_boxed_slice();
    let mut ops = compiled.molang_ops.into_vec();
    for op in &mut ops {
        if let MolangOp::LoadVariable(index) | MolangOp::StoreVariable(index) = op
            && *index >= 7
        {
            *index += 1;
        }
    }
    let mut expressions = compiled.molang_expressions.into_vec();
    let selection = expressions.len() as u32;
    expressions.push(CompiledMolangExpression {
        first_op: ops.len() as u32,
        op_count: 3,
        max_stack: 2,
    });
    ops.extend([
        MolangOp::LoadVariable(7),
        MolangOp::PushString(expected_slot),
        MolangOp::Equal,
    ]);
    compiled.molang_ops = ops.into_boxed_slice();
    compiled.molang_expressions = expressions.into_boxed_slice();
    compiled.animation_keyframes[0].expressions[0] = Some(selection);
    compiled
}

#[test]
fn hand_context_is_a_string_for_shield_controller_selection() {
    let mut runtime = AttachablesRuntime::new(Arc::new(
        RuntimeEntityAssets::from_compiled(slot_condition_fixture("main_hand")).unwrap(),
    ));
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let main = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput {
                first_person: true,
                ..AttachableAnimationInput::default()
            },
        )
        .unwrap();
    assert!((main.pose[0].translation_scale[0] + 1.0).abs() < 1e-6);
    let off = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &owner_rig(),
            AttachableAnimationInput {
                first_person: true,
                off_hand: true,
                ..AttachableAnimationInput::default()
            },
        )
        .unwrap();
    assert_eq!(off.pose[0].translation_scale[0], 0.0);
}

#[test]
fn worn_slot_context_selects_the_native_model_binding() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    for (worn_slot, name) in [(0, "head"), (1, "torso"), (2, ""), (3, ""), (4, "body")] {
        let mut runtime = AttachablesRuntime::new(Arc::new(
            RuntimeEntityAssets::from_compiled(slot_condition_fixture(name)).unwrap(),
        ));
        let rig = runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &owner_rig(),
                AttachableAnimationInput {
                    worn: true,
                    worn_slot,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            (rig.pose[0].translation_scale[0] + 1.0).abs() < 1e-6,
            "slot {worn_slot}"
        );
    }
}

#[test]
fn standby_and_three_pulling_frames_choose_matching_geometry_texture_and_pose() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.geometries[0].bones[0].binding = Some("q.item_slot_to_bone_name(c.item_slot)".into());
    let mut symbols = compiled.symbols.into_vec();
    let mut geometries = compiled.geometries.into_vec();
    let mut sources = compiled.sources.into_vec();
    for frame in 1..4 {
        let mut geometry = geometries[0].clone();
        geometry.identifier = format!("geometry.item_frame_{frame}").into();
        geometry.bones[0].pivot = Some([scalar(0.0), scalar(frame as f32 * 3.0), scalar(0.0)]);
        symbols.insert(
            frame,
            EntityAssetSymbol {
                mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
                kind: EntityAssetKind::Geometry,
                identifier: geometry.identifier.clone(),
                source_index: 2,
                dependencies: Box::new([]),
            },
        );
        geometries.push(geometry);
        sources.push(EntityAssetSource {
            path: format!("textures/items/item_frame_{frame}.png").into(),
            source_bytes: 1,
            source_sha256: [1; 32],
        });
    }
    for frame in 1..4 {
        symbols.insert(
            6 + frame,
            EntityAssetSymbol {
                mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
                kind: EntityAssetKind::Texture,
                identifier: format!("textures/items/item_frame_{frame}").into(),
                source_index: 4 + frame as u32,
                dependencies: Box::new([]),
            },
        );
    }
    compiled.symbols = symbols.into_boxed_slice();
    compiled.sources = sources.into_boxed_slice();
    compiled.geometries = geometries.into_boxed_slice();
    compiled.rig_bindings[0].entity_symbol = 10;
    compiled.rig_bindings[0].render_controller = Some(5);
    let clip = compiled.animation_clips[0];
    let channel = compiled.animation_channels[0].clone();
    let keyframe = compiled.animation_keyframes[0];
    compiled.animation_clips = (0..4)
        .map(|frame| EntityAnimationClip {
            symbol: 4,
            first_channel: frame,
            geometry: Some(frame),
            ..clip
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    compiled.animation_channels = (0..4)
        .map(|frame| EntityAnimationChannel {
            bone_name: None,
            first_keyframe: frame,
            ..channel.clone()
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    compiled.animation_keyframes = vec![keyframe; 4].into_boxed_slice();
    let mut expressions = compiled.molang_expressions.into_vec();
    let mut ops = compiled.molang_ops.into_vec();
    for frame in 0..4 {
        expressions.push(CompiledMolangExpression {
            first_op: ops.len() as u32,
            op_count: 3,
            max_stack: 2,
        });
        ops.extend([
            MolangOp::LoadQuery(2),
            MolangOp::Push(scalar(frame as f32)),
            MolangOp::Equal,
        ]);
    }
    compiled.molang_expressions = expressions.into_boxed_slice();
    compiled.molang_ops = ops.into_boxed_slice();
    compiled.render.layers[0].geometry_count = 4;
    compiled.render.slots[0].candidate_count = 4;
    compiled.render.geometries = (0..4)
        .map(|frame| EntityRenderGeometry {
            condition: Some(4 + frame),
            geometry: frame,
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    compiled.render.candidates = (0..4)
        .map(|frame| EntityRenderCandidate {
            condition: Some(4 + frame),
            source: 4 + frame,
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let mut runtime = AttachablesRuntime::new(Arc::new(
        RuntimeEntityAssets::from_compiled(compiled).unwrap(),
    ));
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let names = [Box::<str>::from("rightitem")];
    let owner_rig = ActorRigSnapshot {
        attachments: None,
        bone_names: &names,
        ..owner_rig()
    };
    for frame in 0..4 {
        let snapshot = runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &owner_rig,
                AttachableAnimationInput {
                    first_person: true,
                    frame_alpha: 0.5,
                    animation_frame: frame,
                    use_elapsed_ticks: Some(5),
                    max_use_ticks: 100,
                    ..AttachableAnimationInput::default()
                },
            )
            .unwrap();
        let layer = &snapshot.render[0];
        assert_eq!(layer.source, 4 + frame);
        assert_eq!(layer.geometry.unwrap_or(snapshot.geometry), frame);
        let pose = if layer.geometry.is_some() {
            layer.pose.as_ref()
        } else {
            snapshot.pose
        };
        assert_eq!(pose.len(), 1);
        assert!((pose[0].translation_scale[0] + 1.0).abs() < 1e-6);
        let expected_y = frame as f32 * 3.0 - pose::MODEL_PART_ORIGIN_Y + 0.45;
        assert!((pose[0].translation_scale[1] - expected_y).abs() < 1e-6);
    }
}

/// Explicit local diagnostic: native packs and carriers never enter the test fixtures or git.
#[test]
fn downloaded_vanilla_attachables_evaluate_at_idle() {
    let Some(assets) = crate::test_support::entity_assets(
        "CINNABAR_ATTACHABLE_DIAGNOSTIC_CARRIER",
        "downloaded_vanilla_attachables_evaluate_at_idle",
    ) else {
        return;
    };
    let mut runtime = AttachablesRuntime::new(Arc::clone(&assets));
    let mut owner = crate::tests::actor_with_metadata(HashMap::new());
    owner.kind = ActorKind::Player {
        uuid: [0; 16],
        username: "diagnostic".into(),
    };
    for identifier in ["minecraft:bow", "minecraft:crossbow", "minecraft:shield"] {
        let snapshot = runtime
            .evaluate(
                identifier,
                &owner,
                &owner_rig(),
                AttachableAnimationInput {
                    first_person: true,
                    frame_alpha: 0.5,
                    ..AttachableAnimationInput::default()
                },
            )
            .expect("installed attachable must evaluate");
        assert!(!snapshot.pose.is_empty());
        assert!(!snapshot.render.is_empty());
        let geometry = &assets.geometries()[snapshot.geometry as usize];
        eprintln!(
            "{identifier}: geometry={} bones={:?} pose={:?} layers={:?}",
            geometry.identifier,
            snapshot.bone_names,
            snapshot.pose,
            snapshot
                .render
                .iter()
                .map(|layer| (
                    layer.geometry,
                    &assets.sources()[layer.source as usize].path
                ))
                .collect::<Vec<_>>()
        );
    }
}

/// Runs the installed pack's actual Shield controller and keyframes, without modifying a server.
#[test]
fn downloaded_shield_blocking_uses_authoritative_metadata_and_hand_priority() {
    let Some(assets) = crate::test_support::entity_assets(
        "CINNABAR_ATTACHABLE_DIAGNOSTIC_CARRIER",
        "downloaded_shield_blocking_uses_authoritative_metadata_and_hand_priority",
    ) else {
        return;
    };
    let mut runtime = AttachablesRuntime::new(assets);
    let mut owner = crate::tests::actor_with_metadata(HashMap::new());
    owner.kind = ActorKind::Player {
        uuid: [0; 16],
        username: "diagnostic".into(),
    };
    let mut sample = |blocking: bool, off_hand: bool, other_shield: bool| {
        runtime.clear();
        owner.metadata.insert(
            ActorDataKey::FlagsTwo.wire_value(),
            ActorMetadataValue::FlagsExtended(
                u64::from(blocking) << (ActorFlag::Blocking.wire_value() - 64),
            ),
        );
        let mut pose = Vec::new();
        for completed_tick in 1..=4 {
            let rig = ActorRigSnapshot {
                completed_tick,
                ..owner_rig()
            };
            pose = runtime
                .evaluate(
                    "minecraft:shield",
                    &owner,
                    &rig,
                    AttachableAnimationInput {
                        first_person: true,
                        off_hand,
                        owner_main_hand: Some("minecraft:shield"),
                        owner_off_hand: (off_hand || other_shield).then_some("minecraft:shield"),
                        ..AttachableAnimationInput::default()
                    },
                )
                .unwrap()
                .pose
                .to_vec();
        }
        pose
    };
    let main_idle = sample(false, false, false);
    let main_block = sample(true, false, false);
    assert_ne!(
        main_idle, main_block,
        "pack main-hand blocking keyframes must be selected"
    );
    assert_eq!(
        main_idle,
        sample(true, false, true),
        "offhand Shield takes blocking priority"
    );
    let off_idle = sample(false, true, false);
    assert_ne!(
        off_idle,
        sample(true, true, false),
        "pack offhand blocking keyframes must be selected"
    );
}

#[test]
fn offhand_keeps_owner_bow_queries_without_main_hand_charge_state() {
    let owner = AttachableAnimationInput {
        first_person: true,
        use_elapsed_ticks: Some(10),
        max_use_ticks: 100,
        animation_frame: 3,
        hand_charged: true,
        frame_alpha: 0.5,
        owner_main_hand: Some("minecraft:bow"),
        owner_off_hand: Some("minecraft:shield"),
        ..Default::default()
    };
    let off = owner.for_hand(true);
    assert_eq!(off.use_elapsed_ticks, owner.use_elapsed_ticks);
    assert_eq!(off.max_use_ticks, owner.max_use_ticks);
    assert_eq!(off.owner_main_hand, owner.owner_main_hand);
    assert!(off.off_hand);
    assert!(!off.hand_charged);
    assert_eq!(off.animation_frame, owner.animation_frame);
}

/// Runs the pinned shield's bow-retraction script and authored keyframes offline.
#[test]
fn downloaded_offhand_shield_retracts_while_owner_draws_bow() {
    let Some(assets) = crate::test_support::entity_assets(
        "CINNABAR_ATTACHABLE_DIAGNOSTIC_CARRIER",
        "downloaded_offhand_shield_retracts_while_owner_draws_bow",
    ) else {
        return;
    };
    let mut runtime = AttachablesRuntime::new(assets);
    let mut owner = crate::tests::actor_with_metadata(HashMap::new());
    owner.kind = ActorKind::Player {
        uuid: [0; 16],
        username: "diagnostic".into(),
    };
    let mut sample = |using: bool| {
        runtime.clear();
        let input = AttachableAnimationInput {
            first_person: true,
            use_elapsed_ticks: using.then_some(5),
            max_use_ticks: 100,
            owner_main_hand: Some("minecraft:bow"),
            owner_off_hand: Some("minecraft:shield"),
            ..Default::default()
        }
        .for_hand(true);
        let snapshot = runtime
            .evaluate("minecraft:shield", &owner, &owner_rig(), input)
            .unwrap();
        let bone = snapshot
            .bone_names
            .iter()
            .position(|name| name.as_ref() == "shield")
            .unwrap();
        snapshot.pose[bone].translation_scale[2]
    };
    // resource_pack/attachables/shield.entity.json:36-45; animations/shield.animation.json:17.
    assert!((sample(true) - sample(false) + 30.1).abs() < 0.001);
}

#[path = "worn_tests.rs"]
mod worn_tests;

#[test]
fn local_attachable_swing_samples_the_physics_fraction() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.rig_bindings[0].pre_animation = None;
    compiled.molang_symbols[7].identifier = "variable.attack_time".into();
    compiled.molang_ops[11] = MolangOp::LoadVariable(7);
    compiled.animation_keyframes[0].expressions = [Some(1), None, None];
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let mut runtime = AttachablesRuntime::new(assets);
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut rig = owner_rig();
    rig.item_animation[0].attack_time = 0.25;
    rig.item_animation[1].attack_time = 0.5;
    rig.java.local_swing_alpha = Some(0.75);
    for actor_alpha in [0.0, 0.25, 1.0] {
        let snapshot = runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &rig,
                AttachableAnimationInput {
                    first_person: true,
                    frame_alpha: actor_alpha,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!((snapshot.pose[0].translation_scale[0] + 0.4375).abs() < 1e-6);
    }
}
