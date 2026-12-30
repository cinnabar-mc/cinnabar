//! Mixed physical input uses the real bounded session FIFO and the production cursor.
use super::*;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use protocol::ActorUseAction;

/// Supplies known equipment authority for a second empty hotbar cell.
fn selection_fixture() -> (World, client_session::CapturedPackets) {
    let (mut world, captured) = mouse_fixture();
    world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
        let mut player = world.resource_mut::<client_state::PlayerRuntime>();
        ui.publish_local_runtime_id(&mut player, 7, 42).unwrap();
        ui.inventory_ledger_mut(&mut player)
            .apply(&InventoryEvent::Slot(InventorySlotEvent {
                identity: SlotIdentity {
                    container: ContainerIdentity {
                        window_id: Some(0),
                        slot_type: None,
                        dynamic_id: None,
                    },
                    slot: 1,
                },
                stack: protocol::NetworkItemStack::empty(),
                storage_item: None,
            }));
    });
    (world, captured)
}

/// Appends one complete button gesture to the same backend stream as ordinary mouse input.
fn tap(world: &mut World, button: MouseButton) {
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .unwrap();
    for state in [ButtonState::Pressed, ButtonState::Released] {
        let event = MouseButtonInput {
            button,
            state,
            window,
        };
        world
            .resource_mut::<Messages<MouseButtonInput>>()
            .write(event);
        world
            .resource_mut::<Messages<WindowEvent>>()
            .write(event.into());
    }
}

/// Appends a wheel selection without introducing another ordering source.
fn next_slot(world: &mut World) {
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .unwrap();
    world.resource_mut::<Messages<WindowEvent>>().write(
        MouseWheel {
            unit: MouseScrollUnit::Line,
            phase: bevy::input::touch::TouchPhase::Moved,
            x: 0.0,
            y: -1.0,
            window,
        }
        .into(),
    );
}

/// Projects outgoing actor transactions into action and selected-slot order.
fn actor_order(captured: &mut client_session::CapturedPackets) -> Vec<(ActorUseAction, i32)> {
    captured
        .drain()
        .iter()
        .filter_map(observe_transaction)
        .filter_map(|tx| tx.actor_use().cloned())
        .map(|tx| (tx.action.unwrap(), tx.slot))
        .collect()
}

#[test]
fn ordered_mouse_attack_select_attack_uses_each_slots_descriptor_in_order() {
    let (mut world, mut captured) = selection_fixture();
    tap(&mut world, MouseButton::Left);
    next_slot(&mut world);
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert_eq!(
        actor_order(&mut captured),
        [(ActorUseAction::Attack, 0), (ActorUseAction::Attack, 1)]
    );
    assert_eq!(
        world
            .resource::<client_state::PlayerRuntime>()
            .selected_hotbar_slot(),
        Some(1)
    );
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert!(captured.drain().is_empty());
}

/// An ordered Use tap on the actor ahead interacts with it, except while eating, which ignores
/// the press entirely.
#[test]
fn ordered_mouse_use_while_eating_does_not_interact_with_the_actor() {
    for eating in [false, true] {
        let (mut world, mut captured) = mouse_fixture();
        if eating {
            attack_while_using_tests::start_eating(&mut world);
        } else {
            item_use_tests::hold_air_item(&mut world, "minecraft:golden_apple", 2, [].into());
        }
        tap(&mut world, MouseButton::Right);
        mouse_frame(&mut world, MouseButton::Left, &[]);
        let interactions = actor_order(&mut captured)
            .into_iter()
            .filter(|(action, _)| *action == ActorUseAction::Interact)
            .count();
        assert_eq!(interactions, usize::from(!eating), "eating {eating}");
    }
}

#[test]
fn ordered_mouse_use_before_attack_is_not_replaced_by_a_frame_wide_attack_veto() {
    let (mut world, mut captured) = mouse_fixture();
    tap(&mut world, MouseButton::Right);
    tap(&mut world, MouseButton::Left);
    tap(&mut world, MouseButton::Right);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert_eq!(
        actor_order(&mut captured),
        [(ActorUseAction::Interact, 0), (ActorUseAction::Attack, 0)],
        "the final use still respects the recent-attack rule"
    );
}

#[test]
fn ordered_mouse_attack_use_attack_preserves_both_attacks_and_the_use_timing_policy() {
    let (mut world, mut captured) = mouse_fixture();
    item_use_tests::hold_snowball(&mut world);
    world.insert_resource(crate::item_use::ModItemUsePolicy { pulse: true });
    tap(&mut world, MouseButton::Left);
    tap(&mut world, MouseButton::Right);
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    let packets = captured.drain();
    let kinds: Vec<_> = packets
        .iter()
        .filter_map(observe_transaction)
        .map(|tx| {
            if let Some(actor) = tx.actor_use() {
                assert_eq!(actor.action, Some(ActorUseAction::Attack));
                "attack"
            } else {
                assert!(tx.item_use().is_some());
                "use"
            }
        })
        .collect();
    assert_eq!(kinds, ["attack", "use", "attack"]);
}

#[test]
fn ordered_mouse_full_at_each_selection_prefix_never_repeats_an_accepted_attack() {
    for capacity in [3, 4] {
        let (mut world, _) = selection_fixture();
        let (network, mut captured) =
            NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(capacity);
        world.insert_resource(network);
        tap(&mut world, MouseButton::Left);
        next_slot(&mut world);
        tap(&mut world, MouseButton::Left);
        mouse_frame(&mut world, MouseButton::Left, &[]);
        let mut attacks = actor_order(&mut captured);
        assert!(!crate::ordered_interactions::pending(&world));
        assert_eq!(attacks, [(ActorUseAction::Attack, 0)]);
        for _ in 0..3 {
            mouse_frame(&mut world, MouseButton::Left, &[]);
            attacks.extend(actor_order(&mut captured));
        }
        assert_eq!(attacks, [(ActorUseAction::Attack, 0)]);
        assert!(!crate::ordered_interactions::pending(&world));
    }
}

#[test]
fn ordered_mouse_a_refused_attack_cannot_replay_its_old_pick_or_pose() {
    let (mut world, _) = mouse_fixture();
    let (network, mut captured) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(2);
    for _ in 0..2 {
        network
            .send_inventory_packet(protocol::swing_arm_packet(42, protocol::SwingSource::Build))
            .unwrap();
    }
    world.insert_resource(network);
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert!(!crate::ordered_interactions::pending(&world));
    assert!(actor_order(&mut captured).is_empty());
    world.insert_resource(InteractionOriginSnapshot::default());
    world.insert_resource(LocalViewPose::new(
        Vec3::new(30.0, 30.0, 30.0),
        Quat::from_rotation_y(1.0),
    ));
    mouse_frame(&mut world, MouseButton::Left, &[]);
    let packets = captured.drain();
    let attacks: Vec<_> = packets
        .iter()
        .filter_map(observe_transaction)
        .filter_map(|tx| tx.actor_use().cloned())
        .collect();
    assert!(
        attacks.is_empty(),
        "a refused attack must not replay with an old pose"
    );
}

#[test]
fn ordered_mouse_ui_cancellation_keeps_local_selection_and_drops_its_later_attack() {
    let (mut world, _) = selection_fixture();
    let (network, mut captured) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(2);
    for _ in 0..2 {
        network
            .send_inventory_packet(protocol::swing_arm_packet(42, protocol::SwingSource::Build))
            .unwrap();
    }
    world.insert_resource(network);
    next_slot(&mut world);
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert!(!crate::ordered_interactions::pending(&world));
    assert_eq!(
        world
            .resource::<client_state::PlayerRuntime>()
            .selected_hotbar_slot(),
        Some(1)
    );
    captured.drain();
    world.resource_mut::<client_state::ScreenFocus>().ui_focused = true;
    mouse_frame(&mut world, MouseButton::Left, &[]);
    world.resource_mut::<client_state::ScreenFocus>().ui_focused = false;
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert!(captured.drain().is_empty());
    assert_eq!(
        world
            .resource::<client_state::PlayerRuntime>()
            .inventory
            .pending_hotbar_selection(),
        Some(1),
        "the local selection still awaits its tick announcement"
    );
    assert_eq!(
        world
            .resource::<client_state::PlayerRuntime>()
            .selected_hotbar_slot(),
        Some(1)
    );
}

/// Publishes old movement without marking any tick as belonging to this input frame.
fn older_tick(world: &mut World) {
    let mut sample = gameplay::test_support::survival_mining::completed(102);
    sample.position = [4.5, 2.620_01, 8.5];
    world
        .resource_mut::<MovementTicker>()
        .enqueue_completed_physics(sample)
        .unwrap();
}

/// Admits completed movement and supplies its matching successful-write receipts.
fn flush_movement(world: &mut World) {
    world.resource_scope(|world, mut movement: Mut<MovementTicker>| {
        let network = world.resource::<NetworkHandle<PackApplication>>();
        let mut written = Vec::new();
        gameplay::movement::flush_player_auth_inputs_guarded(
            &mut movement,
            gameplay::movement::OUTBOX_CAPACITY,
            Some(gameplay::test_support::survival_mining::evidence()),
            |identity, packet, guard, _| {
                network.send_physics_packet(identity, packet, guard)?;
                written.push(identity);
                Ok::<(), client_session::PacketSendError>(())
            },
        )
        .unwrap();
        for identity in written {
            assert!(movement.acknowledge_physics_send(identity));
        }
    });
}

/// A committed selection and a hand edge share the same ordering boundary as a wheel change.
#[test]
fn ordered_mouse_mod_selection_waits_for_older_movement_before_attack_or_use() {
    use protocol::test_support::packets::equipment;
    for (button, ordered, eating) in [
        (MouseButton::Left, true, false),
        (MouseButton::Right, true, false),
        (MouseButton::Left, false, false),
        (MouseButton::Left, false, true),
    ] {
        let (mut world, mut captured) = selection_fixture();
        if eating {
            attack_while_using_tests::start_eating(&mut world);
        }
        world.init_resource::<crate::modding::inventory::DeferredSelection>();
        older_tick(&mut world);
        if ordered {
            tap(&mut world, button);
            route_mouse(&mut world, button, &[], |_| {});
        } else {
            let input = hold(&mut world, &mut Default::default(), vec![], vec![1]);
            assert!(input.ordered.is_none());
        }
        world
            .run_system_cached_with(crate::modding::inventory::apply_selection, 1)
            .unwrap();
        world
            .run_system_cached(crate::melee::prepare_melee)
            .unwrap();
        world
            .run_system_cached(crate::melee::produce_attacks)
            .unwrap();
        assert!(captured.drain().is_empty(), "nothing may overtake tick 102");
        assert_eq!(
            world
                .resource::<client_state::PlayerRuntime>()
                .selected_hotbar_slot(),
            Some(0)
        );

        flush_movement(&mut world);
        world
            .run_system_cached(crate::item_use::produce_item_use)
            .unwrap();
        let packets = captured.drain();
        let movement = packets
            .iter()
            .position(|p| {
                protocol::player_auth_input_trace_sample(p).is_some_and(|sample| sample.tick == 102)
            })
            .unwrap();
        let selection = packets
            .iter()
            .position(|p| equipment(p).is_some_and(|report| report.selected_slot == 1))
            .unwrap();
        let hands: Vec<_> = packets
            .iter()
            .enumerate()
            .filter_map(|(index, packet)| {
                let transaction = observe_transaction(packet)?;
                let actor = transaction.actor_use()?;
                Some((index, actor.runtime_id, actor.slot, actor.action))
            })
            .collect();
        assert_eq!(hands.len(), 1, "{button:?} ordered={ordered}: {hands:?}");
        let (hand, actor, slot, action) = hands[0];
        assert_eq!((actor, slot), (99, 1));
        if button == MouseButton::Left {
            assert_eq!(action, Some(ActorUseAction::Attack));
        }
        assert!(
            movement < selection && selection < hand,
            "{button:?} ordered={ordered}"
        );
    }
}

#[test]
fn ordered_mouse_older_movement_and_held_release_fence_the_entire_mixed_burst() {
    for release in [false, true] {
        let (mut world, mut captured) = selection_fixture();
        older_tick(&mut world);
        if release {
            world
                .resource_mut::<MovementTicker>()
                .hold_release_after_tick(
                    102,
                    vec![protocol::swing_arm_packet(42, protocol::SwingSource::Build)],
                );
        }
        next_slot(&mut world);
        tap(&mut world, MouseButton::Left);
        mouse_frame(&mut world, MouseButton::Left, &[]);
        assert!(
            captured.drain().is_empty(),
            "no interaction can overtake old movement or release"
        );
        assert_eq!(
            world
                .resource::<client_state::PlayerRuntime>()
                .selected_hotbar_slot(),
            Some(if release { 0 } else { 1 }),
            "selection is local, so only an accepted release can still refuse it",
        );
        flush_movement(&mut world);
        assert_eq!(
            world.resource::<MovementTicker>().has_held_release(),
            release
        );
        captured.drain();
        mouse_frame(&mut world, MouseButton::Left, &[]);
        assert_eq!(
            actor_order(&mut captured),
            [],
            "blocked frame must expire; release carrier present: {release}",
        );
        assert!(!world.resource::<MovementTicker>().has_held_release());
    }
}

#[test]
fn ordered_mouse_expiry_or_binding_authority_change_cannot_replay_a_refused_tap() {
    for expire in [false, true] {
        let (mut world, _) = mouse_fixture();
        let (network, mut captured) =
            NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(2);
        for _ in 0..2 {
            network
                .send_inventory_packet(protocol::swing_arm_packet(42, protocol::SwingSource::Build))
                .unwrap();
        }
        world.insert_resource(network);
        tap(&mut world, MouseButton::Left);
        mouse_frame(&mut world, MouseButton::Left, &[]);
        assert!(!crate::ordered_interactions::pending(&world));
        captured.drain();
        if expire {
            world
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(
                    gameplay::interaction_authority::MAX_PENDING_INTERACTION_MILLIS + 1,
                ));
        } else {
            world
                .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
                .replace_bindings(semantic_input::ControlSettings::default())
                .unwrap();
        }
        mouse_frame(&mut world, MouseButton::Left, &[]);
        mouse_frame(&mut world, MouseButton::Left, &[]);
        assert!(captured.drain().is_empty());
    }
}

#[test]
fn ordered_mouse_actor_runtime_reuse_cannot_redirect_a_refused_press() {
    let (mut world, _) = mouse_fixture();
    let (network, mut captured) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(2);
    for _ in 0..2 {
        network
            .send_inventory_packet(protocol::swing_arm_packet(42, protocol::SwingSource::Build))
            .unwrap();
    }
    world.insert_resource(network);
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert!(!crate::ordered_interactions::pending(&world));
    captured.drain();
    actor_use_tests::spawn(&mut world, 7.8);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert!(actor_order(&mut captured).is_empty());
}

#[test]
fn ordered_mouse_pick_remapping_preserves_repeated_pick_requests() {
    use launcher::menu::settings_options::{BindingId, SettingsOptions};
    let (mut world, mut captured) = mouse_fixture();
    world.init_resource::<client_state::GameplayScreenControls>();
    let mut settings = SettingsOptions::default();
    assert!(settings.remap(
        BindingId::PickItem.row(false).unwrap(),
        semantic_input::PhysicalControl::MouseButton(4)
    ));
    world
        .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
        .replace_bindings(settings.controls().unwrap())
        .unwrap();
    mouse_frame(&mut world, MouseButton::Left, &[]);
    captured.drain();
    tap(&mut world, MouseButton::Back);
    tap(&mut world, MouseButton::Back);
    mouse_frame(&mut world, MouseButton::Back, &[]);
    assert_eq!(
        captured.drain(),
        vec![protocol::actor_pick_request_packet(99, false); 2]
    );
}

#[test]
fn ordered_mouse_refused_use_and_attack_expire_with_their_frame() {
    let (mut world, _) = mouse_fixture();
    let (network, mut captured) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(2);
    for _ in 0..2 {
        network
            .send_inventory_packet(protocol::swing_arm_packet(42, protocol::SwingSource::Build))
            .unwrap();
    }
    world.insert_resource(network);
    tap(&mut world, MouseButton::Right);
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert!(actor_order(&mut captured).is_empty());
    let mut sent = Vec::new();
    for _ in 0..3 {
        mouse_frame(&mut world, MouseButton::Left, &[]);
        sent.extend(actor_order(&mut captured));
    }
    assert_eq!(sent, []);
}

#[test]
fn ordered_mouse_refused_actor_use_suppresses_the_pose_until_a_fresh_press() {
    let (mut world, _) = mouse_fixture();
    item_use_tests::hold_air_item(&mut world, "minecraft:iron_sword", 1, [].into());
    actor_use_tests::sync_local_player(
        &mut world,
        protocol_ids::ActorDataKey::InteractText,
        protocol::ActorMetadataValue::String("action.interact.fixture".into()),
    );
    mouse_frame(&mut world, MouseButton::Right, &[]);
    let (network, mut captured) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(2);
    let filler = protocol::swing_arm_packet(42, protocol::SwingSource::Build);
    for _ in 0..2 {
        network.send_inventory_packet(filler.clone()).unwrap();
    }
    world.insert_resource(network);

    mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Pressed]);
    assert_eq!(captured.drain(), [filler.clone(), filler]);
    let runtime = world.resource::<BlockUseRuntime>();
    assert!(!runtime.press_pending());
    assert!(!runtime.press_consumed(), "the send was refused");
    assert!(runtime.suppresses_held_pose(), "the actor took the pose");

    mouse_frame(&mut world, MouseButton::Right, &[]);
    assert!(captured.drain().is_empty(), "the refused press must expire");
    assert!(world.resource::<BlockUseRuntime>().suppresses_held_pose());
    assert!(
        world
            .resource::<SemanticInputSnapshot>()
            .phase(Action::Use)
            .held
    );

    mouse_frame(
        &mut world,
        MouseButton::Right,
        &[ButtonState::Released, ButtonState::Pressed],
    );
    assert_eq!(actor_order(&mut captured), [(ActorUseAction::Interact, 0)]);
    assert!(world.resource::<BlockUseRuntime>().press_consumed());

    actor_use_tests::remove(&mut world);
    actor_use_tests::clear_line(&mut world);
    mouse_frame(
        &mut world,
        MouseButton::Right,
        &[ButtonState::Released, ButtonState::Pressed],
    );
    assert!(!world.resource::<BlockUseRuntime>().suppresses_held_pose());
}

#[test]
fn ordered_mouse_refused_cake_use_suppresses_the_pose() {
    for full in [false, true] {
        let (mut world, _) = mouse_fixture();
        actor_use_tests::remove(&mut world);
        item_use_tests::hold_air_item(&mut world, "minecraft:iron_sword", 1, [].into());
        let cake = [4, 2, 6];
        let eye = [4.5, 2.375, 8.5];
        set_blocks(&mut world, eye, &[(cake, "minecraft:cake")]);
        world.resource_mut::<BlockUseRuntime>().clear_picks();
        frame_picks::retain(&mut world, eye, Quat::IDENTITY);
        mouse_frame(&mut world, MouseButton::Right, &[]);

        let (network, mut captured) =
            NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(8);
        let filler = protocol::swing_arm_packet(42, protocol::SwingSource::Build);
        if full {
            for _ in 0..8 {
                network.send_inventory_packet(filler.clone()).unwrap();
            }
        }
        world.insert_resource(network);

        mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Pressed]);
        if full {
            assert_eq!(captured.drain(), vec![filler; 8]);
        } else {
            assert_eq!(transaction_targets(&mut captured), [cake]);
        }
        let runtime = world.resource::<BlockUseRuntime>();
        assert!(!runtime.press_pending());
        assert_eq!(runtime.press_consumed(), !full);
        assert!(runtime.suppresses_held_pose(), "full={full}");
    }
}

#[test]
fn ordered_mouse_fresh_sword_pose_recovers_after_an_expired_press_behind_a_stop() {
    let (mut world, _) = mouse_fixture();
    actor_use_tests::remove(&mut world);
    item_use_tests::hold_air_item(&mut world, "minecraft:iron_sword", 1, [].into());
    let chest = [4, 2, 6];
    let eye = [4.5, 2.375, 8.5];
    set_blocks(&mut world, eye, &[(chest, "minecraft:chest")]);
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    frame_picks::retain(&mut world, eye, Quat::IDENTITY);
    mouse_frame(&mut world, MouseButton::Right, &[]);

    let (network, mut captured) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(8);
    world.insert_resource(network);
    mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Pressed]);
    assert_eq!(transaction_targets(&mut captured), [chest]);
    let runtime = world.resource::<BlockUseRuntime>();
    assert!(runtime.suppresses_held_pose());
    let destination = runtime.last_success_destination().unwrap();

    let filler = protocol::swing_arm_packet(42, protocol::SwingSource::Build);
    let network = world.resource::<NetworkHandle<PackApplication>>();
    for _ in 0..8 {
        network.send_inventory_packet(filler.clone()).unwrap();
    }
    mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Released]);
    assert!(world.resource::<BlockUseRuntime>().stopping());
    actor_use_tests::clear_line(&mut world);
    mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Pressed]);
    assert!(world.resource::<BlockUseRuntime>().stopping());
    assert_eq!(captured.drain(), vec![filler; 8]);

    mouse_frame(&mut world, MouseButton::Right, &[]);
    assert_eq!(
        captured.drain(),
        [protocol::stop_item_use_on_packet(42, destination)]
    );
    let runtime = world.resource::<BlockUseRuntime>();
    assert!(!runtime.stopping());
    assert!(runtime.press_consumed(), "item-use admission is unchanged");
    assert!(
        world
            .resource::<SemanticInputSnapshot>()
            .phase(Action::Use)
            .held
    );
    assert!(
        !runtime.suppresses_held_pose(),
        "the fresh air hold can block"
    );
}

/// The previous press was left to the server, and the next one expires behind its owed stop.
/// The new hold may use the off hand again.
#[test]
fn ordered_mouse_expired_press_frees_the_off_hand() {
    let (mut world, _) = mouse_fixture();
    actor_use_tests::remove(&mut world);
    item_use_tests::hold_air_item(&mut world, "minecraft:iron_sword", 1, [].into());
    let eye = [4.5, 2.375, 8.5];
    set_blocks(&mut world, eye, &[([4, 2, 6], "minecraft:chest")]);
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    frame_picks::retain(&mut world, eye, Quat::IDENTITY);
    mouse_frame(&mut world, MouseButton::Right, &[]);

    let (network, mut captured) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(8);
    world.insert_resource(network);
    mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Pressed]);
    captured.drain();
    let mut runtime = world.resource_mut::<BlockUseRuntime>();
    runtime.forget_press_resolution();
    runtime.leave_press_to_server();

    let filler = protocol::swing_arm_packet(42, protocol::SwingSource::Build);
    let network = world.resource::<NetworkHandle<PackApplication>>();
    for _ in 0..8 {
        network.send_inventory_packet(filler.clone()).unwrap();
    }
    mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Released]);
    let runtime = world.resource::<BlockUseRuntime>();
    assert!(runtime.stopping());
    assert!(runtime.server_decides_press());
    mouse_frame(&mut world, MouseButton::Right, &[ButtonState::Pressed]);
    let runtime = world.resource::<BlockUseRuntime>();
    assert!(runtime.stopping(), "the press expired behind the stop");
    assert!(!runtime.server_decides_press());
    assert!(!runtime.holds_off_offhand());
}

#[test]
fn ordered_mouse_backend_keyboard_focus_reset_discards_the_whole_batch() {
    let (mut world, mut captured) = mouse_fixture();
    world
        .resource_mut::<Messages<WindowEvent>>()
        .write(bevy::input::keyboard::KeyboardFocusLost.into());
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert_eq!(attack_count(&mut captured), 0);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    tap(&mut world, MouseButton::Left);
    mouse_frame(&mut world, MouseButton::Left, &[]);
    assert_eq!(attack_count(&mut captured), 1);
}

#[path = "review.rs"]
mod review;

#[test]
fn unordered_mod_selection_announces_equipment_before_the_same_frame_throw() {
    use protocol::test_support::packets::equipment;
    let (mut world, mut captured) = selection_fixture();
    world.init_resource::<crate::modding::inventory::DeferredSelection>();
    world
        .resource_mut::<client_state::PlayerRuntime>()
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Creative);
    item_use_tests::hold_snowball(&mut world);
    item_use_tests::set_air_stack(&mut world, 1, 300, 16, std::sync::Arc::from([]));
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    older_tick(&mut world);
    let input = hold(&mut world, &mut Default::default(), vec![], vec![2]);
    assert!(input.ordered.is_none());
    world
        .run_system_cached_with(crate::modding::inventory::apply_selection, 1)
        .unwrap();
    world
        .run_system_cached(crate::melee::produce_attacks)
        .unwrap();
    assert!(captured.drain().is_empty());
    flush_movement(&mut world);
    world
        .run_system_cached(crate::item_use::produce_item_use)
        .unwrap();
    let packets = captured.drain();
    let movement = packets
        .iter()
        .position(|p| {
            protocol::player_auth_input_trace_sample(p).is_some_and(|sample| sample.tick == 102)
        })
        .unwrap();
    let selection = packets
        .iter()
        .position(|p| equipment(p).is_some_and(|report| report.selected_slot == 1))
        .unwrap();
    let hand = packets
        .iter()
        .position(|p| {
            observe_transaction(p)
                .is_some_and(|tx| tx.item_use().is_some_and(|item| item.slot == 1))
        })
        .unwrap();
    assert!(movement < selection && selection < hand);
}

/// A wheel edge starts at the player's actual slot, even if an older tick just drained.
#[test]
fn ordered_mouse_mod_selection_yields_to_a_newer_wheel_edge() {
    let (mut world, mut captured) = selection_fixture();
    world.insert_resource(crate::modding::inventory::inventory_guest());
    world.init_resource::<crate::modding::inventory::DeferredSelection>();
    older_tick(&mut world);
    world
        .run_system_cached_with(crate::modding::inventory::apply_selection, 1)
        .unwrap();
    assert!(
        world
            .resource::<crate::modding::inventory::DeferredSelection>()
            .pending()
    );
    flush_movement(&mut world);
    next_slot(&mut world);
    tap(&mut world, MouseButton::Left);
    route_mouse(&mut world, MouseButton::Left, &[], |_| {});
    world
        .run_system_cached(crate::modding::inventory::apply_inventory_requests)
        .unwrap();
    assert!(
        world
            .resource::<crate::modding::inventory::DeferredSelection>()
            .pending()
    );
    admit_mouse(&mut world);
    assert_eq!(actor_order(&mut captured), [(ActorUseAction::Attack, 1)]);
    assert!(
        !world
            .resource::<crate::modding::inventory::DeferredSelection>()
            .pending()
    );
    assert_eq!(
        world
            .resource::<client_state::PlayerRuntime>()
            .selected_hotbar_slot(),
        Some(1)
    );
}

#[test]
fn ordered_mouse_mod_selection_yields_to_explicit_reselection_of_the_current_slot() {
    let (mut world, mut captured) = selection_fixture();
    world.init_resource::<crate::modding::inventory::DeferredSelection>();
    older_tick(&mut world);
    world
        .run_system_cached_with(crate::modding::inventory::apply_selection, 1)
        .unwrap();
    world
        .run_system_cached_with(
            crate::hotbar::ordered::select,
            semantic_input::HOTBAR_DIGIT_ACTIONS[0],
        )
        .unwrap();
    flush_movement(&mut world);
    assert!(!crate::modding::inventory::drain_deferred_selection(
        &mut world, true
    ));
    let player = world.resource::<client_state::PlayerRuntime>();
    assert_eq!(player.selected_hotbar_slot(), Some(0));
    assert_eq!(player.inventory.pending_hotbar_selection(), None);
    assert!(
        captured
            .drain()
            .iter()
            .all(|p| protocol::test_support::packets::equipment(p).is_none())
    );
}

/// The pick pass follows item maintenance. A flushed release is not a flushed slot change.
#[test]
fn unordered_mod_selection_fences_a_pick_behind_an_accepted_release() {
    use protocol::test_support::packets::equipment;
    let (mut world, mut captured) = selection_fixture();
    world.init_resource::<crate::modding::inventory::DeferredSelection>();
    older_tick(&mut world);
    world
        .resource_mut::<MovementTicker>()
        .hold_release_after_tick(
            102,
            vec![protocol::swing_arm_packet(42, protocol::SwingSource::Build)],
        );
    let input = hold(&mut world, &mut Default::default(), vec![], vec![]);
    assert!(input.ordered.is_none());
    world
        .resource_mut::<client_state::GameplayScreenControls>()
        .pick_block_pressed = true;
    world
        .run_system_cached_with(crate::modding::inventory::apply_selection, 1)
        .unwrap();
    flush_movement(&mut world);
    world
        .run_system_cached(crate::item_use::produce_item_use)
        .unwrap();
    assert!(
        world
            .resource::<crate::modding::inventory::DeferredSelection>()
            .pending()
    );
    world
        .run_system_cached(crate::pick_block::produce_pick_block)
        .unwrap();
    let pick = protocol::actor_pick_request_packet(99, false);
    assert!(!captured.drain().contains(&pick));

    // A fresh press after the equipment flush may use the new slot.
    world
        .run_system_cached(crate::item_use::produce_item_use)
        .unwrap();
    world
        .run_system_cached(crate::pick_block::produce_pick_block)
        .unwrap();
    let packets = captured.drain();
    let selected = packets
        .iter()
        .position(|p| equipment(p).is_some_and(|e| e.selected_slot == 1))
        .unwrap();
    let picked = packets.iter().position(|p| *p == pick).unwrap();
    assert!(selected < picked);
}

/// A light block only obstructs the published actor hit once the new hand is equipped.
#[test]
fn unordered_mod_selection_rechecks_light_block_obstruction_after_movement() {
    use gameplay::melee::Crosshair;
    let (mut world, mut captured) = selection_fixture();
    world.init_resource::<crate::modding::inventory::DeferredSelection>();
    let light = "minecraft:light_block_0";
    set_blocks(&mut world, [4.5, 2.5, 8.5], &[([4, 2, 7], light)]);
    set_hotbar_stack(&mut world, 1, Some(light));
    older_tick(&mut world);
    let input = hold(&mut world, &mut Default::default(), vec![], vec![1]);
    assert!(input.ordered.is_none());
    world
        .run_system_cached_with(crate::modding::inventory::apply_selection, 1)
        .unwrap();
    world
        .run_system_cached(crate::melee::prepare_melee)
        .unwrap();
    world
        .run_system_cached(crate::melee::produce_attacks)
        .unwrap();
    let pick = |world: &World| {
        world
            .resource::<crate::melee::MeleeTarget>()
            .attack
            .unwrap()
            .crosshair
    };
    assert!(matches!(pick(&world), Crosshair::Actor(hit) if hit.runtime_id == 99));
    assert!(captured.drain().is_empty());

    flush_movement(&mut world);
    world
        .run_system_cached(crate::item_use::produce_item_use)
        .unwrap();
    assert_eq!(
        world
            .resource::<client_state::PlayerRuntime>()
            .selected_hotbar_slot(),
        Some(1)
    );
    assert_eq!(pick(&world), Crosshair::Block);
    assert!(!captured.drain().iter().any(|packet| {
        observe_transaction(packet).is_some_and(|transaction| transaction.actor_use().is_some())
    }));
}

#[test]
fn unordered_mod_selection_resumes_the_skipped_actor_press_once_after_movement() {
    use protocol::test_support::packets::equipment;
    for frames_after_press in 0..=2 {
        let (mut world, mut captured) = selection_fixture();
        let mut router = Default::default();
        world.init_resource::<crate::modding::inventory::DeferredSelection>();
        older_tick(&mut world);
        let input = hold(&mut world, &mut router, vec![], vec![2]);
        assert!(input.ordered.is_none());
        world
            .run_system_cached_with(crate::modding::inventory::apply_selection, 1)
            .unwrap();
        let before = world
            .resource_ref::<client_state::PlayerRuntime>()
            .last_changed();
        for _ in 0..3 {
            assert!(crate::modding::inventory::drain_deferred_selection(
                &mut world, true
            ));
            assert_eq!(
                world
                    .resource_ref::<client_state::PlayerRuntime>()
                    .last_changed(),
                before
            );
        }
        world
            .run_system_cached(crate::block_use::produce_block_use)
            .unwrap();
        assert!(captured.drain().is_empty());
        assert!(world.resource::<BlockUseRuntime>().press_pending());
        // Settle on the press, the release, or an idle frame after both edges.
        for frame in 0..frames_after_press {
            world
                .run_system_cached(crate::item_use::produce_item_use)
                .unwrap();
            let snapshot = hold(&mut world, &mut router, vec![], vec![]);
            let use_phase = snapshot.phases[semantic_input::Action::Use as usize];
            assert_eq!(use_phase.released, frame == 0);
            assert!(!use_phase.pressed && !use_phase.held);
            world
                .run_system_cached(crate::block_use::produce_block_use)
                .unwrap();
            assert!(world.resource::<BlockUseRuntime>().press_pending());
            assert!(captured.drain().is_empty());
        }
        flush_movement(&mut world);
        world
            .run_system_cached(crate::item_use::produce_item_use)
            .unwrap();
        assert!(!world.resource::<BlockUseRuntime>().press_pending());
        let packets = captured.drain();
        let selection = packets
            .iter()
            .position(|p| equipment(p).is_some_and(|report| report.selected_slot == 1))
            .unwrap();
        let hands: Vec<_> = packets
            .iter()
            .enumerate()
            .filter_map(|(index, packet)| {
                observe_transaction(packet)?
                    .actor_use()
                    .map(|actor| (index, actor.slot))
            })
            .collect();
        assert!(
            matches!(hands.as_slice(), [(index, 1)] if *index > selection),
            "{hands:?}"
        );
    }
}

#[test]
fn unordered_mod_selection_leaves_unchanged_resources_clean_while_waiting_or_reselecting() {
    use client_interaction::item_use::ItemUseRuntime;
    let (mut world, _) = selection_fixture();
    world.init_resource::<crate::modding::inventory::DeferredSelection>();
    older_tick(&mut world);
    let ticks = |world: &World| {
        (
            world
                .resource_ref::<client_state::PlayerRuntime>()
                .last_changed(),
            world.resource_ref::<UiRuntimeResource>().last_changed(),
            world.resource_ref::<ItemUseRuntime>().last_changed(),
        )
    };
    let before = ticks(&world);
    for slot in [0, 1, 0] {
        world
            .run_system_cached_with(crate::modding::inventory::apply_selection, slot)
            .unwrap();
        assert_eq!(ticks(&world), before);
        assert_eq!(
            world
                .resource::<crate::modding::inventory::DeferredSelection>()
                .pending(),
            slot == 1
        );
    }
}
