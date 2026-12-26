//! Blending uses exact depth. Cutouts and additive particles retain emission order.

use super::ParticleView;
use crate::{EmptyWorld, ParticleSystem, SpawnRequest, event_tests::document};
use serde_json::json;

/// 32-bit positions are 1/64 block apart here.
const DEPTH: f32 = -150_000.0;

#[test]
fn only_blended_particles_sort_by_subpixel_depth() {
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
                if material == "particles_blend" {
                    [(DEPTH, -0.003), (DEPTH, 0.003)]
                } else {
                    remainders.map(|r| (DEPTH, r))
                },
                "{material}, spawned in the order {remainders:?}"
            );
        }
    }
}

#[test]
fn only_alpha_blending_needs_view_depth_order() {
    use super::tests::{EFFECT, view};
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
            if material == "particles_blend" {
                [-4.5, -4.0]
            } else {
                [-4.0, -4.5]
            },
            "{material}"
        );
    }
}
