//! Items shown by frames, pots, campfires and overlays skip only frames that cannot draw them.
use super::*;
use bevy::{
    asset::Assets,
    camera::{RenderTarget, Viewport},
    image::Image,
    math::UVec2,
    prelude::{Camera, Camera3d, PerspectiveProjection, Projection, Transform},
    window::{PrimaryWindow, Window, WindowRef},
};
use glam::{Mat4, Vec3};
use render_model::{DroppedItemInstance, StaticItemPlacement, StaticItemPlacements};
use render_scene::StaticItemPlacementsResource;

const EYE: Vec3 = Vec3::new(0.5, 65.62, 0.5);
/// Distance from the eye's block to each wall that carries frames.
const WALL: i32 = 7;
const SHIELD: &str = assets::gui_item::SHIELD_IDENTIFIER;

/// One occupied frame; `block_pose` selects the cube route.
fn framed(
    identifier: &str,
    block: [i32; 3],
    outward: u8,
    degrees: f32,
    block_pose: bool,
) -> StaticItemPlacement {
    StaticItemPlacement {
        shield_pattern: None,
        trim: None,
        allow_block_models: block_pose || identifier == SHIELD,
        identifier: identifier.into(),
        metadata: 0,
        potted_block: None,
        carried_block: None,
        world_from_item: render_model::item_frame_item_transform(block, outward, degrees),
        world_from_block: Some(render_model::item_frame_block_transform(
            block, outward, degrees,
        )),
        light: (degrees == 0.0).then_some((15, 15)),
    }
}

/// A storage room around the eye: frames on every surface, potted plants, cooking food and
/// overlay items.
fn room(identifier: &str) -> Vec<StaticItemPlacement> {
    let mut placements = Vec::new();
    for along in -4_i32..=4 {
        for up in 0..3 {
            let turn = (along + up).rem_euclid(8) as f32 * 45.0;
            let cube = (along + up) % 2 == 0;
            let y = 64 + up;
            for (block, outward) in [
                ([along, y, WALL], 2),
                ([along, y, -WALL], 3),
                ([WALL, y, along], 4),
                ([-WALL, y, along], 5),
            ] {
                placements.push(framed(identifier, block, outward, turn, cube));
            }
        }
        placements.push(framed(identifier, [along, 64, 2], 1, 0.0, false));
        placements.push(framed(identifier, [along, 68, -2], 0, 45.0, true));
    }
    let bare = StaticItemPlacement {
        allow_block_models: false,
        world_from_block: None,
        light: None,
        ..framed(identifier, [0; 3], 2, 0.0, false)
    };
    for index in 0..8 {
        let block = [index - 4, 64, if index % 2 == 0 { 5 } else { -5 }];
        placements.push(StaticItemPlacement {
            potted_block: Some(1),
            world_from_item: render_model::dropped_item_transform(
                block.map(|axis| axis as f32 + 0.5),
                0.0,
                1.0,
            ),
            ..bare.clone()
        });
        let grill = render_model::block_matrix([index % 2 * 6 - 3, 64, 3], [0.5, 0.0, 0.5], 90.0)
            * Mat4::from_translation(Vec3::new(4.0, 7.5, (index / 2 * 2 - 3) as f32))
            * Mat4::from_scale(Vec3::splat(6.0))
            * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        placements.push(StaticItemPlacement {
            world_from_item: render_model::matrix_rows(grill),
            ..bare.clone()
        });
        placements.push(StaticItemPlacement {
            world_from_item: render_model::overlay_item_transform(
                block,
                2 + index as u8 % 4,
                12.0,
                2.0,
                -3.0,
                index % 2 == 0,
            )
            .unwrap(),
            ..bare.clone()
        });
    }
    placements
}

/// A 70 degree widescreen view with the client's reverse-depth infinite projection.
fn look(eye: Vec3, yaw_degrees: f32, pitch_degrees: f32) -> ActorCullView {
    let turn = Mat4::from_rotation_y(yaw_degrees.to_radians())
        * Mat4::from_rotation_x(pitch_degrees.to_radians());
    ActorCullView {
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            70_f32.to_radians(),
            16.0 / 9.0,
            0.05,
        ) * (Mat4::from_translation(eye) * turn).inverse(),
        camera_position: eye,
        max_distance: 100.0,
    }
}

/// One production publisher with its own cache and scene.
struct Client {
    world: World,
    publisher: SystemState<DroppedItemPublisher<'static, 'static>>,
}

impl Client {
    fn new(placements: Vec<StaticItemPlacement>) -> Self {
        let mut world = World::new();
        world.init_resource::<DroppedItemScene>();
        world.insert_resource(StaticItemPlacementsResource(StaticItemPlacements(
            placements,
        )));
        let quad = assets::ModelQuad {
            positions: [[36, 256, 36], [220, 256, 220], [220, 64, 220], [36, 64, 36]],
            uvs: [[0, 0], [4096, 0], [4096, 4096], [0, 4096]],
            material: 0,
            flags: assets::MODEL_QUAD_FLAG_TWO_SIDED,
        };
        world.insert_resource(ChunkTextureAssets::with_revision(
            Arc::new(potted_assets(&[255; 16 * 16 * 4], 16, 0, [quad; 2])),
            1,
        ));
        world.spawn(Camera3d::default());
        let publisher = SystemState::new(&mut world);
        Self { world, publisher }
    }

    /// Publishes one frame; `view` is the single camera, or `None` to retain every item.
    fn publish(
        &mut self,
        (icons, stream): (&UiPresentationRuntime, &WorldStream),
        view: Option<ActorCullView>,
    ) -> &DroppedItemScene {
        self.publisher.get_mut(&mut self.world).unwrap().publish(
            Some(icons),
            Some(stream),
            None,
            (None, view),
            Default::default(),
            (None, Default::default()),
        );
        self.world.resource()
    }
}

/// Whether every uploaded vertex of `instance` lies beyond one clip plane of `view`.
fn cannot_be_seen(
    view: &ActorCullView,
    mesh: &[render_model::ItemMeshVertex],
    instance: &DroppedItemInstance,
) -> bool {
    let clip: Vec<_> = mesh
        .iter()
        .map(|vertex| {
            let point = Vec3::from_array(vertex.position).extend(1.0);
            let world = instance
                .world_from_item
                .map(|row| glam::Vec4::from_array(row).dot(point));
            view.clip_from_world * Vec3::from_array(world).extend(1.0)
        })
        .collect();
    let planes: [fn(&glam::Vec4) -> f32; 6] = [
        |p| p.w + p.x,
        |p| p.w - p.x,
        |p| p.w + p.y,
        |p| p.w - p.y,
        |p| p.z,
        |p| p.w - p.z,
    ];
    planes
        .iter()
        .any(|distance| clip.iter().all(|point| distance(point) < 0.0))
}

/// Checks that `drawn` is `all` in order without items that `view` cannot show, and returns how
/// many were left out.
fn omitted_only_unseen(
    view: &ActorCullView,
    all: &DroppedItemScene,
    drawn: &DroppedItemScene,
) -> usize {
    assert_eq!(drawn.models, all.models, "hidden items keep their artwork");
    assert_eq!(drawn.models_revision, all.models_revision);
    let meshes: Vec<_> = all.models.iter().map(|model| model.mesh(64, 0)).collect();
    let mut kept = drawn.instances.iter().peekable();
    let mut omitted = 0;
    for instance in all.instances.iter() {
        if kept.next_if_eq(&instance).is_none() {
            let mesh = meshes[instance.model as usize].as_ref();
            let mesh = mesh.expect("a published item has geometry");
            assert!(cannot_be_seen(view, mesh, instance), "popped: {instance:?}");
            omitted += 1;
        }
    }
    assert_eq!(
        kept.next(),
        None,
        "surviving items keep their order and light"
    );
    omitted
}

#[test]
fn a_turning_camera_omits_only_items_outside_its_view() {
    let (mut icons, stream) = fixture(0);
    install(&mut icons, Some(160), true, 0);
    let (shield_icons, shield_stream) = shields::shield_fixture();
    for (identifier, client) in [
        (ITEM, (&icons, &stream)),
        (SHIELD, (&shield_icons, &shield_stream)),
    ] {
        let placements = room(identifier);
        let count = placements.len();
        let mut culled = Client::new(placements.clone());
        let mut unculled = Client::new(placements);
        let (mut omitted, mut total) = (0, 0);
        for eye in [EYE, EYE + Vec3::new(5.9, -1.0, -5.8)] {
            for pitch in [-75.0, 0.0, 40.0] {
                for yaw in (0..360).step_by(9) {
                    let view = look(eye, yaw as f32, pitch);
                    let all = unculled.publish(client, None);
                    assert!(all.instances.len() >= count);
                    let drawn = culled.publish(client, Some(view));
                    omitted += omitted_only_unseen(&view, all, drawn);
                    total += all.instances.len();
                }
            }
        }
        assert!(
            omitted * 2 > total,
            "{identifier}: most of a room is behind the camera, but only {omitted} of {total} \
             items were left out"
        );
    }
}

#[test]
fn moved_items_replaced_artwork_and_other_cameras_redraw_at_once() {
    let (mut icons, stream) = fixture(0);
    install(&mut icons, Some(90), false, 0);
    let ahead = framed(ITEM, [0, 65, -WALL], 3, 0.0, true);
    let behind = framed(ITEM, [0, 65, WALL], 2, 0.0, true);
    let mut client = Client::new(vec![behind.clone()]);
    let view = look(EYE, 0.0, 0.0);
    let shown = |scene: &DroppedItemScene| -> Vec<_> {
        let items = scene.instances.iter();
        items.map(|instance| instance.world_from_item).collect()
    };
    let source = (&icons, &stream);
    assert!(shown(client.publish(source, Some(view))).is_empty());
    let turned = look(EYE, 180.0, 0.0);
    assert_eq!(
        shown(client.publish(source, Some(turned))),
        [behind.world_from_item]
    );
    assert!(shown(client.publish(source, Some(view))).is_empty());
    client
        .world
        .resource_mut::<StaticItemPlacementsResource>()
        .0
        .0[0] = ahead.clone();
    assert_eq!(
        shown(client.publish(source, Some(view))),
        [ahead.world_from_item]
    );

    // A sprite whose edge touches the view can become a smaller cube that does not, and back.
    let hidden = (0..900)
        .map(|step| step as f32 * 0.1)
        .find(|yaw| shown(client.publish(source, Some(look(EYE, *yaw, 0.0)))).is_empty())
        .expect("turning away hides the frame");
    let edge = look(EYE, hidden - 0.1, 0.0);
    assert_eq!(shown(client.publish(source, Some(edge))).len(), 1);
    install(&mut icons, Some(90), true, 0);
    assert!(shown(client.publish((&icons, &stream), Some(edge))).is_empty());
    install(&mut icons, Some(90), false, 0);
    let source = (&icons, &stream);
    assert_eq!(shown(client.publish(source, Some(edge))).len(), 1);

    let away = look(EYE, 180.0, 0.0);
    assert!(shown(client.publish(source, Some(away))).is_empty());
    client.world.spawn(Camera3d::default());
    let every_view = shown(client.publish(source, Some(away)));
    assert!(every_view.contains(&ahead.world_from_item));
}

/// Each published copy with the artwork its slot holds, so caches with other slots compare equal.
fn artwork(scene: &DroppedItemScene) -> Vec<(DroppedItemModel, DroppedItemInstance)> {
    let copies = scene.instances.iter();
    copies
        .map(|copy| {
            let model = scene.models[copy.model as usize].clone();
            (model, DroppedItemInstance { model: 0, ..*copy })
        })
        .collect()
}

/// How often `client` has looked up the artwork of a placed item.
fn resolutions(client: &mut Client) -> usize {
    let publisher = client.publisher.get_mut(&mut client.world).unwrap();
    publisher.scratch.placed_models.resolutions
}

#[test]
fn a_turning_camera_looks_up_unchanged_artwork_once() {
    let (mut icons, stream) = fixture(0);
    install(&mut icons, Some(160), true, 0);
    let mut client = Client::new(room(ITEM));
    for _ in 0..3 {
        client.publish((&icons, &stream), Some(look(EYE, 0.0, 0.0)));
    }
    let settled = resolutions(&mut client);
    for yaw in 0..360 {
        client.publish((&icons, &stream), Some(look(EYE, yaw as f32, 0.0)));
    }
    assert_eq!(resolutions(&mut client), settled);
}

/// A client that has settled on its artwork publishes each change exactly as a new client does.
#[test]
fn settled_items_publish_changed_artwork_like_a_new_client() {
    type Change<'a> = (&'a str, &'a dyn Fn(&mut Vec<StaticItemPlacement>));
    let changes: [Change; 9] = [
        ("cube to sprite", &|items| {
            items[0].allow_block_models = false
        }),
        ("sprite to cube", &|items| {
            items[0].allow_block_models = true
        }),
        ("variant", &|items| items[1].metadata = 3),
        ("unknown item", &|items| {
            items[0].identifier = "test:missing".into();
        }),
        ("known item", &|items| items[0].identifier = ITEM.into()),
        ("potted plant", &|items| items[2].potted_block = Some(1)),
        ("missing plant", &|items| {
            items[2].potted_block = Some(u32::MAX);
        }),
        ("reordered", &|items| items.reverse()),
        ("removed", &|items| {
            items.pop();
        }),
    ];
    let (mut icons, _) = fixture(0);
    // No drop shares the cache, so only the placements themselves notice replaced slots.
    let stream = stream(false, 1);
    install(&mut icons, Some(160), true, 0);
    let mut placements = vec![
        framed(ITEM, [-1, 65, -WALL], 3, 0.0, true),
        framed(ITEM, [0, 65, -WALL], 3, 45.0, false),
        framed(ITEM, [1, 65, -WALL], 3, 90.0, false),
    ];
    let mut client = Client::new(placements.clone());
    let view = Some(look(EYE, 0.0, 0.0));
    let mut check = |icons: &UiPresentationRuntime, placements: &[StaticItemPlacement], name| {
        let source = (icons, &stream);
        client
            .world
            .resource_mut::<StaticItemPlacementsResource>()
            .0
            .0 = placements.to_vec();
        let expected = artwork(Client::new(placements.to_vec()).publish(source, view));
        for _ in 0..3 {
            assert_eq!(artwork(client.publish(source, view)), expected, "{name}");
        }
        expected
    };
    let mut before = check(&icons, &placements, "first frame");
    assert_eq!(before.len(), 3);
    for (name, change) in changes {
        change(&mut placements);
        let after = check(&icons, &placements, name);
        assert!(after != before || name == "variant", "{name} must show");
        before = after;
    }
    for placement in &mut placements {
        placement.potted_block = None;
        placement.allow_block_models = true;
    }
    before = check(&icons, &placements, "every item");
    for (color, cube) in [(Some(90), true), (Some(90), false), (None, false)] {
        install(&mut icons, color, cube, 0);
        let after = check(&icons, &placements, "session artwork");
        assert_ne!(after, before);
        before = after;
    }
}

/// The view Bevy draws from `eye` with a 70 degree projection reshaped to `size`.
fn drawn_view(eye: Vec3, yaw_degrees: f32, size: UVec2) -> ActorCullView {
    let mut projection = Projection::Perspective(PerspectiveProjection {
        fov: 70_f32.to_radians(),
        ..Default::default()
    });
    projection.update(size.x as f32, size.y as f32);
    let pose = Transform::from_translation(eye)
        .with_rotation(glam::Quat::from_rotation_y(yaw_degrees.to_radians()));
    ActorCullView {
        clip_from_world: projection.get_clip_from_view() * pose.to_matrix().inverse(),
        camera_position: eye,
        max_distance: 100.0,
    }
}

#[test]
fn a_camera_output_wider_than_the_window_keeps_items_at_its_edges() {
    let (mut icons, stream) = fixture(0);
    install(&mut icons, Some(90), true, 0);
    let source = (&icons, &stream);
    let mut unculled = Client::new(room(ITEM));
    let mut client = Client::new(room(ITEM));
    let window = Window::default();
    let full = window.physical_size();
    let wide = UVec2::new(full.x, full.y / 2);
    client.world.spawn((window, PrimaryWindow));
    let other_window = client.world.spawn(Window::default()).id();
    let mut images = Assets::<Image>::default();
    let [full_image, wide_image] = [full, wide].map(|size| {
        RenderTarget::Image(
            images
                .add(Image::new_target_texture(
                    size.x,
                    size.y,
                    render_scene::SCENE_COLOR_FORMAT,
                    None,
                ))
                .into(),
        )
    });
    client.world.insert_resource(images);
    let camera = client
        .world
        .query_filtered::<bevy::prelude::Entity, bevy::prelude::With<Camera3d>>()
        .single(&client.world)
        .unwrap();
    let letterbox = Viewport {
        physical_size: wide,
        ..Default::default()
    };
    let primary = RenderTarget::Window(WindowRef::Primary);
    for (viewport, target, size) in [
        (None, primary.clone(), full),
        (None, full_image, full),
        (Some(letterbox), primary, wide),
        (None, wide_image, wide),
        (
            None,
            RenderTarget::Window(WindowRef::Entity(other_window)),
            wide,
        ),
    ] {
        client.world.get_mut::<Camera>(camera).unwrap().viewport = viewport;
        client.world.entity_mut(camera).insert(target);
        let mut omitted = 0;
        for yaw in (0..360).step_by(9) {
            // Publication sees the window's shape before Bevy applies the camera's own output.
            let published = drawn_view(EYE, yaw as f32, full);
            let drawn = client.publish(source, Some(published));
            let all = unculled.publish(source, None);
            omitted += omitted_only_unseen(&drawn_view(EYE, yaw as f32, size), all, drawn);
        }
        assert_eq!(omitted > 0, size == full, "only a matching output culls");
    }
}
