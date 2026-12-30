//! Translucent particles use exact view depth. Cutouts retain emission order.

use super::{
    ParticleView,
    tests::{EFFECT, view},
};
use crate::{EmptyWorld, ParticleSystem, SpawnRequest, event_tests::document};
use serde_json::json;

/// 32-bit positions are 1/64 block apart here.
const DEPTH: f32 = -150_000.0;

#[test]
fn translucent_particles_sort_by_subpixel_depth() {
    let view = ParticleView {
        position: [0.0, 0.0, f64::from(DEPTH) + 4.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    let effect = String::from_utf8(document(json!({}), json!({}))).unwrap();
    for material in ["particles_alpha", "particles_blend", "particles_add"] {
        for remainders in [[0.003, -0.003], [-0.003, 0.003]] {
            let mut system = ParticleSystem::default();
            assert!(system.register_effect(effect.replace("particles_alpha", material).as_bytes()));
            system.set_camera([0.0, 0.0, DEPTH]);
            for remainder in remainders {
                system.spawn(&SpawnRequest {
                    effect: "test:budget".into(),
                    position: [0.0, 0.0, DEPTH],
                    position_remainder: [0.0, 0.0, remainder],
                    ..SpawnRequest::default()
                });
            }
            system.tick(0.02, &EmptyWorld);
            let lists = system.build_draw(&view, &EmptyWorld);
            let drawn: Vec<_> = [lists.opaque, lists.blend, lists.add]
                .concat()
                .iter()
                .map(|particle| (particle.center_light[2], particle.center_remainder()[2]))
                .collect();
            assert_eq!(
                drawn,
                if material == "particles_alpha" {
                    remainders.map(|r| (DEPTH, r))
                } else {
                    [(DEPTH, -0.003), (DEPTH, 0.003)]
                },
                "{material}, spawned in the order {remainders:?}"
            );
        }
    }
}

#[test]
fn translucent_particles_sort_by_view_depth_instead_of_distance() {
    for material in ["particles_blend", "particles_add", "particles_alpha"] {
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(EFFECT.replace("particles_alpha", material).as_bytes()));
        for position in [[3.0, 0.0, -4.0], [0.0, 0.0, -4.5]] {
            system.spawn(&SpawnRequest {
                effect: "minecraft:quad".into(),
                position,
                ..SpawnRequest::default()
            });
        }
        system.tick(0.02, &EmptyWorld);
        let lists = system.build_draw(&view(), &EmptyWorld);
        let depths = lists
            .blend
            .iter()
            .chain(&lists.add)
            .chain(&lists.opaque)
            .map(|particle| particle.center_light[2])
            .collect::<Vec<_>>();
        assert_eq!(
            depths,
            if material == "particles_alpha" {
                [-4.0, -4.5]
            } else {
                [-4.5, -4.0]
            },
            "{material}"
        );
    }
}

#[test]
fn additive_indices_form_one_contiguous_run_in_view_depth_order() {
    let mut system = ParticleSystem::default();
    let effect = EFFECT.replace("particles_alpha", "particles_add");
    assert!(system.register_effect(effect.as_bytes()));
    for z in [-3.0, -7.0, -2.0, -6.0, -4.0, -5.0] {
        system.spawn(&SpawnRequest {
            effect: "minecraft:quad".into(),
            position: [0.0, 0.0, z],
            ..SpawnRequest::default()
        });
    }
    system.tick(0.02, &EmptyWorld);
    let lists = system.build_draw(&view(), &EmptyWorld);

    // The renderer can merge adjacent depths only when their GPU indices are consecutive.
    let mut indices: Vec<_> = (0..lists.add.len()).collect();
    let z = |i: usize| lists.add[i].center_light[2];
    indices.sort_by(|&a, &b| z(a).total_cmp(&z(b)));
    assert_eq!(indices, [0, 1, 2, 3, 4, 5]);
}

#[test]
fn retained_depth_order_rechecks_camera_turns_and_emission_ties() {
    let mut system = ParticleSystem::default();
    let effect = EFFECT.replace("particles_alpha", "particles_blend");
    assert!(system.register_effect(effect.as_bytes()));
    for x in [-0.5, 0.5] {
        system.spawn(&SpawnRequest {
            effect: "minecraft:quad".into(),
            position: [x, 0.0, -4.0],
            ..Default::default()
        });
    }
    system.tick(0.02, &EmptyWorld);
    for (turn, first) in [
        (0.1, 0.5),
        (0.2, 0.5),
        (0.0, -0.5),
        (-0.1, -0.5),
        (0.1, 0.5),
    ] {
        let mut camera = view();
        camera.forward = [turn, 0.0, -1.0];
        let lists = system.build_draw(&camera, &EmptyWorld);
        assert_eq!(lists.blend.len(), 2);
        assert_eq!(lists.blend[0].center_light[0], first);
    }
}
