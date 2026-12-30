//! The off hand while only the server knows what the main hand's block click does.

use super::*;
use protocol::test_support::transactions::ItemUseAction::{ClickAir, ClickBlock};

const EGG: i32 = 300;
const SNOWBALL: i32 = 301;

/// The egg's click reaches the block and then the air, without a throw. The next press aims
/// at nothing and throws again.
#[test]
fn a_spawn_egg_click_keeps_the_off_hand_from_throwing_until_a_new_press() {
    let (mut world, mut captured) = fixture();
    frame_picks::update(&mut world, [4, 2, 6], "minecraft:stone");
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
        entries: [
            entry("minecraft:pig_spawn_egg", EGG),
            entry("minecraft:snowball", SNOWBALL),
        ]
        .into(),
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
    item_use_tests::hold_air_stack(&mut world, EGG, 1, [].into());
    let mut player = world.resource_mut::<client_state::PlayerRuntime>();
    let ledger = player.inventory.ledger_mut();
    ledger.set_offhand_parity(true);
    ledger.apply(&protocol::InventoryEvent::Content(
        protocol::InventoryContentEvent {
            container: protocol::ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
            slots: [protocol::NetworkItemStack {
                network_id: SNOWBALL,
                stack_network_id: 9,
                count: 8,
                ..protocol::NetworkItemStack::empty()
            }]
            .into(),
            storage_item: protocol::NetworkItemStack::empty(),
        },
    ));
    let uses = |captured: &mut client_session::CapturedPackets| {
        captured
            .drain()
            .iter()
            .filter_map(item_use)
            .map(|used| (used.action, used.item.network_id))
            .collect::<Vec<_>>()
    };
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
    assert_eq!(uses(&mut captured), [(ClickBlock, EGG)]);
    use_in_air(&mut world);
    assert_eq!(uses(&mut captured), [(ClickAir, EGG)]);

    world
        .resource_mut::<BlockUseRuntime>()
        .forget_press_resolution();
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_secs(1));
    use_in_air(&mut world);
    assert_eq!(uses(&mut captured), [(ClickAir, EGG), (ClickAir, SNOWBALL)]);
}
