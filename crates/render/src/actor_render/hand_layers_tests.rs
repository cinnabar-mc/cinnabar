use super::*;
use bevy::math::{Vec3, Vec4};

fn entry(runtime_id: u64) -> render_model::ActorDrawManifestEntry {
    render_model::ActorDrawManifestEntry {
        identity: render_model::ActorRenderIdentity {
            session_id: 1,
            dimension: 0,
            runtime_id,
            spawn_revision: std::num::NonZeroU64::MIN,
            ingress_sequence: 1,
            source_tick: Some(1),
            movement_revision: 1,
            pose_generation: render_api::PoseGeneration::new(1),
            layer: 0,
        },
        rig: render_model::EntityRigId(0),
        completed_tick: 1,
        reset_generation: 1,
        route: render_model::ActorRigRoute::Compiled,
        instance_index: 0,
        previous_bone_base: 0,
        current_bone_base: 0,
        bone_count: 1,
    }
}

fn span(first: u32, count: u32) -> ActorDrawSpan {
    ActorDrawSpan {
        material: 0,
        raster: Default::default(),
        page: 1,
        first,
        count,
        vertex_count: 36,
    }
}

/// A gun drawn with the hand leaves the scene's draws, even from a span it shares with an actor.
#[test]
fn hand_layers_leave_the_scene_spans() {
    let hand = render_model::hand::HAND_LAYER_RUNTIME_ID;
    let manifest = [entry(7), entry(8), entry(hand), entry(hand)];
    let mut spans = vec![span(0, 1), span(1, 2), span(3, 1)];
    let mut layers = Vec::new();
    split_spans(&mut spans, &manifest, &mut layers);
    assert_eq!(spans, [span(0, 1), span(1, 1)]);
    assert_eq!(layers, [span(2, 1), span(3, 1)]);

    let mut spans = vec![span(0, 2)];
    let capacity = layers.capacity();
    split_spans(&mut spans, &manifest[..2], &mut layers);
    assert!(layers.is_empty());
    assert_eq!(layers.capacity(), capacity);
    assert_eq!(spans, [span(0, 2)]);
}

/// A layer lands where the hand's own projection puts it, whatever the camera's position,
/// rotation and field of view.
#[test]
fn hand_layers_project_with_the_hand_field_of_view() {
    let projection = |fov: f32| {
        glam::camera::rh::proj::directx::perspective_infinite_reverse(
            fov,
            1.6,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        )
    };
    let point = Vec4::new(0.3, -0.4, -0.9, 1.0);
    let expected = projection(1.2) * point;
    for position in [Vec3::new(120.0, 70.0, -30.0), Vec3::splat(100_000.0)] {
        let world_from_view = Mat4::from_translation(position)
            * Mat4::from_rotation_y(0.7)
            * Mat4::from_rotation_x(-0.4);
        let view = projection(1.9);
        let (rows, [horizontal, vertical]) = placement(world_from_view, view, 1.2, 1.6);
        let clip = view * point * Vec4::new(horizontal, vertical, 1.0, 1.0);
        assert!(
            (clip / clip.w - expected / expected.w).abs().max_element() < 1.0e-6,
            "{position}: {clip} {expected}"
        );
        let lit = Vec3::from_array(rows.map(|row| Vec4::from_array(row).dot(point)));
        let world = (world_from_view * point).truncate();
        assert!(
            (lit - world).abs().max_element() <= position.max_element() * f32::EPSILON * 4.0,
            "{position}: {lit} {world}"
        );
    }
}

/// The production shader draws a layer's pixels alike near and far from spawn, where one step of
/// a world coordinate is wider than the model's detail and the eye lies beside its rounded place.
#[test]
fn hand_layers_draw_the_same_pixels_far_from_spawn() {
    use crate::{actor_raster, gpu_snapshot};
    let Some(gpu) =
        gpu_snapshot::Gpu::for_fixture("hand_layers_draw_the_same_pixels_far_from_spawn")
    else {
        return;
    };
    let plane = actor_raster::cube([16, 0, 16], true, true);
    let draw = |position: Vec3, eye: Vec3| {
        let world_from_view = Mat4::from_translation(position) * Mat4::from_rotation_y(0.7);
        // An identity projection reads the layer's camera space as clip space.
        let (rows, scale) = placement(
            world_from_view,
            Mat4::IDENTITY,
            std::f32::consts::FRAC_PI_2,
            1.0,
        );
        let class = MaterialClass::NEUTRAL.in_hand(rows, scale);
        let mut view = gpu_snapshot::view(world_from_view.inverse(), position);
        view[64..80].copy_from_slice(&Mat4::from_translation(-eye).to_cols_array());
        view[88..92].copy_from_slice(&eye.extend(1.0).to_array());
        actor_raster::raster_material_in_scene(
            &gpu,
            &plane,
            Default::default(),
            actor_raster::RasterScene {
                view: &view,
                // Faces the camera, turned so that every edge crosses pixels.
                world_from_actor: [
                    [0.9, 0.0, 0.3, 0.0],
                    [-0.3, 0.0, 0.9, 0.0],
                    [0.0, 1.0, 0.0, 0.5],
                ],
                texture_size: [2, 1],
                texels: &[[0, 255, 0, 255]; 2],
            },
            false,
            false,
            render_model::pack_actor_light(15, 15),
            0,
            0,
            &[],
            gpu_snapshot::RasterState {
                actor_class: Some(bytemuck::cast_slice(&[class]).to_vec()),
                ..Default::default()
            },
        )
    };
    let differing = |left: &[u8], right: &[u8]| {
        left.as_chunks::<4>()
            .0
            .iter()
            .zip(right.as_chunks::<4>().0)
            .filter(|(left, right)| left != right)
            .count()
    };
    let near = draw(Vec3::ZERO, Vec3::ZERO);
    let background = near[..4].repeat(near.len() / 4);
    assert!(
        differing(&near, &background) > 5_000,
        "the layer covers the view"
    );
    // Eighths of a step at each distance, which the fixture's coordinates add without rounding.
    for (distance, eye) in [
        (10_000.0, 1.0 / 8_192.0),
        (100_000.0, 1.0 / 1_024.0),
        (1_000_000.0, 1.0 / 128.0),
    ] {
        assert_eq!(
            differing(
                &draw(Vec3::splat(distance), Vec3::new(eye, -eye, eye)),
                &near
            ),
            0,
            "pixels moved {distance} blocks from spawn"
        );
    }
}
