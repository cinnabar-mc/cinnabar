//! Component items use the negotiated stack and the same tick and packet path as native items.
use super::server_repeat::registered_air_use;
use super::*;

#[test]
fn custom_use_holds_until_release_without_repeating_or_eating() {
    for (food, creative) in [(false, false), (false, true), (true, false), (true, true)] {
        let air_use = registered_air_use(
            15000,
            "fixture:held",
            protocol::ItemComponents {
                food,
                food_can_always_eat: food.then_some(true),
                use_animation: Some("none".into()),
                use_modifiers_present: true,
                use_movement_modifier_bits: Some(0.5_f64.to_bits()),
                use_duration_ticks: Some(1_999_980),
                ..Default::default()
            },
        );
        let item = |tick, held| UseFrame {
            air_use,
            creative,
            ..item_frame(tick, held, selection(0, 15000), "fixture:held")
        };
        let mut runtime = ItemUseRuntime::default();
        runtime.observe_press(true);
        let start = runtime.step(&item(100, true));
        assert_eq!(kinds(&start), ["use"]);
        assert!(start.started && start.swung.is_none());
        assert_eq!(runtime.active_timing(), Some((100, 1_999_980)));
        assert_eq!(runtime.take_local_using_item(), Some(true));
        for tick in [101, 105, 65_636, 2_000_055] {
            let input = item(tick, true);
            assert!(runtime.step(&input).packets.is_empty());
            assert_eq!(runtime.movement_modifier(), Some(0.5));
            runtime
                .send_progress_tick(
                    tick,
                    1,
                    input.selection.as_ref(),
                    Some(assets::facts::ItemUseAnimationFact::None),
                    |_| -> Result<(), ()> { panic!("silent use must not report eating") },
                )
                .unwrap();
            assert!(runtime.take_consume_step().is_none());
        }
        assert_eq!(kinds(&runtime.step(&item(2_000_056, false))), ["release"]);
        assert!(!runtime.is_using());
        assert_eq!(runtime.take_local_using_item(), Some(false));
        assert!(runtime.take_inventory_change().is_none());
        assert!(runtime.step(&item(2_000_057, false)).packets.is_empty());
    }
}

#[test]
fn custom_use_shooter_charges_then_fires_the_loaded_stack() {
    let air_use = registered_air_use(
        15000,
        "fixture:charge",
        protocol::ItemComponents {
            shooter: Some(protocol::ItemShooter {
                draws: true,
                charge_on_draw: true,
                ..Default::default()
            }),
            use_duration_ticks: Some(25),
            ..Default::default()
        },
    );
    let Some(draw @ AirUse::Hold { max_ticks: 25, .. }) = air_use else {
        panic!("missing charge action: {air_use:?}");
    };
    assert!(matches!(
        draw.with_crossbow_charge(true),
        AirUse::Instant { .. }
    ));
}

/// Builds a shooter that takes one custom projectile from the permitted inventory sources.
fn shooter_registry(
    charge: bool,
    offhand: bool,
    inventory: bool,
    creative: bool,
) -> protocol::ItemRegistryEvent {
    let mut bytes =
        b"\x0a\0\x0a\x0acomponents\x0a\x11minecraft:shooter\x05\x11max_draw_duration".to_vec();
    bytes.extend(1.0_f32.to_le_bytes());
    bytes.extend(b"\x01\x0echarge_on_draw");
    bytes.push(u8::from(charge));
    bytes.extend(b"\x09\x0aammunition\x0a\x02\x08\x04item\x0cfixture:ammo");
    for (name, value) in [
        ("use_offhand", offhand),
        ("search_inventory", inventory),
        ("use_in_creative", creative),
    ] {
        bytes.extend([1, name.len() as u8]);
        bytes.extend(name.as_bytes());
        bytes.push(u8::from(value));
    }
    bytes.extend(b"\0\0\x0a\x17minecraft:use_modifiers\x05\x0cuse_duration");
    bytes.extend(1.0_f32.to_le_bytes());
    bytes.extend([0, 0, 0]);
    let shooter = protocol::test_support::items::component_item_registry_payload(
        "fixture:shooter",
        15000,
        bytes,
    );
    let ammo = protocol::test_support::items::component_item_registry("fixture:ammo", 15001, 64, 0);
    protocol::ItemRegistryEvent {
        entries: Arc::from([shooter.entries[0].clone(), ammo.entries[0].clone()]),
    }
}

#[test]
fn custom_use_ammunition_obeys_each_search_location_and_creative_fallback() {
    use crate::item_use::selection::{loading_projectile, needs_met, selected_air_use};
    use protocol::{
        ContainerIdentity, InventoryAuthority, InventoryEvent, InventorySlotEvent,
        OFFHAND_WINDOW_ID as OFFHAND, PLAYER_INVENTORY_WINDOW_ID as INVENTORY, SlotIdentity,
    };
    for (charge, offhand, inventory, creative) in [
        (true, false, false, false),
        (true, true, false, false),
        (true, false, true, true),
        (false, false, true, false),
    ] {
        let registry = shooter_registry(charge, offhand, inventory, creative);
        let mut world = client_world::WorldAuthority::new(
            protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: protocol::air_network_id(false),
                block_network_ids_are_hashes: false,
            },
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            [0.0; 3],
            None,
        );
        assert!(world.seed_item_registry(registry.clone()));
        let mut player = player_state::PlayerState::new(1);
        player
            .facts
            .publish_player_game_mode(protocol::PlayerGameMode::Survival);
        player.inventory.set_local_selected_slot(0);
        let ledger = player.inventory.ledger_mut();
        ledger.apply_registry(&registry);
        ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
        let stack = |network_id, stack_network_id| NetworkItemStack {
            network_id,
            count: 1,
            stack_network_id,
            nbt_digest: Sha256::digest([]).into(),
            ..NetworkItemStack::empty()
        };
        let write = |player: &mut player_state::PlayerState, slot, network_id| {
            player
                .inventory
                .ledger_mut()
                .apply(&InventoryEvent::Slot(InventorySlotEvent {
                    identity: SlotIdentity {
                        container: ContainerIdentity::window(INVENTORY),
                        slot,
                    },
                    stack: stack(network_id, i32::from(slot) + 1),
                    storage_item: None,
                }));
        };
        write(&mut player, 0, 15000);
        let Some(AirUse::Hold {
            needs,
            max_ticks: 20,
            ..
        }) = selected_air_use(&player, &world)
        else {
            panic!("a drawing shooter must keep its declared duration");
        };
        assert!(!needs_met(&player, &world, needs));
        player
            .facts
            .publish_player_game_mode(protocol::PlayerGameMode::Creative);
        assert!(needs_met(&player, &world, needs));
        player
            .facts
            .publish_player_game_mode(protocol::PlayerGameMode::Survival);
        assert_eq!(
            loading_projectile(&player, &world, true).is_some(),
            creative
        );
        write(&mut player, 2, 15001);
        assert_eq!(needs_met(&player, &world, needs), inventory);
        player
            .inventory
            .ledger_mut()
            .apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
                container: ContainerIdentity::window(OFFHAND),
                slots: Arc::from([stack(15001, 4)]),
                storage_item: NetworkItemStack::empty(),
            }));
        assert_eq!(needs_met(&player, &world, needs), inventory || offhand);
        assert_eq!(
            loading_projectile(&player, &world, false).is_some(),
            charge && (inventory || offhand)
        );
    }
}

#[test]
fn custom_use_without_a_movement_value_or_consumer_does_not_start() {
    let action = registered_air_use(
        15000,
        "fixture:duration",
        protocol::ItemComponents {
            use_modifiers_present: true,
            use_duration_ticks: Some(20),
            ..Default::default()
        },
    );
    assert_eq!(action, None);
}

#[test]
fn custom_use_instant_shooter_keeps_its_category_without_a_held_draw() {
    let action = registered_air_use(
        15000,
        "fixture:instant",
        protocol::ItemComponents {
            shooter: Some(protocol::ItemShooter::default()),
            use_cooldown: Some(protocol::ItemUseCooldown {
                category: "fixture:shared".into(),
                ticks: 8,
            }),
            ..Default::default()
        },
    );
    assert!(matches!(
        action,
        Some(AirUse::ServerRepeat {
            cooldown: Some(Cooldown { ticks: 8, .. })
        })
    ));
}

#[test]
fn custom_use_loaded_shooter_keeps_charge_on_cooldown_and_spends_it_once_ready() {
    let draw = registered_air_use(
        15000,
        "fixture:launcher",
        protocol::ItemComponents {
            shooter: Some(protocol::ItemShooter {
                draws: true,
                charge_on_draw: true,
                ..Default::default()
            }),
            use_duration_ticks: Some(20),
            use_cooldown: Some(protocol::ItemUseCooldown {
                category: "fixture:clock".into(),
                ticks: 10,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let cooldown = draw.cooldown().unwrap();
    let item = |tick| UseFrame {
        air_use: Some(draw.with_crossbow_charge(true)),
        ..item_frame(tick, true, selection(0, 15000), "fixture:launcher")
    };
    let mut runtime = ItemUseRuntime::default();
    runtime.start_cooldown(cooldown, 100);
    runtime.observe_press(true);
    assert_eq!(kinds(&runtime.step(&item(105))), ["use"]);
    assert_eq!(runtime.crossbows.air_use(&item(110)), item(110).air_use);
    runtime.observe_press(true);
    assert_eq!(kinds(&runtime.step(&item(110))), ["use"]);
    assert_eq!(runtime.crossbows.air_use(&item(111)), Some(draw));
    assert!(!runtime.cooldown_ready(cooldown, 119));
    assert!(runtime.cooldown_ready(cooldown, 120));
}
