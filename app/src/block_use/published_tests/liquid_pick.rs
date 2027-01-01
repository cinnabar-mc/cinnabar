//! Bucket and bottle targets through the production interaction producer and negotiated item registry.

use super::*;
use crate::block_use::pick::LIQUID_RAYS;
use assets::facts::{EMPTY_BUCKET_IDENTIFIER, FROG_SPAWN_IDENTIFIER, GLASS_BOTTLE_IDENTIFIER};

/// Replays the server's block runtime id on the held block item descriptor.
fn set_held_block_runtime_id(world: &mut World, block_runtime_id: u32) {
    receive_held_block_runtime_id(world, block_runtime_id, None);
}

/// Has a server whose air block is `air` name `block_runtime_id` as the held item's block.
fn receive_held_block_runtime_id(world: &mut World, block_runtime_id: u32, air: Option<u32>) {
    world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
        let mut player = world.resource_mut::<client_state::PlayerRuntime>();
        let mut stack = player.selected_stack().unwrap().clone();
        stack.block_runtime_id = i32::try_from(block_runtime_id).unwrap();
        let event = InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity {
                    window_id: Some(0),
                    slot_type: None,
                    dynamic_id: None,
                },
                slot: 0,
            },
            stack,
            storage_item: None,
        });
        let event = match air {
            Some(air) => event.without_air_blocks(air),
            None => event,
        };
        ui.inventory_ledger_mut(&mut player).apply(&event);
    });
}

/// Replaces the chest with a liquid and puts an ordinary block behind it.
fn liquid_fixture(
    identifier: &str,
    metadata: u32,
    liquid: &str,
    depth: u8,
    obstructed: bool,
) -> (World, client_session::CapturedPackets) {
    liquid_fixture_before(
        identifier,
        metadata,
        liquid,
        depth,
        obstructed,
        "minecraft:stone",
    )
}

/// Puts `behind` on the far side of the liquid.
fn liquid_fixture_before(
    identifier: &str,
    metadata: u32,
    liquid: &str,
    depth: u8,
    obstructed: bool,
    behind: &str,
) -> (World, client_session::CapturedPackets) {
    let (mut world, captured) = fixture();
    item_use_tests::hold_air_item(&mut world, identifier, 1, std::sync::Arc::from([]));
    if metadata != 0 {
        world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            let mut stack = player.selected_stack().unwrap().clone();
            stack.metadata = metadata;
            ui.inventory_ledger_mut(&mut player)
                .apply(&InventoryEvent::Slot(InventorySlotEvent {
                    identity: SlotIdentity {
                        container: ContainerIdentity {
                            window_id: Some(0),
                            slot_type: None,
                            dynamic_id: None,
                        },
                        slot: 0,
                    },
                    stack,
                    storage_item: None,
                }));
        });
    }
    let records = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let liquid = records
        .iter()
        .find(|record| {
            record.name.as_ref() == liquid
                && serde_json::from_str::<serde_json::Value>(&record.canonical_state).unwrap()
                    [assets::facts::BlockProperty::LiquidDepth.name()]["value"]
                    .as_u64()
                    == Some(u64::from(depth))
        })
        .unwrap()
        .sequential_id;
    let id = |name: &str| {
        records
            .iter()
            .find(|record| record.name.as_ref() == name)
            .unwrap()
            .sequential_id
    };
    if identifier == FROG_SPAWN_IDENTIFIER {
        set_held_block_runtime_id(
            &mut world,
            records
                .iter()
                .find(|record| record.name.as_ref() == FROG_SPAWN_IDENTIFIER)
                .unwrap()
                .sequential_id,
        );
    }
    let mut updates = vec![
        protocol::BlockUpdateEvent {
            dimension: 0,
            position: [4, 2, 6],
            layer: 0,
            network_id: liquid,
        },
        protocol::BlockUpdateEvent {
            dimension: 0,
            position: [4, 2, 5],
            layer: 0,
            network_id: id(behind),
        },
    ];
    if obstructed {
        updates.push(protocol::BlockUpdateEvent {
            dimension: 0,
            position: [4, 2, 7],
            layer: 0,
            network_id: id("minecraft:stone"),
        });
    }
    {
        let mut client_world = world.resource_mut::<session_world::ClientWorld>();
        let stream = client_world.stream_mut().unwrap();
        stream
            .submit(3, protocol::WorldEvent::BlockUpdates(updates))
            .unwrap();
        test_time::eventually("liquid fixture commit", || {
            stream.poll([4.5, 2.620_01, 8.5], 0);
            stream.committed_sequence() >= 3
        });
    }
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    world
        .run_system_cached(crate::block_use::retain_block_use_pick)
        .unwrap();
    (world, captured)
}

#[test]
fn empty_bucket_clicks_the_liquid_source_instead_of_the_block_behind_it() {
    assert!(
        protocol::vanilla_item_registry()
            .iter()
            .any(|entry| entry.identifier.as_ref() == EMPTY_BUCKET_IDENTIFIER)
    );
    for liquid in ["minecraft:water", "minecraft:lava"] {
        let (mut world, mut captured) =
            liquid_fixture(EMPTY_BUCKET_IDENTIFIER, 0, liquid, 0, false);
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(transaction_targets(&mut captured), [[4, 2, 6]], "{liquid}");
        let player = world.resource::<client_state::PlayerRuntime>();
        assert_eq!(player.selected_stack().unwrap().metadata, 0);
        assert_eq!(player.selected_stack().unwrap().count, 1);
    }
}

/// Negotiates the buckets and holds `held` before water of `depth`.
fn bucket_fixture(held: &str, depth: u8) -> (World, client_session::CapturedPackets) {
    let (mut world, captured) =
        liquid_fixture(EMPTY_BUCKET_IDENTIFIER, 0, "minecraft:water", depth, false);
    hold_bucket(&mut world, held);
    (world, captured)
}

fn hold_bucket(world: &mut World, held: &str) {
    let registry = protocol::ItemRegistryEvent {
        entries: BUCKETS
            .into_iter()
            .map(|(identifier, network_id)| protocol::ItemRegistryEntry {
                identifier: identifier.into(),
                network_id,
                component_based: false,
                version: protocol::ItemRegistryVersion::None,
                components: None,
                component_digest: [0; 32],
                negotiated_max_stack_size: Some(16),
                canonical_empty_component_data: true,
                item_tags: [].into(),
            })
            .collect(),
    };
    assert!(
        world
            .resource_mut::<session_world::ClientWorld>()
            .stream_mut()
            .unwrap()
            .seed_item_registry(registry.clone())
    );
    world
        .resource_mut::<client_state::PlayerRuntime>()
        .inventory
        .ledger_mut()
        .apply_registry(&registry);
    let (_, network_id) = BUCKETS.into_iter().find(|(name, _)| *name == held).unwrap();
    item_use_tests::hold_air_stack(world, network_id, 1, [].into());
}

const BUCKETS: [(&str, i32); 4] = [
    (EMPTY_BUCKET_IDENTIFIER, 300),
    ("minecraft:water_bucket", 301),
    ("minecraft:lava_bucket", 302),
    ("minecraft:powder_snow_bucket", 303),
];

#[test]
fn post_attack_bucket_fill_still_waits_after_an_actor_hit() {
    use gameplay::melee::{ActorHit, Crosshair};

    let (mut world, mut captured) = bucket_fixture(EMPTY_BUCKET_IDENTIFIER, 0);
    let source = water_cell(&world);
    let empty_bucket = predicted_item(&world);
    assert!(!attack_use_order_tests::admit_attack(
        &mut world,
        Crosshair::Actor(ActorHit {
            runtime_id: 99,
            distance: 1.0,
            point: [4.5, 2.5, 7.5],
        }),
        PlayerInputMode::Mouse,
    ));
    assert!(captured.drain().iter().any(protocol::is_actor_attack));

    world.run_system_cached(produce_block_use).unwrap();
    assert!(transaction_targets(&mut captured).is_empty());
    assert_eq!(water_cell(&world), source);
    assert_eq!(predicted_item(&world), empty_bucket);

    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    hold(&mut world, &mut router, vec![], vec![]);
    world.run_system_cached(produce_block_use).unwrap();
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(201));
    hold(&mut world, &mut router, vec![], vec![2]);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 2, 6]]);
    assert_ne!(water_cell(&world), source);
    assert_ne!(predicted_item(&world), empty_bucket);
}

/// The held item after every locally committed use.
fn predicted_item(world: &World) -> i32 {
    let player = world.resource::<client_state::PlayerRuntime>();
    let ui = world.resource::<UiRuntimeResource>();
    let selection = verified_use_selection(player, ui).unwrap();
    let revision = ui
        .inventory_ledger(player)
        .authoritative_slot_revision(selection.slot)
        .unwrap_or(0);
    world
        .resource::<BlockUseRuntime>()
        .inventory
        .predicted_selection(&selection, revision)
        .unwrap_or(selection)
        .item
        .network_id()
}

/// The main layer of the cell every bucket fixture fills with water.
fn water_cell(world: &World) -> u32 {
    layers(world, [4, 2, 6])[0]
}

/// The main and extra layer of `cell`.
fn layers(world: &World, cell: [i32; 3]) -> [u32; 2] {
    let client = world.resource::<session_world::ClientWorld>();
    let stream = client.stream().unwrap();
    let palette = sim::PaletteWorld::new(
        stream.collision_store(),
        world
            .resource::<PhysicsCollisionRegistries>()
            .registry(stream.network_id_mode()),
        stream.current_dimension(),
        Default::default(),
    );
    [
        palette.primary_runtime_id(cell).unwrap(),
        palette.extra_runtime_id(cell).unwrap(),
    ]
}

/// A block that takes the press decides what a bucket does to it, so only a sneaking press pours.
#[test]
fn a_bucket_pours_on_an_interactive_block_only_while_sneaking() {
    for (held, block) in [
        ("minecraft:water_bucket", "minecraft:cauldron"),
        ("minecraft:lava_bucket", "minecraft:cauldron"),
        ("minecraft:powder_snow_bucket", "minecraft:cauldron"),
        ("minecraft:water_bucket", "minecraft:composter"),
        ("minecraft:water_bucket", "minecraft:flower_pot"),
        ("minecraft:water_bucket", "minecraft:decorated_pot"),
    ] {
        for sneaking in [false, true] {
            let (mut world, mut captured) = fixture();
            frame_picks::update(&mut world, [4, 2, 6], block);
            hold_bucket(&mut world, held);
            let mut sample = gameplay::test_support::survival_mining::completed(102);
            sample.position = [4.5, 2.620_01, 8.5];
            sample.input.sneak_down = sneaking;
            world
                .resource_mut::<MovementTicker>()
                .enqueue_completed_physics(sample)
                .unwrap();
            // Low enough to hit a flower pot.
            let origin = frame_origin(
                &world,
                Vec3::new(4.5, 2.5, 8.5),
                Quat::from_rotation_x(-0.17),
            );
            world.resource_mut::<BlockUseRuntime>().clear_picks();
            retain_pick(&mut world, &origin);
            let cells = |world: &World| [[4, 2, 6], [4, 2, 7]].map(|cell| layers(world, cell));
            let before = cells(&world);
            let held_before = predicted_item(&world);
            world.run_system_cached(produce_block_use).unwrap();
            let case = format!("{held} on {block}, sneaking {sneaking}");
            assert_eq!(transaction_targets(&mut captured), [[4, 2, 6]], "{case}");
            assert_eq!(cells(&world) != before, sneaking, "{case}");
            let left_over = if sneaking { 300 } else { held_before };
            assert_eq!(predicted_item(&world), left_over, "{case}");
        }
    }
}

/// A swimmer who scoops the water they are in falls from that tick, not a round trip later.
#[test]
fn a_bucket_moves_water_before_the_server_answers() {
    let source = water_cell(&bucket_fixture(EMPTY_BUCKET_IDENTIFIER, 0).0);
    let air = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap()
    .iter()
    .find(|record| record.name.as_ref() == "minecraft:air")
    .unwrap()
    .sequential_id;
    // Some servers name air as the block of an item that places none.
    for (held, depth, moved, left_over, block) in [
        (EMPTY_BUCKET_IDENTIFIER, 0, air, 301, 0),
        ("minecraft:water_bucket", 1, source, 300, 0),
        (EMPTY_BUCKET_IDENTIFIER, 0, air, 301, air),
        ("minecraft:water_bucket", 1, source, 300, air),
    ] {
        let (mut world, mut captured) = bucket_fixture(held, depth);
        receive_held_block_runtime_id(&mut world, block, Some(air));
        assert_ne!(water_cell(&world), moved, "{held}");
        world.run_system_cached(produce_block_use).unwrap();
        let uses = captured
            .drain()
            .iter()
            .filter_map(item_use)
            .collect::<Vec<_>>();
        assert_eq!(uses.len(), 1, "{held}");
        assert!(uses[0].predicted_success, "{held}");
        assert_eq!(water_cell(&world), moved, "{held}");
        assert_eq!(predicted_item(&world), left_over, "{held}");
    }
}

#[test]
fn frogspawn_uses_the_liquid_aware_pick_for_water_sources() {
    let (mut world, mut captured) =
        liquid_fixture(FROG_SPAWN_IDENTIFIER, 0, "minecraft:water", 0, false);
    let eye = Vec3::new(4.5, 4.0, 8.5);
    let rotation = Quat::from_rotation_x(-0.42);
    let origin = frame_origin(&world, eye, rotation);
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    retain_pick(&mut world, &origin);
    world.insert_resource(origin);
    world.insert_resource(LocalViewPose::new(eye, rotation));
    let pick = world
        .resource::<BlockUseRuntime>()
        .pick(world.resource::<MovementTicker>())
        .expect("frogspawn should retain a frame pick");
    assert!(matches!(
        pick.liquid_hit(),
        Some(gameplay::block_use::PickResult::Block(hit)) if hit.position == [4, 2, 6]
    ));
    world.run_system_cached(produce_block_use).unwrap();
    let uses = captured
        .drain()
        .iter()
        .filter_map(item_use)
        .collect::<Vec<_>>();
    assert_eq!(uses.len(), 1);
    assert!(uses[0].predicted_success);
    // The transaction keeps the clicked water position; the placement
    // destination sent in the preceding start-use packet is the cell above.
    assert_eq!(uses[0].position, [4, 2, 6]);
    assert_eq!(uses[0].face, 1);
    assert_eq!(
        world
            .resource::<BlockUseRuntime>()
            .last_success_destination(),
        Some([4, 3, 6])
    );
}

#[test]
fn glass_bottle_clicks_the_water_source_instead_of_the_block_behind_it() {
    assert!(
        protocol::vanilla_item_registry()
            .iter()
            .any(|entry| entry.identifier.as_ref() == GLASS_BOTTLE_IDENTIFIER)
    );
    let (mut world, mut captured) =
        liquid_fixture(GLASS_BOTTLE_IDENTIFIER, 0, "minecraft:water", 0, false);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 2, 6]]);
    let player = world.resource::<client_state::PlayerRuntime>();
    assert_eq!(player.selected_stack().unwrap().count, 1);
}

#[test]
fn boats_target_water_instead_of_the_block_behind_it() {
    for item in [
        "minecraft:oak_boat",
        "minecraft:oak_chest_boat",
        "minecraft:bamboo_raft",
    ] {
        let (mut world, mut captured) = liquid_fixture(item, 0, "minecraft:water", 0, false);
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(transaction_targets(&mut captured), [[4, 2, 6]], "{item}");
    }
}

#[test]
fn liquid_pick_keeps_flowing_liquids_other_items_and_solid_occluders_distinct() {
    for (item, metadata, depth, obstructed, expected) in [
        (EMPTY_BUCKET_IDENTIFIER, 0, 1, false, [4, 2, 5]),
        (EMPTY_BUCKET_IDENTIFIER, 8, 0, false, [4, 2, 5]),
        ("minecraft:water_bucket", 0, 0, false, [4, 2, 5]),
        ("minecraft:diamond_sword", 0, 0, false, [4, 2, 5]),
        ("fixture:bucket", 0, 0, false, [4, 2, 5]),
        (EMPTY_BUCKET_IDENTIFIER, 0, 0, true, [4, 2, 7]),
        (GLASS_BOTTLE_IDENTIFIER, 0, 1, false, [4, 2, 5]),
        (GLASS_BOTTLE_IDENTIFIER, 0, 0, true, [4, 2, 7]),
        ("minecraft:oak_boat", 0, 1, false, [4, 2, 5]),
        ("minecraft:oak_boat", 8, 0, false, [4, 2, 6]),
        ("minecraft:oak_boat", 0, 0, true, [4, 2, 7]),
        ("fixture:oak_boat", 0, 0, false, [4, 2, 5]),
    ] {
        let (mut world, mut captured) =
            liquid_fixture(item, metadata, "minecraft:water", depth, obstructed);
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(
            transaction_targets(&mut captured),
            [expected],
            "{item} {depth} {obstructed}"
        );
    }
}

/// Vanilla uses the ordinary hit first, so a chest behind water opens; a sneaking press or a
/// block whose use fails falls back to the water.
#[test]
fn a_block_that_takes_the_use_wins_over_the_liquid_in_front_of_it() {
    for item in ["minecraft:oak_boat", EMPTY_BUCKET_IDENTIFIER] {
        for (behind, sneaking, expected) in [
            ("minecraft:chest", false, [4, 2, 5]),
            ("minecraft:chest", true, [4, 2, 6]),
            ("minecraft:jukebox", false, [4, 2, 6]),
        ] {
            let (mut world, mut captured) =
                liquid_fixture_before(item, 0, "minecraft:water", 0, false, behind);
            if sneaking {
                let mut sample = gameplay::test_support::survival_mining::completed(102);
                sample.position = [4.5, 2.620_01, 8.5];
                sample.input.sneak_down = true;
                world
                    .resource_mut::<MovementTicker>()
                    .enqueue_completed_physics(sample)
                    .unwrap();
            }
            world.run_system_cached(produce_block_use).unwrap();
            assert_eq!(
                transaction_targets(&mut captured),
                [expected],
                "{item} {behind} {sneaking}"
            );
        }
    }
}

/// A charged respawn anchor takes the use from a boat; an empty one leaves it to the water.
#[test]
fn a_charged_respawn_anchor_wins_over_the_liquid_in_front_of_it() {
    let property = assets::facts::BlockProperty::RespawnAnchorCharge.name();
    for (charge, expected) in [(0, [4, 2, 6]), (1, [4, 2, 5])] {
        let (mut world, mut captured) =
            liquid_fixture("minecraft:oak_boat", 0, "minecraft:water", 0, false);
        frame_picks::update_state(&mut world, [4, 2, 5], |block| {
            block.name.as_ref() == "minecraft:respawn_anchor"
                && serde_json::from_str::<serde_json::Value>(&block.canonical_state).unwrap()
                    [property]["value"]
                    == charge
        });
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(transaction_targets(&mut captured), [expected], "{charge}");
    }
}

/// Only a placement tests actor boxes, so aiming at the liquid collects none.
#[test]
fn aiming_at_the_liquid_does_not_collect_actor_boxes() {
    let (mut world, _) = liquid_fixture("minecraft:oak_boat", 0, "minecraft:water", 0, false);
    let aim = |world: &mut World| {
        let (observed, allocations) = test_alloc::measure(|| frame_picks::target(world));
        assert_eq!(observed.unwrap().target.position, [4, 2, 6]);
        allocations
    };
    aim(&mut world);
    let alone = aim(&mut world);
    actor_use_tests::spawn_without_pick(
        &mut world,
        7.5,
        protocol::ActorKind::Player {
            uuid: [7; 16],
            username: "bystander".into(),
        },
    );
    assert_eq!(aim(&mut world), alone);
}

/// A held repeat uses a chest that appeared behind the water after its pick was taken.
#[test]
fn a_held_repeat_uses_a_chest_placed_after_the_saved_pick() {
    let (mut world, mut captured) = liquid_fixture_before(
        "minecraft:oak_boat",
        0,
        "minecraft:water",
        0,
        false,
        "minecraft:air",
    );
    frame_picks::update(&mut world, [4, 2, 4], "minecraft:stone");
    let state = world
        .resource::<MovementTicker>()
        .build_action_state()
        .unwrap();
    let mut physics = client_interaction::movement::LocalPhysicsController::default();
    physics.reanchor_network_position(state.position, state.tick, true);
    world.insert_resource(physics);
    hold_use(&mut world);
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    LIQUID_RAYS.with(|count| count.set(0));
    frame_picks::retain(&mut world, [4.5, 2.5, 8.5], Quat::IDENTITY);
    frame_picks::update(&mut world, [4, 2, 5], "minecraft:chest");
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 2, 5]]);
    assert_eq!(LIQUID_RAYS.with(std::cell::Cell::get), 0);
}

/// A streaming gap beyond a loaded source cannot erase the independently available liquid pick.
#[test]
fn a_valid_liquid_pick_survives_an_unavailable_ordinary_query() {
    let (mut world, mut captured) =
        liquid_fixture(EMPTY_BUCKET_IDENTIFIER, 0, "minecraft:water", 0, false);
    let eye = [4.5, 2.5, 11.5];
    {
        let registry = world.resource::<PhysicsCollisionRegistries>();
        let client = world.resource::<session_world::ClientWorld>();
        let stream = client.stream().unwrap();
        let source = PaletteWorld::new(
            stream.collision_store(),
            registry.registry(stream.network_id_mode()),
            0,
            Default::default(),
        )
        .primary_runtime_id([4, 2, 6])
        .unwrap();
        let _ = (registry, client);
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        let sequence = stream.committed_sequence() + 1;
        stream
            .submit(
                sequence,
                protocol::WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                    dimension: 0,
                    position: [4, 2, 12],
                    layer: 0,
                    network_id: source,
                }]),
            )
            .unwrap();
        test_time::eventually("stream-boundary liquid source", || {
            stream.poll(eye, 0);
            stream.committed_sequence() >= sequence
        });
    }
    {
        let mut movement = world.resource_mut::<MovementTicker>();
        movement.reset(7, 100, eye);
        movement.set_source(gameplay::movement::MovementSource::Physics);
        let mut sample = gameplay::test_support::survival_mining::completed(101);
        sample.position = eye;
        movement.enqueue_completed_physics(sample).unwrap();
    }
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    let origin = frame_origin(
        &world,
        Vec3::from_array(eye),
        Quat::from_rotation_y(std::f32::consts::PI),
    );
    {
        let client = world.resource::<session_world::ClientWorld>();
        let stream = client.stream().unwrap();
        let registry = world.resource::<PhysicsCollisionRegistries>();
        let ray = origin.outbound_ray().unwrap();
        let vector = |v: Vec3| sim::Vec3::new(f64::from(v.x), f64::from(v.y), f64::from(v.z));
        for liquids in [false, true] {
            let query = PaletteWorld::new(
                stream.collision_store(),
                registry.registry(stream.network_id_mode()),
                0,
                assets::block_shapes::PickContext {
                    liquids,
                    ..Default::default()
                },
            )
            .block_interaction_ray_current(
                vector(ray.origin()),
                vector(ray.direction()),
                gameplay::mining::survival_reach(PlayerInputMode::Mouse),
            );
            if liquids {
                assert_eq!(
                    query
                        .expect("liquid source is fully known")
                        .unwrap()
                        .block_pos,
                    [4, 2, 12]
                );
            } else {
                assert!(
                    query.is_err(),
                    "ordinary ray must encounter the later streaming gap"
                );
            }
        }
    }
    world.insert_resource(origin);
    world
        .run_system_cached(crate::block_use::retain_block_use_pick)
        .unwrap();
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 2, 12]]);
}

/// Keeps the frame's frozen query alive across later world edits.
fn picked(world: &World) -> FramePick {
    world
        .resource::<BlockUseRuntime>()
        .pick(world.resource::<MovementTicker>())
        .unwrap()
}

#[test]
fn a_deferred_liquid_pick_sees_an_overlay_added_in_front_of_water() {
    use gameplay::block_use::PickResult;
    let (mut world, _) = liquid_fixture(EMPTY_BUCKET_IDENTIFIER, 0, "minecraft:water", 0, false);
    // A second layer off the ray keeps the liquid pass deferred even after the ordinary hit.
    let water = water_cell(&world);
    frame_picks::commit(
        &mut world,
        protocol::WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
            dimension: 0,
            position: [5, 2, 6],
            layer: 1,
            network_id: water,
        }]),
    );
    publish_fixed_pick(&mut world);
    let before = picked(&world);
    frame_picks::add_stone_overlay(&mut world, [4, 2, 7]);
    publish_fixed_pick(&mut world);
    let after = picked(&world);
    assert!(after.hits.liquid.is_none());
    assert!(matches!(
        after.hits.ordinary,
        Some(PickResult::Block(hit)) if hit.position == [4, 2, 7] && hit.overlay.is_some()
    ));
    assert_eq!(after.liquid_hit(), after.hits.ordinary);
    assert!(matches!(
        before.liquid_hit(),
        Some(PickResult::Block(hit)) if hit.position == [4, 2, 6] && hit.overlay.is_none()
    ));
}

/// A later item change must still see the water that was present in the picked frame.
#[test]
fn deferred_liquid_hit_matches_eager_geometry_across_item_and_world_changes() {
    let (mut world, _) = liquid_fixture(EMPTY_BUCKET_IDENTIFIER, 8, "minecraft:water", 0, false);
    let eager = |liquids| {
        let client = world.resource::<session_world::ClientWorld>();
        let stream = client.stream().unwrap();
        let registry = world.resource::<PhysicsCollisionRegistries>();
        let ray = world
            .resource::<InteractionOriginSnapshot>()
            .outbound_ray()
            .unwrap();
        let vector = |v: Vec3| sim::Vec3::new(f64::from(v.x), f64::from(v.y), f64::from(v.z));
        let hit = PaletteWorld::new(
            stream.collision_store(),
            registry.registry(stream.network_id_mode()),
            stream.current_dimension(),
            assets::block_shapes::PickContext {
                liquids,
                ..Default::default()
            },
        )
        .block_interaction_ray_current(
            vector(ray.origin()),
            vector(ray.direction()),
            gameplay::mining::survival_reach(PlayerInputMode::Mouse),
        )
        .unwrap()
        .unwrap();
        Some(gameplay::block_use::PickResult::Block(
            gameplay::block_use::BlockPick {
                position: hit.block_pos,
                face: hit.face,
                point: [
                    hit.hit_world.x as f32,
                    hit.hit_world.y as f32,
                    hit.hit_world.z as f32,
                ],
                indirect: false,
                overlay: hit.overlay,
            },
        ))
    };
    let (ordinary, liquid) = (eager(false), eager(true));
    LIQUID_RAYS.with(|count| count.set(0));
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    for _ in 0..4 {
        world
            .run_system_cached(crate::block_use::retain_block_use_pick)
            .unwrap();
    }
    let saved = picked(&world);
    assert_eq!(saved.hits.ordinary, ordinary);
    assert_eq!(
        frame_picks::target(&mut world).unwrap().target.position,
        [4, 2, 5]
    );
    assert_eq!(LIQUID_RAYS.with(std::cell::Cell::get), 0);
    item_use_tests::hold_air_stack(&mut world, 300, 1, std::sync::Arc::from([]));
    frame_picks::update(&mut world, [4, 2, 6], "minecraft:air");
    let observed = frame_picks::target(&mut world).unwrap();
    assert_eq!(observed.target.position, [4, 2, 6]);
    assert_eq!(saved.liquid_hit(), liquid);
    assert_eq!(picked(&world).liquid_hit(), liquid);
    assert_eq!(LIQUID_RAYS.with(std::cell::Cell::get), 1);
}

/// Over open water only the off-hand bucket reaches anything, so a block in the main hand clicks
/// the air instead of being placed against the water.
#[test]
fn an_offhand_bucket_scoops_open_water_past_a_main_hand_block() {
    let (mut world, mut captured) = liquid_fixture_before(
        EMPTY_BUCKET_IDENTIFIER,
        0,
        "minecraft:water",
        0,
        false,
        "minecraft:air",
    );
    hold_bucket(&mut world, "minecraft:powder_snow_bucket");
    let records = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let stone = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:stone")
        .unwrap();
    set_held_block_runtime_id(&mut world, stone.sequential_id);
    let mut player = world.resource_mut::<client_state::PlayerRuntime>();
    let ledger = player.inventory.ledger_mut();
    ledger.set_offhand_parity(true);
    ledger.apply(&protocol::InventoryEvent::Content(
        protocol::InventoryContentEvent {
            container: protocol::ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
            slots: [protocol::NetworkItemStack {
                network_id: 300,
                stack_network_id: 9,
                count: 1,
                ..protocol::NetworkItemStack::empty()
            }]
            .into(),
            storage_item: protocol::NetworkItemStack::empty(),
        },
    ));
    world.run_system_cached(produce_block_use).unwrap();
    use protocol::test_support::transactions::ItemUseAction;
    let uses: Vec<_> = captured
        .drain()
        .iter()
        .filter_map(item_use)
        .map(|used| (used.action, used.item.network_id, used.predicted_success))
        .collect();
    assert_eq!(uses.len(), 2, "{uses:?}");
    assert_eq!((uses[0].0, uses[0].1), (ItemUseAction::ClickAir, 303));
    assert_eq!(uses[1], (ItemUseAction::ClickBlock, 300, true));
    let client = world.resource::<session_world::ClientWorld>();
    assert_eq!(water_cell(&world), client.stream().unwrap().air_block_id());

    // With the main hand empty, a new press in the air uses the full bucket before the server
    // restates the slot.
    let empty = protocol::NetworkItemStack::empty;
    world
        .resource_mut::<client_state::PlayerRuntime>()
        .inventory
        .ledger_mut()
        .apply(&protocol::InventoryEvent::Content(
            protocol::InventoryContentEvent {
                container: protocol::ContainerIdentity::window(
                    protocol::PLAYER_INVENTORY_WINDOW_ID,
                ),
                slots: vec![empty(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)].into(),
                storage_item: empty(),
            },
        ));
    // An air press waits for the movement before it.
    super::riptide_tests::flush_and_acknowledge(&mut world);
    let mut blocks = world.resource_mut::<BlockUseRuntime>();
    blocks.forget_press_resolution();
    blocks.intention = Default::default();
    world
        .resource_mut::<client_interaction::item_use::ItemUseRuntime>()
        .observe_press(true);
    world
        .run_system_cached(crate::item_use::produce_item_use)
        .unwrap();
    let used: Vec<_> = captured
        .drain()
        .iter()
        .filter_map(item_use)
        .map(|used| used.item.network_id)
        .collect();
    assert!(!used.contains(&300), "{used:?}");
    assert_eq!(used.last(), Some(&301), "{used:?}");
}
