use super::*;
use crate::{emitter::SpawnRequest, world::EmptyWorld};

/// Builds matching mixed materials with a render expression that consumes random values.
fn system(count: usize) -> ParticleSystem {
    let mut system = ParticleSystem::default();
    for material in ["particles_alpha", "particles_blend", "particles_add"] {
        let id = format!("test:{material}");
        let effect = tests::EFFECT
            .replace("minecraft:quad", &id)
            .replace("particles_alpha", material)
            .replace("0.5,0.25", "\"math.random(0.2,0.5)\",0.25");
        assert!(system.register_effect(effect.as_bytes()));
        for index in 0..count {
            system.spawn(&SpawnRequest {
                effect: id.clone(),
                position: [0.0, 0.0, -3.0 - index as f32 * 0.01],
                ..Default::default()
            });
        }
    }
    system.tick(0.02, &EmptyWorld);
    system
}

#[test]
fn guarded_cone_matches_the_full_test_and_culling_preserves_live_particles() {
    let mut view = tests::view();
    for angle in [0.0, 1.0, std::f32::consts::FRAC_PI_2] {
        view.half_diagonal = angle;
        let limit = view.cos_limit();
        for z in [-128.0, -2.0, 0.0, 2.0, 2.0001, 128.0, 128.01] {
            for x in [-15.0, 0.0, 15.0] {
                let relative = [x, 0.0, z];
                let squared = dot(relative, relative);
                let expected = !(squared > MAX_DRAW_DISTANCE * MAX_DRAW_DISTANCE
                    || (squared > 4.0 && dot(relative, view.forward) < limit * squared.sqrt()));
                assert_eq!(particle_may_draw(&view, limit, relative), expected);
            }
        }
    }
    let mut culled = system(4);
    let mut reference = system(4);
    for position in [[0.0, 0.0, -10.0], [0.0, 0.0, 150.0]] {
        let hidden = ParticleView {
            position,
            ..tests::view()
        };
        let draw = culled.build_draw(&hidden, &EmptyWorld);
        assert!(draw.opaque.is_empty() && draw.blend.is_empty() && draw.add.is_empty());
        culled.tick(0.02, &EmptyWorld);
        reference.tick(0.02, &EmptyWorld);
    }
    assert_eq!(culled.live_particles(), reference.live_particles());
    let actual = culled.build_draw(&tests::view(), &EmptyWorld);
    let expected = reference.build_draw(&tests::view(), &EmptyWorld);
    for (a, b) in [
        (actual.opaque, expected.opaque),
        (actual.add, expected.add),
        (actual.blend, expected.blend),
    ] {
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&a),
            bytemuck::cast_slice::<_, u8>(&b)
        );
    }
}

#[test]
fn reused_output_matches_fresh_lists_through_count_and_visibility_changes() {
    let mut fresh = system(32);
    let mut reused = system(32);
    let mut output = DrawLists::default();
    let mut pointers = None;
    for limit in [128.0, 4.0, 128.0, 0.0, 128.0] {
        let hide = |low: [f32; 3], _| low[2] < -limit;
        let expected = fresh.build_draw_with_visibility(&tests::view(), &EmptyWorld, hide);
        reused.build_draw_into_with_visibility(&tests::view(), &EmptyWorld, hide, &mut output);
        for (expected, actual) in [
            (&expected.opaque, &output.opaque),
            (&expected.blend, &output.blend),
            (&expected.add, &output.add),
        ] {
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(expected),
                bytemuck::cast_slice::<_, u8>(actual)
            );
        }
        assert_eq!(expected.cave_hidden, output.cave_hidden);
        assert_eq!(expected.light_lookups, output.light_lookups);
        assert_eq!(expected.light_cache_hits, output.light_cache_hits);
        let current = [
            output.opaque.as_ptr(),
            output.blend.as_ptr(),
            output.add.as_ptr(),
        ];
        assert_eq!(*pointers.get_or_insert(current), current);
    }
}

#[test]
fn retained_particle_output_trims_only_after_sustained_lower_counts() {
    let mut system = system(64);
    let mut output = DrawLists::default();
    system.build_draw_into_with_visibility(&tests::view(), &EmptyWorld, |_, _| false, &mut output);
    let capacities = [
        output.opaque.capacity(),
        output.blend.capacity(),
        output.add.capacity(),
    ];
    for frame in 1..=render_model::CapacityRetention::SHRINK_AFTER {
        system.build_draw_into_with_visibility(
            &tests::view(),
            &EmptyWorld,
            |_, _| true,
            &mut output,
        );
        let actual = [
            output.opaque.capacity(),
            output.blend.capacity(),
            output.add.capacity(),
        ];
        assert_eq!(
            actual,
            if frame == render_model::CapacityRetention::SHRINK_AFTER {
                [0; 3]
            } else {
                capacities
            }
        );
    }
}

#[test]
fn only_translucent_instances_enter_the_depth_sort() {
    let mut system = system(16);
    let lists = system.build_draw(&tests::view(), &EmptyWorld);
    assert_eq!(
        [lists.opaque.len(), lists.blend.len(), lists.add.len()],
        [16; 3]
    );
    assert_eq!(
        system.draw_scratch.order.len(),
        lists.blend.len() + lists.add.len()
    );
    assert_eq!(std::mem::size_of_val(&system.draw_scratch.order[0]), 8);
}

#[test]
fn burst_storage_ages_through_idle_and_rearms_after_new_draws() {
    let mut system = system(64);
    for _ in 0..2 {
        system.build_draw_reusing_with_visibility(&tests::view(), &EmptyWorld, |_, _| false);
        let capacities = |system: &ParticleSystem| {
            let scratch = &system.draw_scratch;
            [
                scratch.instances.capacity(),
                scratch.order.capacity(),
                scratch.lists.opaque.capacity(),
                scratch.lists.blend.capacity(),
                scratch.lists.add.capacity(),
            ]
        };
        let burst = capacities(&system);
        assert!(burst.iter().all(|&capacity| capacity > 0));
        // The last full pass already saw zero visible instances.
        system.build_draw_reusing_with_visibility(&tests::view(), &EmptyWorld, |_, _| true);
        for _ in 2..render_model::CapacityRetention::SHRINK_AFTER {
            assert!(system.trim_idle_draw());
        }
        assert_eq!(capacities(&system), burst);
        assert!(system.trim_idle_draw());
        assert_eq!(capacities(&system), [0; 5]);
    }
}
