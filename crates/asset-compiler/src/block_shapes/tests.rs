use super::{UNIT, collision_box, compile, selection};
use assets::facts::BlockProperty;
use assets::{
    PhysicsRegistry, RegistryRecord,
    block_shapes::{PickRule, SelectionContext, ShapeBox, ShapeFlags},
};
use std::sync::OnceLock;

mod anvils;
mod families;
mod gates;
mod state_variants;

/// Loads the paired identity fixture and compiler seed once for these tests.
fn fixture() -> &'static (Box<[RegistryRecord]>, PhysicsRegistry) {
    static FIXTURE: OnceLock<(Box<[RegistryRecord]>, PhysicsRegistry)> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let breg = assets::pinned_block_registry_bytes();
        let version = assets::active_content_registry_protocol();
        let records = assets::read_registry_for_protocol(breg, version).unwrap();
        let physics = assets::read_physics_registry_seed_for_protocol(
            include_bytes!("../../../assets/data/block-physics-seed-v2259.bin"),
            breg,
            &records,
            version,
        )
        .unwrap();
        (records, physics)
    })
}

/// Finds a fixture state by its full identifier.
fn record(name: &str) -> &'static RegistryRecord {
    fixture()
        .0
        .iter()
        .find(|record| record.name.as_ref() == name)
        .unwrap()
}

#[test]
fn selectable_states_never_silently_inherit_an_empty_movement_shape() {
    let (records, seed) = fixture();
    let missing: Vec<_> = records
        .iter()
        .filter_map(|record| {
            let output = compile(record, seed.by_sequential_id(record.sequential_id).unwrap());
            let shapes = output.shapes.unwrap();
            (shapes.pick_rule != PickRule::Never
                && shapes.selection.is_empty()
                && shapes.contextual_selection.is_empty()
                && shapes.selection_context != SelectionContext::MovingBlock)
                .then(|| format!("{} {}", record.name, record.canonical_state))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "selectable states have no geometry:\n{}",
        missing.join("\n")
    );
}

#[test]
fn reviewed_foliage_routes_compile_without_changing_movement() {
    let (records, seed) = fixture();
    for record in records {
        if record.name.as_ref() == "minecraft:border_block" {
            continue;
        }
        let Some(expected) =
            selection::shape(record, crate::registry_policy::block_shape_facts(record).1)
        else {
            continue;
        };
        let input = seed.by_sequential_id(record.sequential_id).unwrap();
        let output = compile(record, input);
        assert_eq!(
            output.shapes.as_ref().unwrap().selection.as_ref(),
            [expected],
            "{} {}",
            record.name,
            record.canonical_state
        );
        if record.model_family != assets::ModelFamily::Wall
            && !record.traits.intersects(
                assets::registry::BlockTraits::CONNECTS_THIN
                    | assets::registry::BlockTraits::CONNECTS_FENCE,
            )
        {
            assert_eq!(output.boxes, input.boxes, "{}", record.name);
        }
    }
}

#[test]
fn carrier_geometry_retains_interaction_facts_and_unaffected_collision() {
    let (records, seed) = fixture();
    let carrier = assets::read_physics_registry_for_protocol(
        include_bytes!("../../../assets/data/block-physics-v2259.bin"),
        assets::pinned_block_registry_bytes(),
        records,
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    for record in records {
        let expected = carrier.by_sequential_id(record.sequential_id).unwrap();
        let actual = compile(record, seed.by_sequential_id(record.sequential_id).unwrap());
        assert_eq!(
            &actual, expected,
            "{} {}",
            record.name, record.canonical_state
        );
    }
}

#[test]
fn every_connected_pane_uses_its_real_connection_state_for_collision() {
    let (records, seed) = fixture();
    let mut checked = std::collections::BTreeSet::new();
    for record in records.iter().filter(|record| {
        record.model_family == assets::ModelFamily::Pane
            && record
                .traits
                .contains(assets::registry::BlockTraits::CONNECTS_THIN)
    }) {
        let state = super::state::State::read(record).unwrap();
        let [west, east, north, south] = [
            BlockProperty::MinecraftConnectionWest,
            BlockProperty::MinecraftConnectionEast,
            BlockProperty::MinecraftConnectionNorth,
            BlockProperty::MinecraftConnectionSouth,
        ]
        .map(|key| state.bit(key).unwrap());
        let expected = match [west, east, north, south] {
            [false, false, false, false] => vec![super::collision_box(
                assets::block_shapes::ShapeBox::new([0.4375, 0.0, 0.4375], [0.5625, 1.0, 0.5625]),
            )],
            [true, false, false, false] => vec![super::collision_box(
                assets::block_shapes::ShapeBox::new([0.0, 0.0, 0.4375], [0.5, 1.0, 0.5625]),
            )],
            [false, false, false, true] => vec![super::collision_box(
                assets::block_shapes::ShapeBox::new([0.4375, 0.0, 0.5], [0.5625, 1.0, 1.0]),
            )],
            _ => continue,
        };
        let mut input = seed.by_sequential_id(record.sequential_id).unwrap().clone();
        input.boxes = Box::new([]);
        let output = compile(record, &input);
        assert_eq!(
            output.boxes.as_ref(),
            expected,
            "{} {}",
            record.name,
            record.canonical_state
        );
        checked.insert(record.name.as_ref());
    }
    assert!(checked.contains("minecraft:copper_bars"));
    assert_eq!(
        checked
            .iter()
            .filter(|name| name.contains("copper_bars"))
            .count(),
        8
    );
}

#[test]
fn malformed_snow_states_cannot_create_unbounded_geometry() {
    let mut snow = record("minecraft:snow_layer").clone();
    for height in [
        serde_json::json!(-1),
        serde_json::json!(assets::TOP_SNOW_LAYER_COUNT),
        serde_json::json!(u64::MAX),
        serde_json::Value::Null,
    ] {
        snow.canonical_state = serde_json::json!({"height": {"type": "int", "value": height}})
            .to_string()
            .into();
        assert!(
            selection::shape(&snow, crate::registry_policy::block_shape_facts(&snow).1).is_none()
        );
    }
}

#[test]
fn bamboo_offset_requires_an_admitted_primary_stalk_state() {
    let mut stalk = record("minecraft:bamboo").clone();
    let input = fixture().1.by_sequential_id(stalk.sequential_id).unwrap();
    for rejection in 0..3 {
        match rejection {
            0 => stalk.flags = assets::BlockFlags::AIR,
            1 => {
                stalk = record("minecraft:bamboo").clone();
                stalk.contributor_role = assets::ContributorRole::LiquidAdditional;
            }
            _ => {
                stalk = record("minecraft:bamboo").clone();
                stalk.canonical_state = "{}".into();
            }
        }
        assert!(
            !compile(&stalk, input)
                .shapes
                .unwrap()
                .flags
                .contains(ShapeFlags::BAMBOO_OFFSET)
        );
    }
}

/// The runtime moves the collision and the selection of a spike by the same column offset, so
/// both have to be sampled at the origin. A vanilla server had icicles exactly in their cell.
#[test]
fn spikes_collide_where_they_are_drawn() {
    let sampled = block_transform::random_offset::POINTED_DRIPSTONE.offset([0; 3]);
    assert!(sampled[0] != 0.0 && sampled[2] != 0.0 && sampled[0] != sampled[2]);
    let (records, seed) = fixture();
    for (name, slides) in [
        ("minecraft:pointed_dripstone", true),
        ("minecraft:sulfur_spike", true),
        ("minecraft:icicle", false),
    ] {
        let [x, _, z] = if slides { sampled } else { [0.0; 3] };
        let mut states = 0;
        for record in records.iter().filter(|record| record.name.as_ref() == name) {
            let input = seed.by_sequential_id(record.sequential_id).unwrap();
            let output = compile(record, input);
            let shapes = output.shapes.unwrap();
            assert_eq!(shapes.flags.contains(ShapeFlags::DRIPSTONE_OFFSET), slides);
            let [selection] = shapes.selection.as_ref() else {
                panic!("{name} has one selection box");
            };
            assert_eq!(output.boxes.as_ref(), [super::collision_box(*selection)]);
            let units = |offset: f32| {
                (f64::from(offset) * f64::from(assets::block_shapes::COLLISION_UNITS_PER_BLOCK))
                    .round() as i32
            };
            let ([drawn], [plain]) = (output.boxes.as_ref(), input.boxes.as_ref()) else {
                panic!("{name} has one collision box");
            };
            for (moved, still, offset) in [
                (drawn.min_x, plain.min_x, units(x)),
                (drawn.max_x, plain.max_x, units(x)),
                (drawn.min_z, plain.min_z, units(z)),
                (drawn.max_z, plain.max_z, units(z)),
                (drawn.min_y, plain.min_y, 0),
                (drawn.max_y, plain.max_y, 0),
            ] {
                assert!((moved - still - offset).abs() <= 8, "{name}: {drawn:?}");
            }
            states += 1;
        }
        assert!(states >= 10, "{name}: {states}");
    }
}

#[test]
fn movement_height_does_not_define_a_class_visual_box() {
    for name in [
        "minecraft:mud",
        "minecraft:soul_sand",
        "minecraft:cactus",
        "minecraft:brewing_stand",
        "minecraft:firefly_bush",
    ] {
        let record = record(name);
        let input = fixture().1.by_sequential_id(record.sequential_id).unwrap();
        let output = compile(record, input);
        assert_eq!(output.boxes, input.boxes);
        assert_eq!(output.shapes.unwrap().selection.as_ref(), [UNIT], "{name}");
    }
}

#[test]
fn native_pick_contexts_do_not_follow_collision_or_game_mode_alone() {
    use assets::block_shapes::PickContext;
    let context = PickContext::default();
    assert!(!PickRule::HeldLight.allows(context, None));
    assert!(!PickRule::HeldLight.allows(
        PickContext {
            creative: true,
            ..context
        },
        None
    ));
    assert!(PickRule::HeldLight.allows(
        PickContext {
            holding_light: true,
            ..context
        },
        None
    ));
    assert!(!PickRule::Creative.allows(context, None));
    assert!(PickRule::Creative.allows(
        PickContext {
            creative: true,
            ..context
        },
        None
    ));
    let liquid = PickContext {
        liquids: true,
        ..context
    };
    assert!(PickRule::LiquidSource.allows(liquid, Some(0)));
    assert!(!PickRule::LiquidSource.allows(liquid, Some(1)));
    assert!(!PickRule::LiquidSource.allows(context, Some(0)));
    assert!(PickRule::Liquid.allows(liquid, Some(1)));
}

#[test]
fn multiface_clips_leave_the_unoccupied_centre_clear() {
    let mut record = record("minecraft:glow_lichen").clone();
    let input = fixture().1.by_sequential_id(record.sequential_id).unwrap();
    record.canonical_state = r#"{"multi_face_direction_bits":{"type":"int","value":6}}"#.into();
    let shapes = compile(&record, input).shapes.unwrap();
    assert_eq!(
        shapes.selection.as_ref(),
        [
            assets::block_shapes::ShapeBox::new([0.0, 0.9375, 0.0], [1.0; 3]),
            assets::block_shapes::ShapeBox::new([0.0, 0.0, 0.9375], [1.0; 3]),
        ]
    );
    for shape in shapes.selection {
        assert!(!(0..3).all(|axis| shape.min[axis] <= 0.5 && shape.max[axis] >= 0.5));
    }
}

#[test]
fn pale_moss_empty_upper_state_and_floor_have_distinct_admission() {
    let (records, seed) = fixture();
    for record in records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:pale_moss_carpet")
    {
        let state: serde_json::Value = serde_json::from_str(&record.canonical_state).unwrap();
        let empty_sides = ["north", "east", "south", "west"]
            .iter()
            .all(|side| state[format!("pale_moss_carpet_side_{side}")]["value"] == "none");
        if !empty_sides {
            continue;
        }
        let shapes = compile(record, seed.by_sequential_id(record.sequential_id).unwrap())
            .shapes
            .unwrap();
        if state["upper_block_bit"]["value"] == 1 {
            assert_eq!(shapes.pick_rule, PickRule::Never);
            assert!(shapes.selection.is_empty());
        } else {
            assert_eq!(
                shapes.selection.as_ref(),
                [assets::block_shapes::ShapeBox::new(
                    [0.0; 3],
                    [1.0, 0.0625, 1.0]
                )]
            );
        }
    }
}

#[test]
fn visual_overrides_do_not_depend_on_the_movement_input() {
    for name in [
        "minecraft:lectern",
        "minecraft:dragon_egg",
        "minecraft:end_portal_frame",
        "minecraft:copper_chest",
        "minecraft:glass_pane",
        "minecraft:rail",
        "minecraft:mud",
        "minecraft:soul_sand",
        "minecraft:conduit",
        "minecraft:red_shrub",
        "minecraft:torch",
    ] {
        let record = record(name);
        let input = fixture().1.by_sequential_id(record.sequential_id).unwrap();
        let expected = compile(record, input).shapes.unwrap().selection;
        let mut no_collision = input.clone();
        no_collision.boxes = Box::new([]);
        assert_eq!(
            compile(record, &no_collision).shapes.unwrap().selection,
            expected,
            "{name}"
        );
    }
}

#[test]
fn selection_ownership_is_independent_of_every_movement_state() {
    for record in fixture().0.iter() {
        let input = fixture().1.by_sequential_id(record.sequential_id).unwrap();
        let expected = compile(record, input).shapes.unwrap();
        let mut changed = input.clone();
        changed.boxes = Box::new([]);
        let actual = compile(record, &changed).shapes.unwrap();
        assert_eq!(
            actual.selection, expected.selection,
            "{} {}",
            record.name, record.canonical_state
        );
        assert_eq!(
            actual.actor_visual, expected.actor_visual,
            "{}",
            record.name
        );
    }
}

#[test]
fn shelf_stored_visual_is_independent_of_its_world_facing_box() {
    for record in fixture()
        .0
        .iter()
        .filter(|record| record.name.ends_with("_shelf"))
    {
        let shapes = compile(
            record,
            fixture().1.by_sequential_id(record.sequential_id).unwrap(),
        )
        .shapes
        .unwrap();
        assert_eq!(
            shapes.actor_visual,
            Some(assets::block_shapes::ShapeBox::new(
                [0.0; 3],
                [0.3125, 1.0, 1.0]
            ))
        );
    }
}

#[test]
fn top_support_is_compiled_independently_of_collision_height() {
    for (name, expected) in [
        ("stone", true),
        ("mud", true),
        ("soul_sand", true),
        ("jigsaw", false),
        ("structure_block", false),
        ("oak_slab", false),
        ("oak_double_slab", true),
        ("farmland", false),
        ("oak_leaves", false),
        ("sculk_sensor", false),
        ("powder_snow", false),
        ("undyed_shulker_box", false),
        ("scaffolding", true),
        ("hopper", true),
        ("cauldron", true),
        ("composter", true),
    ] {
        let record = record(&format!("minecraft:{name}"));
        let shapes = compile(
            record,
            fixture().1.by_sequential_id(record.sequential_id).unwrap(),
        )
        .shapes
        .unwrap();
        assert_eq!(
            shapes.flags.contains(ShapeFlags::FULL_TOP_SUPPORT),
            expected,
            "{name}"
        );
    }
    for record in fixture()
        .0
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:oak_stairs")
    {
        let top = super::state::State::read(record)
            .unwrap()
            .bit(BlockProperty::UpsideDownBit)
            .unwrap();
        let shapes = compile(
            record,
            fixture().1.by_sequential_id(record.sequential_id).unwrap(),
        )
        .shapes
        .unwrap();
        assert_eq!(shapes.flags.contains(ShapeFlags::FULL_TOP_SUPPORT), top);
    }
}

#[test]
fn an_end_portal_eye_extends_neither_collision_nor_selection() {
    for record in fixture()
        .0
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:end_portal_frame")
    {
        let input = fixture().1.by_sequential_id(record.sequential_id).unwrap();
        let output = compile(record, input);
        let frame = ShapeBox::new([0.0; 3], [1.0, 0.8125, 1.0]);
        assert_eq!(output.boxes.as_ref(), [collision_box(frame)]);
        assert_eq!(output.shapes.unwrap().selection.as_ref(), [frame]);
    }
}

/// The seed insets the far face of a trapdoor by a millionth of a block, which vanilla does not.
#[test]
fn an_open_trapdoor_is_as_thick_on_every_side() {
    let thickness = f64::from(assets::door::THICKNESS);
    for record in fixture()
        .0
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:trapdoor")
    {
        let input = fixture().1.by_sequential_id(record.sequential_id).unwrap();
        let output = compile(record, input);
        let [shape] = output.boxes.as_ref() else {
            panic!("{}", record.canonical_state);
        };
        let extents = [
            shape.max_x - shape.min_x,
            shape.max_y - shape.min_y,
            shape.max_z - shape.min_z,
        ];
        let units = f64::from(assets::block_shapes::COLLISION_UNITS_PER_BLOCK);
        assert_eq!(
            extents.into_iter().min(),
            Some((thickness * units).round() as i32),
            "{}",
            record.canonical_state
        );
    }
}

#[test]
fn pane_clipping_keeps_the_centre_extent_for_one_sided_connections() {
    let mut pane = record("minecraft:glass_pane").clone();
    pane.canonical_state=r#"{"minecraft:connection_west":{"type":"byte","value":1},"minecraft:connection_east":{"type":"byte","value":0},"minecraft:connection_north":{"type":"byte","value":0},"minecraft:connection_south":{"type":"byte","value":0}}"#.into();
    let input = fixture().1.by_sequential_id(pane.sequential_id).unwrap();
    let output = compile(&pane, input);
    assert_eq!(
        output.shapes.unwrap().selection.as_ref(),
        [assets::block_shapes::ShapeBox::new(
            [0.0, 0.0, 0.4375],
            [0.5625, 1.0, 0.5625]
        )]
    );
    assert_eq!(
        output.boxes[0].max_x,
        (assets::block_shapes::COLLISION_UNITS_PER_BLOCK / 2) as i32
    );
}

#[test]
fn bubble_columns_let_the_water_in_their_extra_layer_flow() {
    let record = record("minecraft:bubble_column");
    let seed = fixture().1.by_sequential_id(record.sequential_id).unwrap();
    let flow = compile(record, seed).shapes.unwrap().flow.unwrap();
    assert_eq!(flow.liquid_depth, None);
    assert!(!flow.blocks_motion && !flow.is_solid);
    assert_eq!((flow.blocked_faces, flow.allowed_faces), (0, 0x3f));
}

/// Compiles the flow facts of every state of a block, with its state string.
fn flows(name: &str) -> Vec<(&'static str, assets::block_shapes::CompiledFlow)> {
    let (records, seed) = fixture();
    records
        .iter()
        .filter(|record| record.name.as_ref() == name)
        .map(|record| {
            let input = seed.by_sequential_id(record.sequential_id).unwrap();
            let flow = compile(record, input).shapes.unwrap().flow;
            (record.canonical_state.as_ref(), flow.unwrap())
        })
        .collect()
}

#[test]
fn every_known_block_has_flow_facts() {
    let (records, seed) = fixture();
    let missing: Vec<_> = records
        .iter()
        .filter(|record| record.name.as_ref() != assets::facts::block::RESERVED_BLOCK_NAME)
        .filter(|record| {
            let input = seed.by_sequential_id(record.sequential_id).unwrap();
            compile(record, input).shapes.unwrap().flow.is_none()
        })
        .map(|record| record.name.as_ref())
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn flow_materials_do_not_follow_collision_boxes() {
    for (name, blocks_motion, is_solid) in [
        ("minecraft:short_grass", false, false),
        ("minecraft:white_carpet", false, false),
        ("minecraft:wall_sign", true, true),
        ("minecraft:campfire", false, true),
        ("minecraft:powder_snow", true, false),
        ("minecraft:chest", true, true),
    ] {
        for (state, flow) in flows(name) {
            assert_eq!(
                (flow.blocks_motion, flow.is_solid),
                (blocks_motion, is_solid),
                "{name} {state}"
            );
        }
    }
}

/// Vanilla treats a shelf's cardinal index as a face index, so only two of its
/// directions close a side and neither closes its back.
#[test]
fn shelves_close_the_face_vanilla_derives_from_their_cardinal_index() {
    for (state, flow) in flows("minecraft:oak_shelf") {
        let closed = 0x3f & !flow.allowed_faces;
        let expected = if state.contains("south") {
            1 << 1
        } else if state.contains("west") {
            1 << 0
        } else if state.contains("north") {
            1 << 3
        } else {
            1 << 2
        };
        assert_eq!(closed, expected, "{state}");
        assert!(!flow.stairs);
    }
}

#[test]
fn vine_property_and_scaffold_full_top_are_distinct_facts() {
    for (name, vine, scaffold) in [
        ("oak_leaves", true, false),
        ("sculk_sensor", true, false),
        ("scaffolding", false, true),
        ("cauldron", false, true),
        ("composter", false, true),
        ("hopper", false, true),
        ("lectern", false, false),
        ("cactus", false, false),
    ] {
        let record = record(&format!("minecraft:{name}"));
        let shapes = compile(
            record,
            fixture().1.by_sequential_id(record.sequential_id).unwrap(),
        )
        .shapes
        .unwrap();
        assert_eq!(
            shapes.flags.contains(ShapeFlags::VINE_SUPPORT),
            vine,
            "{name}"
        );
        assert_eq!(
            shapes.flags.contains(ShapeFlags::FULL_TOP_SUPPORT),
            scaffold,
            "{name}"
        );
    }
}

#[test]
fn short_grass_and_fern_selection_carries_the_render_displacement() {
    for name in ["minecraft:short_grass", "minecraft:fern"] {
        let record = record(name);
        let shapes = compile(
            record,
            fixture().1.by_sequential_id(record.sequential_id).unwrap(),
        )
        .shapes
        .unwrap();
        assert!(shapes.flags.contains(ShapeFlags::GRASS_OFFSET));
    }
    let reeds = record("minecraft:reeds");
    assert!(
        !compile(
            reeds,
            fixture().1.by_sequential_id(reeds.sequential_id).unwrap()
        )
        .shapes
        .unwrap()
        .flags
        .contains(ShapeFlags::GRASS_OFFSET)
    );
}

#[test]
fn shelf_mushroom_selection_uses_the_cap_and_preserves_oriented_collision_footprints() {
    let (records, seed) = fixture();
    let mushrooms = records
        .iter()
        .filter(|r| r.name.as_ref() == "minecraft:shelf_mushroom")
        .collect::<Vec<_>>();
    assert_eq!(mushrooms.len(), 8);
    for record in mushrooms {
        let input = seed.by_sequential_id(record.sequential_id).unwrap();
        let output = compile(record, input);
        assert_eq!(output.boxes, input.boxes);
        let shapes = output.shapes.unwrap();
        assert_eq!(shapes.selection.len(), 1);
        let selection = shapes.selection[0];
        let state: serde_json::Value = serde_json::from_str(&record.canonical_state).unwrap();
        assert_eq!(
            selection.min[1],
            if state["growth"]["value"] == 0 {
                0.5
            } else {
                0.375
            }
        );
        assert_eq!(selection.max[1], 0.6875);
        let source = &input.boxes[0];
        assert_eq!(
            selection.min[0],
            f64::from(source.min_x) * assets::block_shapes::COLLISION_COORDINATE_SCALE
        );
        assert_eq!(
            selection.max[2],
            f64::from(source.max_z) * assets::block_shapes::COLLISION_COORDINATE_SCALE
        );
        let mut changed = input.clone();
        for boxes in [
            Box::new([]) as Box<[_]>,
            Box::new([super::collision_box(UNIT)]),
        ] {
            changed.boxes = boxes;
            let actual = compile(record, &changed);
            assert_eq!(actual.boxes, changed.boxes);
            assert_eq!(actual.shapes.unwrap().selection, shapes.selection);
        }
    }
}
