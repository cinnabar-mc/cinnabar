//! The off hand while only the server knows what the main hand's block click does.

use super::*;
use protocol::test_support::transactions::ItemUseAction::{self, ClickAir, ClickBlock};

const MAIN: i32 = 300;
const OFFHAND: i32 = 301;
const TARGET: [i32; 3] = [4, 2, 6];

/// One Use press on `clicked` with an item in each hand and off-hand parity on.
fn hands(
    main: &str,
    offhand: &str,
    offhand_block: i32,
    clicked: &str,
) -> (World, client_session::CapturedPackets) {
    let (mut world, captured) = fixture();
    frame_picks::update(&mut world, TARGET, clicked);
    let entry = |identifier: &str, network_id| protocol::ItemRegistryEntry {
        identifier: identifier.into(),
        network_id,
        component_based: false,
        version: protocol::ItemRegistryVersion::None,
        components: None,
        component_digest: [0; 32],
        negotiated_max_stack_size: Some(16),
        canonical_empty_component_data: true,
        item_tags: [].into(),
    };
    let registry = protocol::ItemRegistryEvent {
        entries: [entry(main, MAIN), entry(offhand, OFFHAND)].into(),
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
    item_use_tests::hold_air_stack(&mut world, MAIN, 1, [].into());
    let mut player = world.resource_mut::<client_state::PlayerRuntime>();
    let ledger = player.inventory.ledger_mut();
    ledger.set_offhand_parity(true);
    ledger.apply(&protocol::InventoryEvent::Content(
        protocol::InventoryContentEvent {
            container: protocol::ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
            slots: [protocol::NetworkItemStack {
                network_id: OFFHAND,
                stack_network_id: 9,
                count: 8,
                block_runtime_id: offhand_block,
                ..protocol::NetworkItemStack::empty()
            }]
            .into(),
            storage_item: protocol::NetworkItemStack::empty(),
        },
    ));
    (world, captured)
}

fn uses(captured: &mut client_session::CapturedPackets) -> Vec<(ItemUseAction, i32)> {
    captured
        .drain()
        .iter()
        .filter_map(item_use)
        .map(|used| (used.action, used.item.network_id))
        .collect()
}

/// The egg's click reaches the block and then the air, without a throw. The next press aims
/// at nothing and throws again.
#[test]
fn a_spawn_egg_click_keeps_the_off_hand_from_throwing_until_a_new_press() {
    let (mut world, mut captured) = hands(
        "minecraft:pig_spawn_egg",
        "minecraft:snowball",
        0,
        "minecraft:stone",
    );
    let use_in_air = |world: &mut World| {
        riptide_tests::flush_and_acknowledge(world);
        world
            .resource_mut::<client_interaction::item_use::ItemUseRuntime>()
            .observe_press(true);
        world
            .run_system_cached(crate::item_use::produce_item_use)
            .unwrap();
    };

    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(uses(&mut captured), [(ClickBlock, MAIN)]);
    use_in_air(&mut world);
    assert_eq!(uses(&mut captured), [(ClickAir, MAIN)]);

    world
        .resource_mut::<BlockUseRuntime>()
        .forget_press_resolution();
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_secs(1));
    use_in_air(&mut world);
    assert_eq!(uses(&mut captured), [(ClickAir, MAIN), (ClickAir, OFFHAND)]);
}

/// The server strips the log while Use is still down. The axe then has nothing left to do, but
/// the off-hand block still waits for a new press.
#[test]
fn a_hold_keeps_the_off_hand_idle_after_the_server_strips_the_log() {
    let gold = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap()
    .iter()
    .find(|block| block.name.as_ref() == "minecraft:gold_block")
    .unwrap()
    .sequential_id;
    for (left_to_server, expected) in [
        (true, vec![]),
        (false, vec![(ClickBlock, MAIN), (ClickBlock, OFFHAND)]),
    ] {
        let (mut world, mut captured) = hands(
            "minecraft:iron_axe",
            "minecraft:gold_block",
            i32::try_from(gold).unwrap(),
            "minecraft:oak_log",
        );
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(uses(&mut captured), [(ClickBlock, MAIN)]);
        if !left_to_server {
            world
                .resource_mut::<BlockUseRuntime>()
                .forget_press_resolution();
        }

        frame_picks::update(&mut world, TARGET, "minecraft:stripped_oak_log");
        hold_use(&mut world);
        let state = world
            .resource::<MovementTicker>()
            .build_action_state()
            .unwrap();
        let mut physics = client_interaction::movement::LocalPhysicsController::default();
        physics.reanchor_network_position(state.position, state.tick, true);
        world.insert_resource(physics);
        world.resource_mut::<BlockUseRuntime>().clear_picks();
        frame_picks::retain(&mut world, [4.5, 2.5, 8.5], Quat::IDENTITY);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(50));
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(uses(&mut captured), expected, "{left_to_server}");
    }
}
