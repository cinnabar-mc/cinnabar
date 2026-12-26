//! Items in culled holders through the real publication order: item publication, then the scene
//! that culls their holders.
use super::{
    beacon_tests::{commit, fixture, string},
    *,
};
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::{Entity, Quat, World};
use client_presentation::camera::FlyCamera;
use client_ui::ui_runtime::presentation::UiPresentationRuntime;
use protocol::WorldEvent;
use render_scene::shaderpack::ShaderPackRendering;

const EYE: Vec3 = Vec3::splat(8.5);
/// Item frames ahead of, behind and beside a camera at [`EYE`] looking down negative Z.
const AHEAD: [i32; 3] = [8, 8, 1];
const BEHIND: [i32; 3] = [8, 8, 14];
const BESIDE: [i32; 3] = [1, 8, 8];
const ITEM: &str = "minecraft:apple";

/// An item frame's network NBT holding one [`ITEM`].
fn frame_nbt() -> Vec<u8> {
    let mut out = vec![10, 0, 8];
    string("id", &mut out);
    string("ItemFrame", &mut out);
    out.push(10);
    string("Item", &mut out);
    out.push(8);
    string("Name", &mut out);
    string(ITEM, &mut out);
    out.push(1);
    string("Count", &mut out);
    out.extend([1, 0, 0]);
    out
}

/// One-pixel startup artwork for [`ITEM`].
fn presentation() -> UiPresentationRuntime {
    let sprite = assets::IconSprite {
        width: 1,
        height: 1,
        rgba8: Arc::from([200, 40, 40, 255]),
    };
    let entry = assets::IconEntry {
        identifier: ITEM.into(),
        metadata: 0,
        sprite: 0,
    };
    let catalog = assets::RuntimeIconCatalog::decode(
        &assets::encode_icon_catalog([5; 32], &[sprite], &[entry]).unwrap(),
    )
    .unwrap();
    UiPresentationRuntime::with_hud_and_icons(
        ui_engine::test_support::fixture_font(),
        client_ui::test_support::fixture_hud(),
        Arc::new(catalog),
    )
    .unwrap()
}

/// The actor publication world with three filled item frames and the block-entity scene.
fn framed_world() -> (World, Entity) {
    let mut source = fixture(0, EYE, false);
    let mut stream = source
        .resource_mut::<ClientWorld>()
        .session
        .take()
        .unwrap()
        .stream;
    let frame = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap()
    .iter()
    .find(|record| record.name.as_ref() == "minecraft:frame")
    .unwrap()
    .sequential_id;
    for position in [AHEAD, BEHIND, BESIDE] {
        commit(
            &mut stream,
            WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                dimension: 0,
                position,
                layer: 0,
                network_id: frame,
            }]),
        );
        commit(
            &mut stream,
            WorldEvent::BlockEntityUpdate(protocol::BlockEntityUpdateEvent {
                dimension: 0,
                position,
                nbt: frame_nbt(),
            }),
        );
    }
    let mut world = crate::runtime::network::actor_publication_test_world();
    world.resource_mut::<ClientWorld>().set_stream(stream);
    world.insert_resource(source.remove_resource::<BlockEntityFont>().unwrap());
    world.insert_resource(source.remove_resource::<BlockEntityRuntime>().unwrap());
    world.insert_resource(
        source
            .remove_resource::<render_scene::BlockEntitySceneResource>()
            .unwrap(),
    );
    world.init_resource::<render_scene::BlockEntityFrameResource>();
    world.init_resource::<render_scene::StaticItemPlacementsResource>();
    world.init_resource::<render_scene::CulledItemPlacementsResource>();
    world.init_resource::<render_scene::DroppedItemScene>();
    world.insert_resource(client_shell::ui_resources::UiPresentationResource(
        Box::new(presentation()),
    ));
    world.insert_resource(LocalViewPose::new(EYE, Quat::IDENTITY));
    let camera = world
        .query_filtered::<Entity, With<FlyCamera>>()
        .single(&world)
        .unwrap();
    face(&mut world, camera, 0.0);
    (world, camera)
}

/// Turns the camera at [`EYE`] to `yaw` radians.
fn face(world: &mut World, camera: Entity, yaw: f32) {
    *world.get_mut::<Transform>(camera).unwrap() =
        Transform::from_translation(EYE).with_rotation(Quat::from_rotation_y(yaw));
}

/// Publishes items and returns which of the ahead, behind and beside frames show theirs.
fn publish(world: &mut World) -> [bool; 3] {
    world
        .run_system_cached(crate::runtime::network::advance_actor_frame)
        .unwrap();
    world
        .run_system_cached(crate::runtime::network::prepare_actor_render_frame)
        .unwrap();
    let scene = world.resource::<render_scene::DroppedItemScene>();
    [AHEAD, BEHIND, BESIDE].map(|block| {
        let center = Vec3::from_array(block.map(|axis| axis as f32 + 0.5));
        scene.instances.iter().any(|instance| {
            let item = Vec3::from_array(instance.world_from_item.map(|row| row[3]));
            item.distance(center) < 1.0
        })
    })
}

/// Culls the holders for the camera the items were just published through.
fn cull(world: &mut World) {
    world.run_system_once(update_block_entity_scene).unwrap();
}

/// Turning the camera shows an item on the first publication, before its holder is culled again.
#[test]
fn turning_the_camera_shows_a_framed_item_without_a_missing_frame() {
    let (mut world, camera) = framed_world();
    cull(&mut world);
    assert_eq!(publish(&mut world), [true, false, false]);
    cull(&mut world);
    face(&mut world, camera, std::f32::consts::PI);
    assert_eq!(
        publish(&mut world),
        [true, true, false],
        "the item turned into view must show at once and one still out of view must not"
    );
    cull(&mut world);
    assert_eq!(publish(&mut world), [false, true, false]);
}

/// Enabling or disabling a shader pack never leaves items hidden by the other mode's culling.
#[test]
fn a_shader_pack_shows_items_culled_before_it_was_enabled() {
    let (mut world, camera) = framed_world();
    cull(&mut world);
    assert_eq!(publish(&mut world), [true, false, false]);
    world.entity_mut(camera).insert(ShaderPackRendering);
    assert_eq!(publish(&mut world), [true; 3], "enabled this frame");
    cull(&mut world);
    world.entity_mut(camera).remove::<ShaderPackRendering>();
    assert_eq!(publish(&mut world), [true; 3], "disabled this frame");
    cull(&mut world);
    assert_eq!(publish(&mut world), [true, false, false]);
}
