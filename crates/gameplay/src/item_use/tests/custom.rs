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
                max_draw_ticks: 20,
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

/// Seeds the same negotiated shooter and projectile definitions that selection reads.
fn shooter_world(registry: protocol::ItemRegistryEvent) -> client_world::WorldAuthority {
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
    assert!(world.seed_item_registry(registry));
    world
}

#[test]
fn custom_use_quick_charge_loads_at_the_shortened_duration() {
    let world = shooter_world(shooter_registry(true, false, true, false));
    let extra_data = protocol::edit_item_extra(
        &[0; 10],
        &protocol::ItemNbtEdit {
            enchantments: Some(vec![(
                i16::from(protocol_ids::Enchantment::QuickCharge.wire_value()),
                1,
            )]),
            ..Default::default()
        },
    )
    .unwrap();
    let weapon = NetworkItemStack {
        network_id: 15000,
        count: 1,
        stack_network_id: 1,
        nbt_digest: Sha256::digest(&extra_data).into(),
        extra_data,
        ..NetworkItemStack::empty()
    };
    let air_use = crate::item_use::selection::air_use_for_stack(&weapon, &world, None);
    let selected = FrozenMiningSelection {
        slot: 0,
        item: VerifiedNetworkItemStack::try_new(weapon.clone(), weapon.nbt_digest).unwrap(),
    };
    for elapsed in [14, 15] {
        let mut runtime = ItemUseRuntime::default();
        let mut input = UseFrame {
            air_use,
            charge_projectile: Some(assets::item_use::ItemProjectileRole::Arrow.into()),
            selection: Some(selected.clone()),
            ..frame(10, true)
        };
        runtime.observe_press(true);
        assert!(runtime.step(&input).started);
        assert_eq!(runtime.active_timing(), Some((10, 15)));
        input.tick += elapsed;
        input.held = false;
        assert_eq!(runtime.step(&input).released, elapsed < 15);
        assert_eq!(
            matches!(
                runtime.crossbows.air_use(&input),
                Some(AirUse::Instant { .. })
            ),
            elapsed == 15
        );
    }
}

#[test]
fn custom_use_ammunition_respects_search_order_and_consumes_only_on_charge_or_shot() {
    use crate::item_use::selection::{loading_projectile, needs_met, selected_air_use};
    use protocol::{
        ContainerIdentity, InventoryAuthority, InventoryEvent, InventorySlotEvent,
        OFFHAND_WINDOW_ID as OFFHAND, PLAYER_INVENTORY_WINDOW_ID as INVENTORY, SlotIdentity,
    };
    for (charge, offhand, inventory, creative) in [
        (true, false, false, false),
        (true, true, false, false),
        (true, true, true, false),
        (true, false, true, true),
        (false, false, true, false),
        (false, true, true, false),
    ] {
        let registry = shooter_registry(charge, offhand, inventory, creative);
        let world = shooter_world(registry.clone());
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
            inventory || offhand
        );
        if inventory || offhand {
            for creative in [true, false] {
                let mut runtime = ItemUseRuntime::default();
                let input = |tick, held| UseFrame {
                    air_use: selected_air_use(&player, &world),
                    charge_projectile: loading_projectile(&player, &world, creative),
                    creative,
                    ..item_frame(tick, held, selection(0, 15000), "fixture:shooter")
                };
                runtime.observe_press(true);
                assert!(runtime.step(&input(10, true)).started);
                assert!(runtime.take_ammunition().is_none());
                if charge {
                    runtime.step(&input(30, true));
                } else {
                    release_direct_shot(&mut runtime, input(12, false));
                }
                if creative {
                    assert!(runtime.take_ammunition().is_none());
                    continue;
                }
                let source = runtime
                    .take_ammunition()
                    .expect("shot or charge consumes ammo");
                let ledger = player.inventory.ledger_mut();
                assert!(ledger.settle_ammunition(source));
                assert!(runtime.take_ammunition().is_none());
                assert_eq!(ledger.backing_stack(2).is_none(), !offhand);
                assert_eq!(
                    ledger.authoritative_gear_slot_state(
                        inventory::inventory_ledger::InventoryTarget::Offhand
                    ) == Some(inventory::PlayerInventorySlot::Empty),
                    offhand
                );
            }
        }
    }
}

/// Checks the minimum draw power and retries an unadmitted direct shot.
fn release_direct_shot(runtime: &mut ItemUseRuntime, mut release: UseFrame) {
    let mut early = runtime.clone();
    assert!(early.step(&release).released);
    assert!(early.take_ammunition().is_none());

    release.tick += 1;
    let mut swings = SwingTracker::default();
    step_and_send(runtime, &mut swings, &release, 1, 6, |_| {
        Err(BatchSendError::Full)
    });
    assert!(runtime.is_using());
    assert!(runtime.take_ammunition().is_none());
    step_and_send(runtime, &mut swings, &release, 1, 6, |packets| {
        assert_eq!(use_kind(&packets[0]), "release");
        Ok(())
    });
    assert!(!runtime.is_using());
    assert!(
        runtime
            .crossbows
            .verified_projectile(
                release.hand,
                release.selection.as_ref().unwrap(),
                release.inventory_revision
            )
            .is_none()
    );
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
    let cooldown = action.unwrap().cooldown().unwrap();
    let mut runtime = ItemUseRuntime::default();
    runtime.observe_press(true);
    let mut input = item_frame(100, true, selection(0, 15000), "fixture:instant");
    input.air_use = action;
    assert!(!runtime.step(&input).started);
    assert!(!runtime.cooldown_ready(cooldown, 107));
    assert!(runtime.cooldown_ready(cooldown, 108));
    assert!(matches!(
        action,
        Some(AirUse::ServerRepeat {
            shooter: Some(_),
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
                max_draw_ticks: 20,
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

#[test]
fn custom_use_charge_threshold_is_independent_of_use_depletion() {
    check_unenchanted_charge(100, &[19, 20, 99, 100]);
}

#[test]
fn custom_use_short_duration_does_not_load_an_unenchanted_shooter() {
    check_unenchanted_charge(10, &[10]);
}

/// Checks a 20-tick draw against the declared duration and release times.
fn check_unenchanted_charge(duration: u32, releases: &[u64]) {
    let mut components = (**shooter_registry(true, false, true, false).entries[0]
        .components
        .as_ref()
        .unwrap())
    .clone();
    components.use_duration_ticks = Some(duration);
    let action = registered_air_use(15000, "fixture:shooter", components);
    for &elapsed in releases {
        let mut runtime = ItemUseRuntime::default();
        let input = |tick, held| UseFrame {
            air_use: action,
            charge_projectile: Some(assets::item_use::ItemProjectileRole::Arrow.into()),
            ..item_frame(tick, held, selection(0, 15000), "fixture:shooter")
        };
        runtime.observe_press(true);
        assert!(runtime.step(&input(10, true)).started);
        assert_eq!(runtime.active_timing(), Some((10, duration)));
        let release = input(10 + elapsed, false);
        assert_eq!(
            runtime.step(&release).released,
            elapsed < u64::from(duration)
        );
        assert_eq!(
            runtime
                .crossbows
                .verified_projectile(
                    release.hand,
                    release.selection.as_ref().unwrap(),
                    release.inventory_revision
                )
                .flatten()
                .is_some(),
            elapsed.min(u64::from(duration)) >= 20
        );
    }
}

#[test]
fn custom_use_modifier_cooldown_requires_an_admitted_draw() {
    for (ready, always) in [(false, false), (false, true), (true, false)] {
        let action = registered_air_use(
            15000,
            "fixture:draw",
            protocol::ItemComponents {
                shooter: Some(protocol::ItemShooter {
                    max_draw_ticks: 20,
                    charge_on_draw: true,
                    ..Default::default()
                }),
                use_duration_ticks: Some(100),
                use_modifiers_present: true,
                use_movement_modifier_bits: Some(0.5_f64.to_bits()),
                use_start_always: always,
                use_cooldown: Some(protocol::ItemUseCooldown {
                    category: "fixture:draw".into(),
                    ticks: 8,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let mut runtime = ItemUseRuntime::default();
        runtime.observe_press(true);
        let outcome = runtime.step(&UseFrame {
            air_use: Some(action),
            ready,
            ..item_frame(10, true, selection(0, 15000), "fixture:draw")
        });
        assert_eq!(outcome.started, ready || always);
        assert_eq!(
            runtime.cooldown_ready(action.cooldown().unwrap(), 11),
            !outcome.started
        );
    }
}

#[test]
fn custom_use_draw_alone_does_not_start_a_use_cooldown() {
    let action = registered_air_use(
        15000,
        "fixture:draw",
        protocol::ItemComponents {
            shooter: Some(protocol::ItemShooter {
                max_draw_ticks: 20,
                ..Default::default()
            }),
            use_duration_ticks: Some(100),
            use_cooldown: Some(protocol::ItemUseCooldown {
                category: "fixture:draw".into(),
                ticks: 8,
            }),
            ..Default::default()
        },
    );
    let mut runtime = ItemUseRuntime::default();
    runtime.observe_press(true);
    assert!(
        runtime
            .step(&UseFrame {
                air_use: action,
                ..item_frame(10, true, selection(0, 15000), "fixture:draw")
            })
            .started
    );
    assert!(runtime.cooldown_ready(action.unwrap().cooldown().unwrap(), 11));
}

#[test]
fn custom_use_modifiers_can_sustain_instant_and_always_start_loaded_shots() {
    for (draw_ticks, always, expected) in [(0, false, true), (20, false, false), (20, true, true)] {
        let action = registered_air_use(
            15000,
            "fixture:modifier",
            protocol::ItemComponents {
                shooter: Some(protocol::ItemShooter {
                    max_draw_ticks: draw_ticks,
                    charge_on_draw: draw_ticks > 0,
                    ..Default::default()
                }),
                use_duration_ticks: Some(100),
                use_modifiers_present: true,
                use_movement_modifier_bits: Some(0.5_f64.to_bits()),
                use_start_always: always,
                ..Default::default()
            },
        )
        .unwrap()
        .with_crossbow_charge(true);
        let mut runtime = ItemUseRuntime::default();
        runtime.observe_press(true);
        let mut input = item_frame(10, true, selection(0, 15000), "fixture:modifier");
        input.air_use = Some(action);
        input.ready = draw_ticks == 0;
        assert_eq!(runtime.step(&input).started, expected);
        assert_eq!(runtime.movement_modifier(), expected.then_some(0.5));
    }
}

#[test]
fn custom_use_attack_clock_waits_for_a_successful_release() {
    check_attack_clock(true, &[19, 20], 20);
}

#[test]
fn custom_use_ammo_free_shot_requires_minimum_power_for_attack_cooldown() {
    check_attack_clock(false, &[0, 2, 3], 3);
}

/// Checks when a loading or ammunition-free direct shot starts its attack clock.
fn check_attack_clock(charge_on_draw: bool, releases: &[u64], minimum: u64) {
    let action = registered_air_use(
        15000,
        "fixture:draw",
        protocol::ItemComponents {
            shooter: Some(protocol::ItemShooter {
                max_draw_ticks: 20,
                charge_on_draw,
                ..Default::default()
            }),
            use_duration_ticks: Some(100),
            attack: Some(protocol::ItemAttackTiming {
                attack_cooldown: Some(protocol::ItemAttackCooldown {
                    category: "fixture:draw".into(),
                    ticks: 8,
                }),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    let clock = action.unwrap().cooldown().unwrap();
    for &elapsed in releases {
        let mut runtime = ItemUseRuntime::default();
        runtime.observe_press(true);
        let mut input = item_frame(10, true, selection(0, 15000), "fixture:draw");
        input.air_use = action;
        if charge_on_draw {
            input.charge_projectile = Some(assets::item_use::ItemProjectileRole::Arrow.into());
        }
        assert!(runtime.step(&input).started);
        assert!(runtime.cooldown_ready(clock, 11));
        input.held = false;
        input.tick += elapsed;
        assert!(runtime.step(&input).released);
        assert_eq!(
            runtime.cooldown_ready(clock, input.tick + 7),
            elapsed < minimum
        );
        assert!(runtime.cooldown_ready(clock, input.tick + 8));
    }
}

#[test]
fn custom_use_rejected_release_keeps_the_original_draw_progress() {
    let action = registered_air_use(
        15000,
        "fixture:charge",
        protocol::ItemComponents {
            shooter: Some(protocol::ItemShooter {
                max_draw_ticks: 20,
                charge_on_draw: true,
                ..Default::default()
            }),
            use_duration_ticks: Some(100),
            ..Default::default()
        },
    );
    for elapsed in [19, 20] {
        let mut runtime = ItemUseRuntime::default();
        let mut swings = SwingTracker::default();
        let mut input = item_frame(10, true, selection(0, 15000), "fixture:charge");
        input.air_use = action;
        input.charge_projectile = Some(assets::item_use::ItemProjectileRole::Arrow.into());
        runtime.observe_press(true);
        assert!(runtime.step(&input).started);
        input.held = false;
        input.tick += elapsed;
        step_and_send(&mut runtime, &mut swings, &input, 1, 6, |_| {
            Err(BatchSendError::Full)
        });
        assert!(runtime.is_using());
        assert!(
            runtime
                .crossbows
                .verified_projectile(
                    input.hand,
                    input.selection.as_ref().unwrap(),
                    input.inventory_revision
                )
                .is_none()
        );
        input.tick += 100;
        step_and_send(&mut runtime, &mut swings, &input, 1, 6, |packets| {
            assert_eq!(use_kind(&packets[0]), "release");
            Ok(())
        });
        assert_eq!(
            runtime
                .crossbows
                .verified_projectile(
                    input.hand,
                    input.selection.as_ref().unwrap(),
                    input.inventory_revision
                )
                .flatten()
                .is_some(),
            elapsed == 20
        );
    }
}

#[test]
fn offhand_selection_respects_world_priority_ammunition_and_pending_use() {
    use crate::item_use::selection::{hand_needs_met, hand_projectile};
    use protocol::{ContainerIdentity, InventoryContentEvent, InventoryEvent, ItemUseHand};
    let registry = shooter_registry(true, false, true, false);
    let world = shooter_world(registry.clone());
    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    player.inventory.set_local_selected_slot(0);
    let ledger = player.inventory.ledger_mut();
    ledger.apply_registry(&registry);
    for (window, network_id) in [
        (protocol::PLAYER_INVENTORY_WINDOW_ID, 15001),
        (protocol::OFFHAND_WINDOW_ID, 15000),
    ] {
        let stack = NetworkItemStack {
            network_id,
            count: 1,
            stack_network_id: network_id,
            ..NetworkItemStack::empty()
        };
        ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(window),
            slots: Arc::from([stack]),
            storage_item: NetworkItemStack::empty(),
        }));
    }
    let mut runtime = ItemUseRuntime::default();
    let main = || Some(selection(0, 15001));
    assert_eq!(
        runtime
            .air_selection(&player, &world, main(), Some(1), None, false)
            .0,
        ItemUseHand::Mainhand
    );
    player.inventory.ledger_mut().set_offhand_parity(true);
    let primary = frame(1, true).air_use;
    assert_eq!(
        runtime
            .air_selection(&player, &world, main(), Some(1), primary, false)
            .0,
        ItemUseHand::Mainhand
    );
    let (hand, selected, revision, action, main_miss) =
        runtime.air_selection(&player, &world, main(), Some(1), None, false);
    assert_eq!(hand, ItemUseHand::Offhand);
    let Some(AirUse::Hold { needs, .. }) = action else {
        panic!("expected the secondary shooter")
    };
    assert!(hand_needs_met(&player, &world, needs, hand));
    assert!(hand_projectile(&player, &world, false, hand).is_some());
    assert!(hand_projectile(&player, &world, false, ItemUseHand::Mainhand).is_none());
    let mut input = UseFrame {
        main_miss,
        hand,
        selection: selected,
        inventory_revision: revision,
        air_use: action,
        ..frame(10, true)
    };
    runtime.observe_press(true);
    let started = runtime.step(&input);
    assert!(started.started);
    assert_eq!(kinds(&started), ["use", "use"]);
    let ids = started
        .packets
        .iter()
        .map(|packet| transaction(packet).item_use().unwrap().item.network_id)
        .collect::<Vec<_>>();
    assert_eq!(ids, [15001, 15000]);
    assert!(runtime.vetoes_build_action(&player, Some(&world)));
    assert_eq!(
        runtime
            .air_selection(&player, &world, main(), Some(1), primary, false)
            .0,
        hand
    );
    let pending = runtime.air_selection(&player, &world, None, None, None, false);
    // A hidden main-hand stack cannot hide the independently confirmed off-hand stack.
    assert_eq!(pending.0, hand);
    assert_eq!(pending.1, input.selection);
    input.tick += 1;
    input.selection = pending.1;
    assert!(runtime.step(&input).packets.is_empty());
    assert!(runtime.using_offhand());
    input.tick += 1;
    input.held = false;
    assert!(runtime.clone().step(&input).released);
    player
        .inventory
        .ledger_mut()
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
            slots: Arc::from([NetworkItemStack::empty()]),
            storage_item: NetworkItemStack::empty(),
        }));
    (
        input.hand,
        input.selection,
        input.inventory_revision,
        input.air_use,
        input.main_miss,
    ) = runtime.air_selection(&player, &world, None, None, None, false);
    assert!(runtime.step(&input).packets.is_empty());
    assert!(!runtime.is_using());
}

#[test]
fn offhand_bucket_preserves_the_main_hands_ordinary_hit() {
    use crate::{block_use::HeldPlacementInventory, interaction_authority::FrozenBlockObservation};
    use protocol::{ContainerIdentity, InventoryContentEvent, InventoryEvent};
    let registry = protocol::test_support::items::component_item_registry(
        assets::facts::EMPTY_BUCKET_IDENTIFIER,
        15002,
        16,
        0,
    );
    let world = shooter_world(registry.clone());
    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let ledger = player.inventory.ledger_mut();
    ledger.apply_registry(&registry);
    ledger.set_offhand_parity(true);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
        slots: Arc::from([NetworkItemStack {
            network_id: 15002,
            count: 1,
            stack_network_id: 2,
            ..NetworkItemStack::empty()
        }]),
        storage_item: NetworkItemStack::empty(),
    }));
    let main = selection(2, 15001);
    let collisions = crate::movement::PhysicsCollisionRegistries::from_assets(
        assets::pinned_block_registry_bytes(),
        &assets::read_registry_for_protocol(
            assets::pinned_block_registry_bytes(),
            assets::active_content_registry_protocol(),
        )
        .unwrap(),
        include_bytes!("../../../../assets/data/block-physics-v2259.bin"),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let hit = |y| FrozenBlockObservation::fixture([0, y, 0], 1, main.item.clone());
    // Over open water only the liquid ray hits, and the main hand must not inherit it.
    for ordinary in [Some(62), None] {
        let targets = HeldPlacementInventory::default()
            .use_targets(
                &player,
                (&world, &collisions),
                &main,
                ordinary.map(hit),
                || Some(hit(63)),
                |_| false,
            )
            .unwrap();
        assert_eq!(
            targets.primary.map(|hit| hit.target.position),
            ordinary.map(|y| [0, y, 0])
        );
        assert_eq!(targets.offhand.unwrap().target.position, [0, 63, 0]);
    }

    // A planting rule makes the same item use the ordinary target.
    let mut seeded = registry.entries[0].clone();
    let mut components = seeded.components.as_deref().cloned().unwrap_or_default();
    components.seed = Some(Arc::new(protocol::ItemSeed {
        crop_result: "minecraft:wheat".into(),
        plant_at: Arc::from([]),
        plant_at_any_solid_surface: false,
        plant_at_face: 1,
    }));
    seeded.components = Some(Arc::new(components));
    player
        .inventory
        .ledger_mut()
        .apply_registry(&protocol::ItemRegistryEvent {
            entries: Arc::from([seeded]),
        });
    let targets = HeldPlacementInventory::default()
        .use_targets(
            &player,
            (&world, &collisions),
            &main,
            Some(hit(62)),
            || Some(hit(63)),
            |_| false,
        )
        .unwrap();
    assert!(targets.offhand.is_none());
}
