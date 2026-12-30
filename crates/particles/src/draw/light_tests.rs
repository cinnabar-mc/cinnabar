use super::*;
use crate::{
    SpawnRequest,
    world::{EmptyWorld, Fluid},
};
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct CountingWorld {
    cells: RefCell<Vec<[i32; 3]>>,
    channels: Cell<(u8, u8)>,
    east: Option<(u8, u8)>,
    revision: Cell<Option<[u64; 3]>>,
}

impl ParticleWorld for CountingWorld {
    fn solid_boxes(&self, _: [f32; 3], _: [f32; 3], _: &mut Vec<[f32; 6]>) {}

    fn light(&self, cell: [i32; 3]) -> (u8, u8) {
        self.cells.borrow_mut().push(cell);
        match self.east {
            Some(east) if cell[0] >= 0 => east,
            _ => self.channels.get(),
        }
    }

    fn light_revision(&self, block: [i32; 3]) -> Option<[u64; 3]> {
        let [session, epoch, revision] = self.revision.get()?;
        let fixed = block[0] >= 0 && self.east.is_some();
        Some([session, epoch, if fixed { 1 } else { revision }])
    }

    fn fluid(&self, _: [i32; 3]) -> Fluid {
        Fluid::None
    }
}

/// Spawns two emitters so a shared cell must also reuse light across emitters.
fn system(lit: bool) -> ParticleSystem {
    system_at(lit, [-0.25, 0.5, -5.25], [0.0; 3])
}

fn system_at(lit: bool, position: [f32; 3], position_remainder: [f32; 3]) -> ParticleSystem {
    let effect = super::tests::EFFECT.replace("\"num_particles\":1", "\"num_particles\":128");
    let effect = if lit {
        effect.replace(
            "\"minecraft:particle_appearance_tinting\"",
            "\"minecraft:particle_appearance_lighting\":{},\"minecraft:particle_appearance_tinting\"",
        )
    } else {
        effect
    };
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(effect.as_bytes()));
    system.set_camera(position);
    for _ in 0..2 {
        system.spawn(&SpawnRequest {
            effect: "minecraft:quad".into(),
            position,
            position_remainder,
            ..SpawnRequest::default()
        });
    }
    system.tick(0.02, &EmptyWorld);
    system
}

#[test]
fn one_cell_queries_light_once_and_matches_uncached_instances_bit_for_bit() {
    let view = super::tests::view();
    for channels in [(0, 0), (0, 15), (10, 0), (7, 12), (255, 255)] {
        let world = CountingWorld {
            channels: Cell::new(channels),
            ..Default::default()
        };
        let mut baseline = system(true);
        let mut expected = Vec::new();
        let mut hidden = 0;
        for emitter in baseline.emitters_mut() {
            emit_emitter(
                emitter,
                &view,
                (view.half_diagonal + 0.15).min(3.0).cos(),
                &mut |_, instance, _| expected.push(instance),
                &mut |_, _| false,
                &mut hidden,
            );
        }
        for instance in &mut expected {
            let [x, y, z, _] = instance.center_light;
            instance.set_light(light_sample(&world, [x, y, z].map(|c| c.floor() as i32)));
        }
        assert_eq!(world.cells.borrow().len(), 256);
        world.cells.borrow_mut().clear();
        let lists = system(true).build_draw(&view, &world);
        assert_eq!(lists.opaque.len(), 256);
        assert_eq!((lists.light_lookups, lists.light_cache_hits), (1, 255));
        assert_eq!(*world.cells.borrow(), [[-1, 0, -6]]);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&lists.opaque),
            bytemuck::cast_slice::<_, u8>(&expected)
        );
    }
}

#[test]
fn cells_are_distinct_and_light_is_refreshed_each_frame() {
    let view = super::tests::view();
    let world = CountingWorld::default();
    let mut system = system(true);
    system.emitters_mut()[0].particles[0].pos[0] = 0.25;
    let first = system.build_draw(&view, &world);
    assert_eq!((first.light_lookups, first.light_cache_hits), (2, 254));
    assert!(world.cells.borrow().contains(&[0, 0, -6]));
    assert!(world.cells.borrow().contains(&[-1, 0, -6]));
    world.cells.borrow_mut().clear();
    world.channels.set((9, 14));
    let second = system.build_draw(&view, &world);
    assert_eq!((second.light_lookups, second.light_cache_hits), (2, 254));
    assert_eq!(world.cells.borrow().len(), 2);
    for (a, b) in first.opaque.iter().zip(&second.opaque) {
        let mut expected = *a;
        expected.set_light(9 | (14 << 4));
        assert_eq!(*b, expected);
    }
}

#[test]
fn unlit_and_culled_particles_do_not_query_light() {
    let view = super::tests::view();
    let world = CountingWorld::default();
    let unlit = system(false).build_draw(&view, &world);
    assert_eq!((unlit.light_lookups, unlit.light_cache_hits), (0, 0));
    let hidden = system(true).build_draw_with_visibility(&view, &world, |_, _| true);
    assert_eq!(hidden.cave_hidden, 256);
    assert_eq!((hidden.light_lookups, hidden.light_cache_hits), (0, 0));
    assert!(world.cells.borrow().is_empty());
}

#[test]
fn particles_take_the_light_of_the_cell_they_are_drawn_in() {
    for (position, remainder, cell) in [
        // 32-bit positions are 1/64 block apart here, so the rounded centre is in the next cell.
        (
            [150_000.0, 64.5, -150_000.0],
            [-0.006625, 0.0, 0.004],
            [149_999, 64, -150_000],
        ),
        (
            [150_000.0, 64.5, -150_000.0],
            [0.006625, 0.0, -0.004],
            [150_000, 64, -150_001],
        ),
        // Noise does not darken an effect on the ground with the light of the block below.
        ([0.5, 64.0, -0.5], [0.0, -1.0e-6, 0.0], [0, 64, -1]),
    ] {
        let [x, y, z] = position.map(f64::from);
        let view = ParticleView {
            position: [x, y, z + 5.0],
            ..super::tests::view()
        };
        let world = CountingWorld::default();
        let lists = system_at(true, position, remainder).build_draw(&view, &world);
        assert_eq!(lists.opaque.len(), 256, "{position:?} {remainder:?}");
        assert_eq!(*world.cells.borrow(), [cell], "{position:?} {remainder:?}");
    }
}

#[test]
fn cell_motion_and_column_publication_only_resample_affected_light() {
    let view = super::tests::view();
    let world = CountingWorld {
        east: Some((3, 4)),
        ..Default::default()
    };
    let mut system = system(true);
    world.revision.set(Some([1, 1, 1]));
    world.channels.set((3, 4));
    let first = system.build_draw(&view, &world);
    assert_eq!(first.light_lookups, 1);
    system.emitters_mut()[0].particles[0].pos[0] = -0.75;
    let idle = system.build_draw(&view, &world);
    assert_eq!((idle.light_lookups, idle.light_cache_hits), (0, 256));
    system.emitters_mut()[0].particles[0].pos[0] = 0.25;
    assert_eq!(system.build_draw(&view, &world).light_lookups, 1);
    world.cells.borrow_mut().clear();
    world.revision.set(Some([1, 1, 2]));
    world.channels.set((9, 14));
    let changed = system.build_draw(&view, &world);
    assert_eq!(*world.cells.borrow(), [[-1, 0, -6]]);
    assert_eq!(changed.opaque[0].light(), 3 | (4 << 4));
    assert_eq!(changed.opaque[1].light(), 9 | (14 << 4));
    for stamp in [[1, 2, 2], [2, 2, 2]] {
        world.revision.set(Some(stamp));
        assert_eq!(system.build_draw(&view, &world).light_lookups, 2);
    }
    system.build_draw_with_visibility(&view, &world, |_, _| true);
    assert!(system.draw_scratch.cells.is_empty());
}

#[test]
fn a_warm_snow_field_reuses_light_without_allocating_or_reordering() {
    let world = CountingWorld {
        east: Some((1, 13)),
        ..Default::default()
    };
    let mut scratch = DrawScratch::default();
    let mut lists = DrawLists::default();
    for x in -32..32 {
        for z in -64..0 {
            lists.blend.push(ParticleInstance {
                center_light: [
                    x as f32,
                    64.5,
                    z as f32,
                    ParticleInstance::packed_light(0, true, false),
                ],
                ..Default::default()
            });
        }
    }
    let count = lists.blend.len();
    for revision in 1..=4 {
        world.revision.set(Some([1, 1, revision]));
        world.channels.set((revision as u8, 13));
        let (misses, _) = sample_particle_light(&world, &mut lists, &mut scratch.cells);
        assert_eq!(misses, if revision == 1 { count } else { count / 2 });
        world.cells.borrow_mut().clear();
        lists.blend.reverse();
        let (work, allocations) =
            test_alloc::count(|| sample_particle_light(&world, &mut lists, &mut scratch.cells));
        assert_eq!(work, (0, count));
        assert_eq!(allocations, 0);
        assert!(world.cells.borrow().is_empty());
        for (index, particle) in lists.blend.iter().enumerate() {
            let original = if revision % 2 == 1 {
                count - 1 - index
            } else {
                index
            };
            let x = (original / 64) as i32 - 32;
            let z = (original % 64) as i32 - 64;
            assert_eq!(particle.center_light[..3], [x as f32, 64.5, z as f32]);
            let block = if x < 0 { revision as u8 } else { 1 };
            assert_eq!(particle.light(), block | (13 << 4));
        }
    }
}
