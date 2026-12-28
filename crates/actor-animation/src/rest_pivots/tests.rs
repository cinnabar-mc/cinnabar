use super::*;
use crate::test_support::{SKIN_MODEL, scalar, skin_source};
use assets::{
    CompiledMolangExpression, EntityRenderGeometry, EntityRenderSlot, EntityRigGeometryBinding,
    MolangCall, MolangSymbol, MolangSymbolKind,
};
use protocol_ids::ActorFlag;

type Model = (Vec<RuntimeBone>, Vec<Box<str>>);

/// A model with a hand joint resting at `item`.
fn model(item: [f32; 3]) -> Model {
    let bone = |parent, pivot| RuntimeBone {
        parent,
        pivot,
        ..RuntimeBone::default()
    };
    (
        vec![bone(None, [5.0, 22.0, 0.0]), bone(Some(0), item)],
        vec!["rightarm".into(), "rightitem".into()],
    )
}

/// A model without a hand joint.
fn glow() -> Model {
    let (mut bones, mut names) = model(HAND);
    bones[0].pivot = [5.0, 21.0, 0.0];
    bones.pop();
    names.pop();
    (bones, names)
}

/// The body's hand joint.
const HAND: [f32; 3] = [6.0, 15.0, 1.0];
const GUN: [f32; 3] = [5.0, 13.0, -1.0];
const RIFLE: [f32; 3] = [5.0, 12.0, -1.0];

/// The hand joint a rig whose controllers name `models` reads, posing the body.
fn hand(models: &[Model]) -> [f32; 3] {
    pivots(models).pivot("rightItem").unwrap_or(HAND)
}

fn pivots(models: &[Model]) -> RestPivots {
    let own = model(HAND);
    RestPivots::of(
        (&own.0, &own.1),
        models.iter().map(|(bones, names)| (&**bones, &**names)),
    )
}

#[test]
fn the_last_distinct_controller_model_answers_rest_pivots() {
    assert_eq!(hand(&[]), HAND);
    assert_eq!(hand(&[model(GUN)]), GUN);
    assert_eq!(hand(&[model(HAND), model(GUN)]), GUN);
    assert_eq!(hand(&[model(GUN), model(HAND)]), HAND);
    assert_eq!(hand(&[model(GUN), model(HAND), model(RIFLE)]), RIFLE);
    // A model sharing an earlier skeleton adds none.
    assert_eq!(hand(&[model(GUN), model(RIFLE), model(GUN)]), RIFLE);
    assert_eq!(hand(&[model(HAND), model(GUN), model(HAND)]), GUN);
}

// Provisional: Bedrock reads 0 for a bone the answering model lacks.
#[test]
fn a_model_without_the_bone_leaves_it_to_an_earlier_one() {
    let pivots = pivots(&[model(GUN), glow()]);
    assert_eq!(pivots.pivot("rightitem"), Some(GUN));
    assert_eq!(pivots.pivot("rightarm"), Some([5.0, 21.0, 0.0]));
    assert_eq!(pivots.pivot("cape"), None);
}

/// The body's index in a [`store`]'s geometries, and the gun's.
const BODY_MODEL: u32 = 0;
const GUN_MODEL: u32 = 1;

/// Rigs that store their hand joint's rest height every tick. Each controller names one geometry,
/// and an entity's own geometry is the gun while it is a baby.
fn store(identifier: &str, controllers: [u32; 2]) -> ActorAnimationStore {
    query_store(identifier, controllers, "query.get_default_bone_pivot")
}

/// Builds a script sampling the hand joint or a locator on it.
fn query_store(identifier: &str, controllers: [u32; 2], query: &str) -> ActorAnimationStore {
    let mut compiled = crate::render_frame::tests::add_layer_geometry(
        crate::test_support::counting_random_compiled(identifier),
    );
    for (geometry, pivot) in compiled.geometries.iter_mut().zip([HAND, GUN]) {
        geometry.bones[0].pivot = Some(pivot.map(scalar));
        geometry.bones[0].locators = vec![assets::EntityGeometryLocator {
            name: "rightItem".into(),
            offset: [2.0, 18.0, -1.0].map(scalar),
            rotation: [scalar(0.0); 3],
            ignore_inherited_scale: false,
        }]
        .into();
    }
    let render = &mut compiled.render;
    render.layers[0].color = None;
    let mut layer = render.layers[0];
    layer.first_slot = 1;
    layer.first_geometry = 1;
    render.layers = vec![render.layers[0], layer].into();
    let slot = EntityRenderSlot {
        first_candidate: 1,
        ..render.slots[0]
    };
    render.slots = vec![render.slots[0], slot].into();
    render.candidates = vec![render.candidates[0]; 2].into();
    render.geometries = controllers
        .map(|geometry| EntityRenderGeometry {
            condition: None,
            geometry,
        })
        .into();
    for keyframe in &mut compiled.animation_keyframes {
        keyframe.expressions = [None; 3];
    }
    compiled.molang_symbols = [
        (MolangSymbolKind::Name, "wield"),
        (MolangSymbolKind::Query, query),
        (MolangSymbolKind::Query, "query.is_baby"),
        (MolangSymbolKind::Variable, "variable.height"),
        (MolangSymbolKind::String, "rightItem"),
    ]
    .map(|(kind, identifier)| MolangSymbol {
        kind,
        identifier: identifier.into(),
    })
    .into();
    compiled.molang_ops = [
        MolangOp::PushString(4),
        MolangOp::Push(scalar(1.0)),
        MolangOp::CallQuery(MolangCall {
            symbol: 1,
            arguments: 2,
        }),
        MolangOp::StoreVariable(3),
        MolangOp::Push(scalar(0.0)),
        MolangOp::LoadQuery(2),
        MolangOp::Truthy,
    ]
    .into();
    compiled.molang_expressions = [(0, 5, 2), (5, 2, 1)]
        .map(|(first_op, op_count, max_stack)| CompiledMolangExpression {
            first_op,
            op_count,
            max_stack,
        })
        .into();
    let baby = EntityRigGeometryBinding {
        geometry: GUN_MODEL,
        condition: Some(1),
        first_animation: compiled.rig_animations.len() as u32,
        animation_count: 0,
        ..compiled.rig_geometries[0]
    };
    compiled.rig_geometries = vec![compiled.rig_geometries[0], baby].into();
    compiled.rig_bindings[0].geometry_count = 2;
    ActorAnimationStore::with_assets(Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    ))
}

/// The height the actor's script reads through the query on its next tick.
fn read_height(
    store: &mut ActorAnimationStore,
    actor: &TestActor,
    context: &ActorTickContext,
) -> f32 {
    let actors = HashMap::from([(actor.runtime_id, actor.clone())]);
    store.advance_tick(&actors, None, None, true, true, |_| context.clone());
    let slot = store
        .layout
        .named_slot(store.assets.as_ref().unwrap(), "variable.height");
    let state = store.rigs.values().next().unwrap();
    state.variables.get(slot).unwrap()
}

#[test]
fn a_players_scripts_read_the_last_controllers_model_or_the_worn_skin() {
    let mut actor = crate::tests::actor_with_metadata(HashMap::new());
    actor.kind = ActorKind::Player {
        uuid: [1; 16],
        username: "Fixture".into(),
    };
    // The skin's joint rests at 12, unlike either pack model's.
    let skin = skin_source(&SKIN_MODEL.replace("body", "rightitem"));
    let worn = ActorTickContext {
        skin_geometry: Some(Arc::clone(&skin)),
        ..ActorTickContext::default()
    };
    for (controllers, bare, skinned) in [
        ([BODY_MODEL, GUN_MODEL], GUN[1], GUN[1]),
        ([GUN_MODEL, BODY_MODEL], HAND[1], 12.0),
    ] {
        let mut store = store("minecraft:player", controllers);
        store.request_skin_preparation(&skin);
        store.submit_skin_preparation();
        store.finish_skin_fixture_batch();
        store.insert(1, 0, &actor);
        let context = ActorTickContext::default();
        assert_eq!(read_height(&mut store, &actor, &context), bare);
        assert_eq!(read_height(&mut store, &actor, &worn), skinned);
    }
}

#[test]
fn rest_pivots_do_not_depend_on_the_geometry_an_entity_selects() {
    for (controllers, last) in [
        ([BODY_MODEL, GUN_MODEL], GUN[1]),
        ([GUN_MODEL, BODY_MODEL], HAND[1]),
    ] {
        let mut store = store("minecraft:test", controllers);
        let adult = TestActor::default();
        let baby = crate::tests::actor_with_metadata(HashMap::from([(
            0,
            ActorMetadataValue::Flags(1 << ActorFlag::Baby.wire_value()),
        )]));
        store.insert(1, 0, &baby);
        for (actor, geometry) in [(&baby, 1), (&adult, 0), (&baby, 1)] {
            let height = read_height(&mut store, actor, &ActorTickContext::default());
            let state = store.rigs.values().next().unwrap();
            assert_eq!(state.geometry_binding, geometry);
            assert_eq!(height, last, "{controllers:?} selecting {geometry}");
        }
    }
}

#[test]
fn root_locator_offset_reads_the_selected_models_pivot_relative_height() {
    let mut store = query_store(
        "minecraft:test",
        [BODY_MODEL; 2],
        "query.get_root_locator_offset",
    );
    let actor = TestActor::default();
    store.insert(1, 0, &actor);
    assert_eq!(
        read_height(&mut store, &actor, &ActorTickContext::default()),
        18.0 - HAND[1]
    );
}
