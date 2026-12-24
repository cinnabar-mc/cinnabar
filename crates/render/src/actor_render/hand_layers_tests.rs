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
    let layers = split_spans(&mut spans, &manifest);
    assert_eq!(spans, [span(0, 1), span(1, 1)]);
    assert_eq!(layers, [span(2, 1), span(3, 1)]);

    let mut spans = vec![span(0, 2)];
    assert!(split_spans(&mut spans, &manifest[..2]).is_empty());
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
    let world_from_view = Mat4::from_translation(Vec3::new(120.0, 70.0, -30.0))
        * Mat4::from_rotation_y(0.7)
        * Mat4::from_rotation_x(-0.4);
    let view = projection(1.9);
    let (rows, [horizontal, vertical]) = placement(world_from_view, view, 1.2, 1.6);
    let point = Vec4::new(0.3, -0.4, -0.9, 1.0);
    let world = Vec3::from_array(rows.map(|row| Vec4::from_array(row).dot(point)));
    let mut clip = view * world_from_view.inverse() * world.extend(1.0);
    clip.x *= horizontal;
    clip.y *= vertical;
    let expected = projection(1.2) * point;
    assert!(
        (clip / clip.w - expected / expected.w).abs().max_element() < 1.0e-3,
        "{clip} {expected}"
    );
}
