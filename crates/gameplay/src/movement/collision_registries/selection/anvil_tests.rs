use super::*;

/// Anvil cell bounds for a cardinal state, matching the vanilla two-pixel inset.
fn anvil_bounds(direction: &str) -> Aabb {
    if matches!(direction, "south" | "north") {
        bounds([0.125, 0.0, 0.0], [0.875, 1.0, 1.0])
    } else {
        bounds([0.0, 0.0, 0.125], [1.0, 1.0, 0.875])
    }
}

#[test]
fn anvil_rays_pass_through_the_inset_strip_and_stop_on_the_body() {
    let fixture = fixture();
    let mut checked = 0;
    for record in fixture.records.iter().filter(|record| {
        matches!(
            record.name.as_ref(),
            "minecraft:anvil"
                | "minecraft:chipped_anvil"
                | "minecraft:damaged_anvil"
                | "minecraft:deprecated_anvil"
        )
    }) {
        let state: serde_json::Value = serde_json::from_str(&record.canonical_state).unwrap();
        let direction = state["minecraft:cardinal_direction"]["value"]
            .as_str()
            .unwrap();
        let expected = anvil_bounds(direction);
        let x_inset = matches!(direction, "south" | "north");
        for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
            let registry = fixture.registries.registry(mode);
            let id = runtime_id(record, mode);
            assert_eq!(
                registry.selection_shapes(id),
                Some([expected].as_slice()),
                "{} {} {mode:?}",
                record.name,
                record.canonical_state
            );
            let store = store(mode, record);
            let world = PaletteWorld::new(&store, registry, 0, Default::default());
            // A ray through the inset strip beside the body must not select the anvil.
            let (miss_origin, miss_direction) = if x_inset {
                (Vec3::new(8.05, 8.5, 7.5), Vec3::new(0.0, 0.0, 1.0))
            } else {
                (Vec3::new(7.5, 8.5, 8.05), Vec3::new(1.0, 0.0, 0.0))
            };
            assert!(
                world
                    .block_interaction_ray_current(miss_origin, miss_direction, 4.0)
                    .unwrap()
                    .is_none(),
                "{} {} {mode:?}",
                record.name,
                record.canonical_state
            );
            // Rays through the full axis and the inset face stop on the anvil body.
            let (full_origin, full_direction, full_face) = if x_inset {
                (Vec3::new(8.5, 8.5, 7.5), Vec3::new(0.0, 0.0, 1.0), 2)
            } else {
                (Vec3::new(7.5, 8.5, 8.5), Vec3::new(1.0, 0.0, 0.0), 4)
            };
            let hit = world
                .block_interaction_ray_current(full_origin, full_direction, 4.0)
                .unwrap()
                .unwrap();
            assert_eq!(
                (hit.runtime_id, hit.block_pos, hit.face),
                (id, [8, 8, 8], full_face),
                "{} {} {mode:?}",
                record.name,
                record.canonical_state
            );
            let (inset_origin, inset_direction, inset_face) = if x_inset {
                (Vec3::new(7.5, 8.5, 8.5), Vec3::new(1.0, 0.0, 0.0), 4)
            } else {
                (Vec3::new(8.5, 8.5, 7.5), Vec3::new(0.0, 0.0, 1.0), 2)
            };
            let hit = world
                .block_interaction_ray_current(inset_origin, inset_direction, 4.0)
                .unwrap()
                .unwrap();
            assert_eq!(
                (hit.runtime_id, hit.block_pos, hit.face),
                (id, [8, 8, 8], inset_face),
                "{} {} {mode:?}",
                record.name,
                record.canonical_state
            );
            let axis = if x_inset { 0 } else { 2 };
            assert_eq!(hit.hit_local[axis], 0.125);
            let camera = world
                .camera_visibility_ray(inset_origin, inset_direction, 4.0)
                .unwrap()
                .unwrap();
            assert_eq!(camera.block_pos, hit.block_pos);
            assert_eq!(camera.hit_local, hit.hit_local);
            let outline = world.block_outline(hit.block_pos, id).unwrap().unwrap();
            assert_eq!(camera.selection_bounds, outline);
            let translated = Aabb::new(
                expected.min + Vec3::new(8.0, 8.0, 8.0),
                expected.max + Vec3::new(8.0, 8.0, 8.0),
            );
            assert_eq!(outline, translated);
        }
        checked += 1;
    }
    assert_eq!(checked, 16);
}
