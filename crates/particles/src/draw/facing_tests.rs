//! Particles beside the eye turn towards it alike, however far from the origin.

use super::ParticleView;
use crate::{
    EmptyWorld, ParticleSystem, SpawnRequest, event_tests::document, particle::offset_exact,
};
use serde_json::json;

/// 32-bit positions are 1/64 block apart here.
const FAR: [f32; 3] = [150_000.0, 64.0, -150_000.0];

/// The width and height axes of a particle a third of a block in front of the eye.
fn axes(mode: &str, origin: [f32; 3]) -> [[f32; 3]; 2] {
    let effect = document(
        json!({
            "minecraft:emitter_shape_point": {"direction": [1, 1, 0]},
            "minecraft:particle_initial_speed": 1,
            "minecraft:particle_appearance_billboard": {
                "size": [1, 1], "facing_camera_mode": mode
            }
        }),
        json!({}),
    );
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(&effect));
    system.set_camera(origin);
    let (position, position_remainder) = offset_exact(origin, [0.0; 3], [0.0031, 0.1, -0.0042]);
    system.spawn(&SpawnRequest {
        effect: "test:budget".into(),
        position,
        position_remainder,
        ..SpawnRequest::default()
    });
    system.tick(0.02, &EmptyWorld);
    let eye = origin.map(f64::from);
    let view = ParticleView {
        position: [eye[0] - 0.0057, eye[1], eye[2] + 0.3044],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    let drawn = system.build_draw(&view, &EmptyWorld).opaque;
    assert_eq!(drawn.len(), 1, "{mode}");
    [drawn[0].axis_x, drawn[0].axis_y].map(|[x, y, z, _]| [x, y, z])
}

#[test]
fn particles_beside_the_eye_are_turned_alike_near_and_far_from_the_origin() {
    for mode in [
        "lookat_xyz",
        "lookat_y",
        "lookat_direction",
        "direction_x",
        "direction_y",
    ] {
        let (near, far) = (axes(mode, [0.0; 3]), axes(mode, FAR));
        for (near, far) in near.iter().flatten().zip(far.iter().flatten()) {
            assert!((near - far).abs() < 1.0e-5, "{mode}: {near:?} {far:?}");
        }
    }
}
