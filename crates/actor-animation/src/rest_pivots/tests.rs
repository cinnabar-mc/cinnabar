use super::*;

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

const HAND: [f32; 3] = [6.0, 15.0, 1.0];
const GUN: [f32; 3] = [5.0, 13.0, -1.0];
const RIFLE: [f32; 3] = [5.0, 12.0, -1.0];

fn hand(models: &[Model]) -> Option<[f32; 3]> {
    pivots(models).pivot("rightItem")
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
    assert_eq!(hand(&[]), None);
    assert_eq!(hand(&[model(GUN)]), Some(GUN));
    assert_eq!(hand(&[model(GUN), model(RIFLE)]), Some(RIFLE));
    // A model sharing an earlier skeleton adds none.
    assert_eq!(hand(&[model(GUN), model(RIFLE), model(GUN)]), Some(RIFLE));
    assert_eq!(hand(&[model(GUN), model(HAND)]), Some(GUN));
}

#[test]
fn a_model_without_the_bone_leaves_it_to_an_earlier_one() {
    let pivots = pivots(&[model(GUN), glow()]);
    assert_eq!(pivots.pivot("rightitem"), Some(GUN));
    assert_eq!(pivots.pivot("rightarm"), Some([5.0, 21.0, 0.0]));
    assert_eq!(pivots.pivot("cape"), None);
}

#[test]
fn a_controllers_own_model_sets_the_players_rest_pivots() {
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:player");
    let mut gun = compiled.geometries[0].clone();
    gun.identifier = "geometry.layer".into();
    gun.bones[0].pivot = Some([5.0, 13.0, -1.0].map(crate::test_support::scalar));
    let mut symbols = compiled.symbols.into_vec();
    symbols.insert(
        2,
        assets::EntityAssetSymbol {
            kind: assets::EntityAssetKind::Geometry,
            identifier: gun.identifier.clone(),
            source_index: gun.source_index,
            dependencies: Box::new([]),
            mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
        },
    );
    compiled.symbols = symbols.into();
    compiled.geometries = vec![compiled.geometries[0].clone(), gun].into();
    *compiled.rig_bindings[0].render_controller.as_mut().unwrap() += 1;
    compiled.animation_clips[0].symbol += 1;
    compiled.render.layers[0].geometry_count = 2;
    compiled.render.geometries = [(Some(1), 0), (None, 1)]
        .map(|(condition, geometry)| assets::EntityRenderGeometry {
            condition,
            geometry,
        })
        .into();
    let mut actor = crate::tests::actor_with_metadata(HashMap::new());
    actor.kind = ActorKind::Player {
        uuid: [1; 16],
        username: "Fixture".into(),
    };
    let mut store = ActorAnimationStore::with_assets(Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    ));
    store.insert(1, 0, &actor);
    let state = store.rigs.values().next().unwrap();
    let name = state.posed_bone_names()[0].clone();
    assert_eq!(
        state.layer_models.rest_pivots.pivot(&name).unwrap()[1],
        13.0
    );
    assert_ne!(state.posed_bones()[0].pivot[1], 13.0);
}
