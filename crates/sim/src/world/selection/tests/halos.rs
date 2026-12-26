//! Selection owners on the far side of a section boundary.

use super::*;
use crate::world::raycast::{CELL_VISITS, trace_without_sharing};
use block_transform::random_offset::SHORT_GRASS;

/// Compares the interaction and visibility hits with the full owner scan, including revisions.
fn compare(world: &PaletteWorld<'_>, origin: Vec3, direction: Vec3, target: u32) {
    let direct = trace_without_sharing(world, origin, direction, 5.0, None, None).unwrap();
    assert_eq!(
        world
            .block_interaction_ray_current(origin, direction, 5.0)
            .unwrap(),
        direct
    );
    let hit = direct.unwrap();
    assert_eq!(hit.runtime_id, target);
    let visible = world
        .camera_visibility_ray(origin, direction, 5.0)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            visible.block_pos,
            visible.face,
            visible.hit_local,
            visible.distance,
            visible.runtime_id
        ),
        (hit.block_pos, hit.face, hit.hit_local, hit.distance, target)
    );
    let end = origin + direction * 5.0;
    for steps in [0, 1, 2, 5] {
        assert_eq!(
            world
                .camera_aim_ray(origin, end, steps, true, false)
                .unwrap(),
            world.direct_outline(origin, end, steps).unwrap(),
            "steps={steps} origin={origin:?}"
        );
    }
}

/// Selects the portion outside the owner cell, including a fully retracted piston sleeve.
#[test]
fn every_compiled_overhang_matches_the_full_halo() {
    let (records, physics) = crate::world::tests::compiled_fixture();
    let mut tested = 0;
    let mut arms = 0;
    let mut grasses = Vec::new();
    let mut all = CollisionRegistry::new();
    all.register(0, []).unwrap();
    for record in &records {
        let fact = physics.by_sequential_id(record.sequential_id).unwrap();
        let shapes = fact.shapes.as_ref().unwrap();
        let grass = shapes.flags.contains(ShapeFlags::GRASS_OFFSET);
        let overhang = shapes
            .selection
            .iter()
            .chain(shapes.contextual_selection.iter())
            .any(|shape| (0..3).any(|axis| shape.min[axis] < 0.0 || shape.max[axis] > 1.0));
        if !grass && !overhang {
            continue;
        }
        let id = record.sequential_id;
        all.register(id, []).unwrap();
        assert!(all.set_compiled_selection(id, shapes));
        if grass {
            assert!(all.set_random_offset(id, SHORT_GRASS));
            grasses.push(id);
        } else {
            tested += 1;
        }
        let (mut store, mut registry, target) = fixture(CollisionIdSpace::Sequential, shapes);
        registry.register(target, []).unwrap();
        assert!(registry.set_compiled_selection(target, shapes));
        if grass {
            assert!(registry.set_random_offset(target, SHORT_GRASS));
        }
        if shapes.selection_context == SelectionContext::PistonArm {
            arms += 1;
            let direction = PISTON_DIRECTIONS[usize::from(shapes.actor_facing.unwrap())];
            set_piston(&mut store, direction.map(|v| -v), 0);
        }
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        let block = registry.physics(target).unwrap();
        let boxes = world.selection_shapes_at([0; 3], block).unwrap();
        let shape = boxes[0].translated(block.shape_offset([0; 3]));
        let mut origin = (shape.min + shape.max) * 0.5;
        let axis = (0..3)
            .find(|&i| shape.min[i] < 0.0 || shape.max[i] > 1.0)
            .unwrap();
        origin[axis] = if shape.min[axis] < 0.0 {
            (shape.min[axis] + shape.min[axis].ceil()) * 0.5
        } else {
            (shape.max[axis] + shape.max[axis].floor()) * 0.5
        };
        let mut direction = Vec3::ZERO;
        direction[(axis + 1) % 3] = 1.0;
        origin[(axis + 1) % 3] = -2.5;
        compare(&world, origin.rounded(), direction, target);
    }
    assert_eq!((tested, arms, grasses.len()), (20, 12, 2));
    assert_eq!(all.selection_ray_halo(), [(-2, 2); 3]);
    assert_eq!(all.collision_halo, [(0, 0); 3]);
    all.register(u32::MAX, [box_to_aabb(UNIT)]).unwrap();
    check_ordinary_rays(&all, &grasses);
}

/// A ten-cell ray crosses a section seam with the full compiled overhang set registered.
fn check_ordinary_rays(registry: &CollisionRegistry, grasses: &[u32]) {
    let mut store = ChunkStore::new();
    for x in [0, 1] {
        let key = SubChunkKey::new(0, x, 0, 0);
        store.apply_request_mode_air(key).unwrap();
        store.mark_sub_chunk_loaded(key).unwrap();
        set_block(&mut store, [x * 16 + 3, 7, 8], u32::MAX);
    }
    let world = PaletteWorld::new(&store, registry, 0, Default::default());
    let origin = Vec3::new(11.5, 8.5, 8.5);
    let direction = Vec3::new(1.0, 0.0, 0.0);
    CELL_VISITS.set(0);
    assert_eq!(
        world
            .block_interaction_ray_current(origin, direction, 9.0)
            .unwrap(),
        None
    );
    assert_eq!(CELL_VISITS.replace(0), 10);
    assert_eq!(
        world.camera_visibility_ray(origin, direction, 9.0).unwrap(),
        None
    );
    assert_eq!(CELL_VISITS.replace(0), 10);
    assert_eq!(
        world
            .camera_aim_ray(origin, origin + direction * 9.0, 10, true, false)
            .unwrap(),
        None
    );
    assert_eq!(CELL_VISITS.replace(0), 10);
    let [x, y, z] = registry.selection_ray_halo().map(|(lo, hi)| hi - lo + 1);
    assert_eq!((x + 9) * y * z, 350);
    for (&id, x) in grasses.iter().zip([12, 17]) {
        set_block(&mut store, [x, 8, 5], id);
    }
    let world = PaletteWorld::new(&store, registry, 0, Default::default());
    assert_eq!(
        world.block_interaction_ray_current(origin, direction, 9.0),
        trace_without_sharing(&world, origin, direction, 9.0, None, None)
    );
    // Grass can protrude sideways and down, but never two cells away.
    assert_eq!(CELL_VISITS.replace(0), 12 * 2 * 3);
}

#[test]
fn an_inset_outline_waits_for_its_step_and_a_closed_face_keeps_its_neighbour() {
    let inset = ShapeBox::new([0.25; 3], [0.75; 3]);
    let (store, mut registry, id) = fixture(
        CollisionIdSpace::Sequential,
        &shapes(SelectionContext::Static, vec![inset], vec![]),
    );
    registry
        .register(
            9,
            [crate::Aabb::new(Vec3::ZERO - Vec3::ONE, Vec3::ONE * 2.0)],
        )
        .unwrap();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let direction = Vec3::new(1.0, 0.0, 0.0);
    compare(&world, Vec3::new(-0.5, 0.5, 0.5), direction, id);
    registry.set_pick_shapes(id, [box_to_aabb(UNIT)]);
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    compare(&world, Vec3::new(-0.5, 1.0, 0.5), direction, id);
}
