use render_model::{
    DroppedItemInstance, ItemMeshVertex, MAX_DROPPED_ITEM_INSTANCES, MAX_DYNAMIC_ITEM_VERTICES,
    WHITE_LAYER, dropped_item_transform,
};

use super::*;
use render_model::OPAQUE_WHITE;

#[test]
fn publish_caps_instances_and_keeps_models_until_the_revision_changes() {
    let mut scene = DroppedItemScene::default();
    let model = DroppedItemModel::Sprite(DroppedItemSprite {
        width: 1,
        height: 1,
        rgba8: Arc::from([255_u8; 4]),
    });
    let instance = DroppedItemInstance {
        model: 0,
        world_from_item: dropped_item_transform([0.0; 3], 0.0, 1.0),
        position_remainder: [0.0; 3],
        block_level: 0,
        sky_level: 15,
        overlay_rgba8: 0,
        glint: false,
    };
    let many = vec![instance; MAX_DROPPED_ITEM_INSTANCES + 5];
    let vertex = ItemMeshVertex {
        glint_scale: [0.0; 2],
        position: [0.0; 3],
        uv: [0.0; 2],
        normal: [0.0, 1.0, 0.0],
        layer: WHITE_LAYER,
        color: OPAQUE_WHITE,
    };
    let lines = vec![vertex; MAX_DYNAMIC_ITEM_VERTICES + 2];
    scene.publish(1, Arc::from([model]), &many, &lines, &[], f32::NAN);
    assert_eq!(scene.instance_count(), MAX_DROPPED_ITEM_INSTANCES);
    assert_eq!(scene.dynamic.len() % 3, 0);
    assert!(scene.dynamic.len() <= MAX_DYNAMIC_ITEM_VERTICES);
    assert_eq!(scene.daylight, 1.0);
    scene.publish(1, Arc::from([]), &many[..1], &[], &[], 0.5);
    assert_eq!(scene.models.len(), 1);
    scene.publish(2, Arc::from([]), &[], &[], &[], 0.5);
    assert!(scene.models.is_empty());
}

#[test]
fn transform_rotates_about_up_and_translates() {
    let rows = dropped_item_transform([1.0, 2.0, 3.0], std::f32::consts::FRAC_PI_2, 2.0);
    // Local +X maps to world -Z at a quarter turn.
    assert!(rows[0][0].abs() < 1e-6 && (rows[2][0] + 2.0).abs() < 1e-6);
    assert_eq!([rows[0][3], rows[1][3], rows[2][3]], [1.0, 2.0, 3.0]);
}

use render_model::DroppedItemSprite;

#[test]
fn empty_terrain_publications_keep_their_list_until_candidates_arrive() {
    let mut scene = DroppedItemScene::default();
    scene.publish_terrain_instances(7, &[]);
    let empty = Arc::clone(&scene.terrain_instances);
    scene.publish_terrain_instances(8, &[]);
    assert!(Arc::ptr_eq(&empty, &scene.terrain_instances));
    assert_eq!(scene.terrain_session_id, Some(8));
    let candidate = TerrainItemInstance {
        instance: DroppedItemInstance {
            model: 0,
            world_from_item: dropped_item_transform([0.0; 3], 0.0, 1.0),
            position_remainder: [0.0; 3],
            block_level: 0,
            sky_level: 15,
            overlay_rgba8: 0,
            glint: false,
        },
        visible: true,
        transitions: Arc::from([]),
    };
    scene.publish_terrain_instances(8, &[candidate]);
    assert_eq!(scene.terrain_instances.len(), 1);
    scene.publish_terrain_instances(8, &[]);
    assert!(scene.terrain_instances.is_empty());
}

#[test]
fn steady_empty_frames_publish_the_same_scene() {
    let mut scene = DroppedItemScene::default();
    scene.publish(1, Arc::from([]), &[], &[], &[], 1.0);
    scene.publish_terrain_instances(7, &[]);
    scene.set_glint(None, [0.1, 0.0, 1.0]);
    let before = scene.clone();
    scene.publish(1, Arc::from([]), &[], &[], &[], 1.0);
    scene.publish_terrain_instances(7, &[]);
    scene.set_glint(None, [0.2, 0.0, 1.0]);
    assert!(
        scene.publishes_same(&before),
        "with nothing drawn, only the glint clock moved"
    );

    let instance = DroppedItemInstance {
        model: 0,
        world_from_item: dropped_item_transform([0.0; 3], 0.0, 1.0),
        position_remainder: [0.0; 3],
        block_level: 0,
        sky_level: 15,
        overlay_rgba8: 0,
        glint: true,
    };
    scene.publish(1, Arc::from([]), &[instance], &[], &[], 1.0);
    assert!(!scene.publishes_same(&before));
    let drawn = scene.clone();
    scene.set_glint(None, [0.3, 0.0, 1.0]);
    assert!(
        !scene.publishes_same(&drawn),
        "a drawn glint animates with the clock"
    );
}

/// Equal contents keep every published list; any changed value replaces the lists it touches.
#[test]
fn settled_lists_keep_their_allocations_until_a_value_changes() {
    use render_model::TerrainItemTransition;

    let instance = DroppedItemInstance {
        model: 1,
        world_from_item: dropped_item_transform([1.0, 2.0, 3.0], 0.5, 1.0),
        position_remainder: [0.0; 3],
        block_level: 4,
        sky_level: 12,
        overlay_rgba8: 0,
        glint: false,
    };
    let vertex = ItemMeshVertex {
        glint_scale: [0.0; 2],
        position: [0.0; 3],
        uv: [0.0; 2],
        normal: [0.0, 1.0, 0.0],
        layer: WHITE_LAYER,
        color: OPAQUE_WHITE,
    };
    let candidate = TerrainItemInstance {
        instance,
        visible: false,
        transitions: Arc::from([TerrainItemTransition {
            key: world::SubChunkKey::new(0, 0, 0, 0),
            generation: 3,
            visible: true,
        }]),
    };
    type Lists = (
        Vec<DroppedItemInstance>,
        Vec<ItemMeshVertex>,
        Vec<DynamicLightRun>,
        Vec<TerrainItemInstance>,
    );
    type Change<'a> = (&'a str, &'a dyn Fn(&mut Lists));
    let mut lists: Lists = (
        vec![instance; 3],
        vec![vertex; 6],
        vec![DynamicLightRun {
            end: 6,
            block: 2,
            sky: 7,
        }],
        vec![candidate],
    );
    let mut scene = DroppedItemScene::default();
    let publish = |scene: &mut DroppedItemScene, lists: &Lists, scroll: f32| {
        let before = scene.clone();
        scene.publish(1, Arc::from([]), &lists.0, &lists.1, &lists.2, 1.0);
        scene.publish_terrain_instances(7, &lists.3);
        scene.set_glint(None, [scroll, 0.0, 1.0]);
        assert_eq!(*scene.instances, *lists.0);
        assert_eq!(*scene.dynamic, *lists.1);
        assert_eq!(*scene.dynamic_light, *lists.2);
        assert_eq!(*scene.terrain_instances, *lists.3);
        scene.publishes_same(&before)
    };
    assert!(!publish(&mut scene, &lists, 0.0));
    let changes: [Change; 14] = [
        ("model", &|l| l.0[2].model = 0),
        ("pose", &|l| l.0[1].world_from_item[2][3] += 0.5),
        ("remainder", &|l| l.0[1].position_remainder[2] = 0.004),
        ("block light", &|l| l.0[0].block_level = 5),
        ("sky light", &|l| l.0[0].sky_level = 0),
        ("overlay", &|l| l.0[2].overlay_rgba8 = 1),
        ("order", &|l| l.0.swap(0, 2)),
        ("count", &|l| l.0.truncate(2)),
        ("line vertex", &|l| l.1[5].position[1] = 1.0),
        ("line light", &|l| l.2[0].sky = 8),
        ("candidate", &|l| l.3[0].visible = true),
        ("transition", &|l| {
            Arc::make_mut(&mut l.3[0].transitions)[0].generation = 4;
        }),
        ("glint", &|l| l.0[1].glint = true),
        ("glint end", &|l| l.0[1].glint = false),
    ];
    for (name, change) in changes {
        assert!(publish(&mut scene, &lists, 0.5), "{name}: settled");
        change(&mut lists);
        assert!(!publish(&mut scene, &lists, 0.5), "{name} is published");
        let glints = lists.0.iter().any(|instance| instance.glint);
        assert_eq!(
            publish(&mut scene, &lists, 0.25),
            !glints,
            "{name}: only a glinting copy samples the scroll"
        );
        assert_eq!(publish(&mut scene, &lists, 0.5), !glints);
    }

    lists.0.clear();
    lists.3[0].instance.glint = true;
    assert!(!publish(&mut scene, &lists, 0.0));
    assert!(
        !publish(&mut scene, &lists, 0.25),
        "a hidden candidate may appear without a new scene, so its glint stays current"
    );
}
