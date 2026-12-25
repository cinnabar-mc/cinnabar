//! Static owners retain equipment and property inputs for their attachables.
use crate::{PropertyDefinition, PropertyKind};
use assets::{MolangCall, MolangOp, MolangSymbol, MolangSymbolKind};
use {super::*, simulation_clock::TICK_DURATION as ACTOR_TICK_DURATION};

/// Selects one animation from an owning-entity query with a single argument.
fn query_fixture(property: bool) -> Arc<RuntimeEntityAssets> {
    let mut compiled = owner_reference_tests::compiled_fixture(true);
    compiled.molang_symbols[1].identifier = if property {
        "query.property".into()
    } else {
        "query.has_armor_slot".into()
    };
    let argument = if property {
        let mut symbols = compiled.molang_symbols.into_vec();
        symbols.push(MolangSymbol {
            kind: MolangSymbolKind::String,
            identifier: "test:style".into(),
        });
        compiled.molang_symbols = symbols.into();
        MolangOp::PushString(4)
    } else {
        MolangOp::Push(assets::EntityGeometryScalar::new(0.0).unwrap())
    };
    compiled.molang_ops = [
        MolangOp::LoadVariable(3),
        MolangOp::Arrow(4),
        argument,
        MolangOp::CallQuery(MolangCall {
            symbol: 1,
            arguments: 1,
        }),
    ]
    .into();
    compiled.molang_expressions[0].op_count = 4;
    compiled.molang_expressions[0].max_stack = 1;
    Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap())
}

/// Completes a non-animated owner tick so equipment queries cannot rely on a pose frame.
fn owner_store(
    assets: &Arc<RuntimeEntityAssets>,
    owner: &TestActor,
    context: &ActorTickContext,
) -> ActorAnimationStore {
    let mut store = ActorAnimationStore::with_assets(Arc::clone(assets));
    let lifetime = tests::owner_rig().actor;
    let state = resolve_binding(assets, &store.layout, owner, 0, 0).unwrap();
    store.rigs.insert(lifetime, state);
    store.runtime_to_lifetime.insert(owner.runtime_id, lifetime);
    store.evaluate_tick(
        &HashMap::from([(owner.runtime_id, owner.clone())]),
        None,
        None,
        PoseStep::Tick {
            evaluate: false,
            reset_motion_history: true,
        },
        |_| context.clone(),
    );
    store
}

#[test]
fn cached_attachable_visibility_tracks_changed_offhand_use_duration() {
    let mut compiled = owner_reference_tests::compiled_fixture(true);
    compiled.rig_geometries[0].animation_count = 0;
    compiled.rig_animations = Box::new([]);
    compiled.render.layers[0].condition = Some(0);
    compiled.molang_symbols[1].identifier = "query.item_remaining_use_duration".into();
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols.push(MolangSymbol {
        kind: MolangSymbolKind::String,
        identifier: "off_hand".into(),
    });
    compiled.molang_symbols = symbols.into();
    compiled.molang_ops = [
        MolangOp::PushString(4),
        MolangOp::Push(assets::EntityGeometryScalar::new(1.0).unwrap()),
        MolangOp::CallQuery(MolangCall {
            symbol: 1,
            arguments: 2,
        }),
        MolangOp::Push(assets::EntityGeometryScalar::new(0.75).unwrap()),
        MolangOp::Greater,
    ]
    .into();
    compiled.molang_expressions[0].op_count = 5;
    compiled.molang_expressions[0].max_stack = 2;
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(Arc::clone(&assets));
    let input = AttachableAnimationInput {
        use_elapsed_ticks: Some(5),
        max_use_ticks: 25,
        ..Default::default()
    };
    for (duration, expected) in [(20, true), (20, true), (40, false)] {
        let context = ActorTickContext {
            off_hand_max_use_ticks: duration,
            ..Default::default()
        };
        let store = owner_store(&assets, &owner, &context);
        let rig = store.snapshots().next().unwrap();
        let visible = runtime
            .evaluate("minecraft:test_item", &owner, &rig, input)
            .is_some_and(|pose| !pose.render.is_empty());
        assert_eq!(visible, expected);
    }
}

/// The stock trident raises on its use clock or its owner's native brandish.
#[test]
fn a_held_trident_is_evaluated_again_only_when_its_owner_brandishes_it() {
    let scalar = crate::test_support::scalar;
    let mut compiled = owner_reference_tests::compiled_fixture(true);
    compiled.molang_symbols[1].identifier = "query.main_hand_item_use_duration".into();
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols.push(MolangSymbol {
        kind: MolangSymbolKind::Variable,
        identifier: assets::entity::EngineVariable::IsBrandishingSpear
            .name()
            .into(),
    });
    compiled.molang_symbols = symbols.into();
    compiled.molang_ops = [
        MolangOp::LoadQuery(1),
        MolangOp::Push(scalar(0.0)),
        MolangOp::Greater,
        MolangOp::JumpIfTrue(9),
        MolangOp::LoadVariable(3),
        MolangOp::Arrow(7),
        MolangOp::LoadVariable(4),
        MolangOp::Truthy,
        MolangOp::Jump(10),
        MolangOp::Push(scalar(1.0)),
    ]
    .into();
    compiled.molang_expressions[0].op_count = 10;
    compiled.molang_expressions[0].max_stack = 2;
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let mut context = ActorTickContext {
        main_hand: Some("minecraft:trident".into()),
        ..Default::default()
    };
    context.held_item_facts[0]
        .traits
        .insert(assets::facts::ItemTraits::TRIDENT);
    let mut owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut runtime = AttachablesRuntime::new(Arc::clone(&assets));
    // Target -1 brandishes without satisfying `query.has_target`, so only the brandish changes.
    for (target, raised, evaluations) in [
        (0, 0.0, 1),
        (0, 0.0, 1),
        (-1, -16.0, 2),
        (-1, -16.0, 2),
        (0, 0.0, 3),
    ] {
        owner.metadata.insert(
            protocol_ids::ActorDataKey::Target.wire_value(),
            ActorMetadataValue::Long(target),
        );
        let store = owner_store(&assets, &owner, &context);
        let rig = store.snapshots().next().unwrap();
        let held = runtime
            .evaluate("minecraft:test_item", &owner, &rig, Default::default())
            .unwrap();
        assert_eq!(held.pose[0].translation_scale[0], raised, "target {target}");
        assert_eq!(runtime.commits, evaluations, "target {target}");
    }
}

/// Reads the owning-entity predicate through an actual worn animation weight.
fn translation(property: bool, context: &ActorTickContext, owner: &TestActor) -> f32 {
    let assets = query_fixture(property);
    let store = owner_store(&assets, owner, context);
    let owner_rig = store.snapshots().next().unwrap();
    let mut runtime = AttachablesRuntime::new(assets);
    runtime
        .evaluate(
            "minecraft:test_item",
            owner,
            &owner_rig,
            AttachableAnimationInput {
                worn: true,
                ..Default::default()
            },
        )
        .unwrap()
        .pose[0]
        .translation_scale[0]
}

#[test]
fn worn_attachable_reads_its_static_owners_armour() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut context = ActorTickContext::default();
    assert_eq!(translation(false, &context, &owner), 0.0);
    context.armor[0] = Some(crate::tick::WornArmor {
        item: Arc::from("test:helmet"),
        fact: assets::facts::ItemFact::default(),
        dye_rgb: None,
    });
    assert_eq!(translation(false, &context, &owner), -16.0);
}

#[test]
fn worn_attachable_reads_its_static_owners_synced_property() {
    let mut owner = crate::tests::actor_with_metadata(HashMap::new());
    let context = ActorTickContext {
        properties: Some(Arc::from([PropertyDefinition {
            name: "test:style".into(),
            kind: PropertyKind::Number,
            default: 0.0,
        }])),
        ..Default::default()
    };
    assert_eq!(translation(true, &context, &owner), 0.0);
    owner.int_properties.insert(0, 1);
    assert_eq!(translation(true, &context, &owner), -16.0);
}

#[test]
fn worn_attachable_recognizes_its_local_player_owner() {
    let mut compiled = owner_reference_tests::compiled_fixture(true);
    compiled.molang_symbols[1].identifier = "query.is_local_player".into();
    compiled.molang_ops = [
        MolangOp::LoadVariable(3),
        MolangOp::Arrow(3),
        MolangOp::LoadQuery(1),
    ]
    .into();
    compiled.molang_expressions[0].op_count = 3;
    compiled.molang_expressions[0].max_stack = 1;
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let mut owner = crate::tests::actor_with_metadata(HashMap::new());
    owner.kind = protocol::ActorKind::Player {
        uuid: [0; 16],
        username: "fixture".into(),
    };
    let context = ActorTickContext {
        is_local_player: true,
        ..Default::default()
    };
    let store = owner_store(&assets, &owner, &context);
    let rig = store.snapshots().next().unwrap();
    let mut runtime = AttachablesRuntime::new(assets);
    let worn = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &rig,
            AttachableAnimationInput {
                worn: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(worn.pose[0].translation_scale[0], -16.0);
}

#[test]
fn attachable_render_delta_does_not_reuse_owner_tick_batches() {
    let mut compiled = owner_reference_tests::compiled_fixture(true);
    compiled.molang_symbols[1].identifier = "query.delta_time".into();
    compiled.molang_ops = [MolangOp::LoadQuery(1)].into();
    compiled.molang_expressions[0].op_count = 1;
    compiled.molang_expressions[0].max_stack = 1;
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    for elapsed in [0, 4] {
        let context = ActorTickContext {
            animation_elapsed_ticks: Some(elapsed),
            ..Default::default()
        };
        let store = owner_store(&assets, &owner, &context);
        let rig = store.snapshots().next().unwrap();
        for delta_seconds in [None, Some(0.01), Some(0.035)] {
            let mut runtime = AttachablesRuntime::new(Arc::clone(&assets));
            let worn = runtime
                .evaluate(
                    "minecraft:test_item",
                    &owner,
                    &rig,
                    AttachableAnimationInput {
                        worn: true,
                        delta_seconds,
                        ..Default::default()
                    },
                )
                .unwrap();
            let expected = -16.0 * delta_seconds.unwrap_or(ACTOR_TICK_DURATION.as_secs_f32());
            assert!(
                (worn.pose[0].translation_scale[0] - expected).abs() < 0.00001,
                "owner batch {elapsed}, render delta {delta_seconds:?}: expected {expected}, got {}",
                worn.pose[0].translation_scale[0]
            );
        }
    }
}
