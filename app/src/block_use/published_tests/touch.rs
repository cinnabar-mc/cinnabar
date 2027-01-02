use super::*;
use crate::semantic_controls::TouchFood;
use client_interaction::item_use::ItemUseRuntime;
use semantic_input::{
    ControllerFrame, DeviceFrame, InputMode, KeyboardMouseFrame, TouchContact, touch,
};

#[test]
fn attack_slide_with_an_empty_hand_keeps_mining_stone() {
    use crate::semantic_controls::SemanticTouchTargets;
    use client_interaction::survival_mining::SurvivalMiningRuntime;

    let (mut world, _captured) = fixture();
    let stone = [4, 2, 6];
    set_blocks(&mut world, [4.5, 2.62, 8.5], &[(stone, "minecraft:stone")]);
    world.init_resource::<crate::melee::MeleeTarget>();
    world.init_resource::<client_presentation::aim_assist::AimAssistFrame>();
    world.init_resource::<client_presentation::camera::ServerCameraView>();
    world.init_resource::<SemanticTouchTargets>();
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    world
        .run_system_cached(super::retain_block_use_pick)
        .unwrap();
    let contact = |contact_id, hit_id| TouchContact {
        contact_id,
        activity_sequence: 0,
        position: [0.8, 0.8],
        delta: [0.; 2],
        hit_id: Some(hit_id),
    };
    for slide in [false, true] {
        let mut touches = vec![contact(1, touch::ATTACK)];
        if slide {
            attack_progress_tests::ticks(&mut world, 102, 103);
            touches.push(contact(2, touch::USE));
            world.resource_mut::<SemanticTouchTargets>().slide = Some(contact(1, touch::USE));
        }
        let snapshot = world
            .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
            .route_and_finalize(DeviceFrame {
                touches,
                ..Default::default()
            })
            .unwrap();
        world
            .resource_mut::<client_state::SemanticInputSnapshot>()
            .replace(snapshot);
        world.run_system_cached(produce_block_use).unwrap();
        assert!(!world.resource::<BlockUseRuntime>().press_consumed());
        world
            .run_system_cached(crate::melee::produce_attacks)
            .unwrap();
        assert_eq!(
            world
                .resource::<SurvivalMiningRuntime>()
                .destroying_target()
                .map(|(pos, _)| pos),
            Some(stone),
            "slide={slide}"
        );
    }
}

/// Publishes the touch Use button through the same router as physical contacts.
pub(super) fn touch_use(world: &mut World, held: bool) -> semantic_input::ActionSnapshot {
    let snapshot = world
        .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
        .route_and_finalize(DeviceFrame {
            touches: if held {
                vec![TouchContact {
                    contact_id: 1,
                    activity_sequence: 0,
                    position: [0.8, 0.8],
                    delta: [0.0; 2],
                    hit_id: Some(touch::USE),
                }]
            } else {
                Vec::new()
            },
            ..Default::default()
        })
        .unwrap();
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot.clone()),
    ));
    publish_fixed_pick(world);
    snapshot
}

/// A fresh hold at full hunger mines with ordinary food but still eats a golden apple.
#[test]
fn touch_block_hold_respects_the_selected_foods_appetite_requirement() {
    use crate::semantic_controls::SemanticTouchTargets;
    use crate::ui_runtime::gameplay_touch::{
        drive_gameplay_touch_targets, world_gestures::RAY_SETTLE_FRAMES,
    };
    use bevy::input::touch::{TouchInput, TouchPhase, Touches};
    use client_shell::ui_resources::UiPresentationResource;

    for (item, hunger, expected) in [
        ("minecraft:cooked_porkchop", 20.0, touch::ATTACK),
        ("minecraft:cooked_porkchop", 19.0, touch::USE),
        ("minecraft:golden_apple", 20.0, touch::USE),
    ] {
        let (mut world, _captured) = fixture();
        item_use_tests::hold_air_item(&mut world, item, 1, [].into());
        world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            let session_id = ui.session_id();
            ui.apply_local_attributes(
                &mut player,
                client_ui::ui_runtime::SequencedLocalAttributes {
                    session_id,
                    fifo_sequence: 1,
                    local_millis: 0,
                    server_tick: 1,
                    attributes: [protocol::ActorAttribute {
                        name: protocol_ids::Attribute::PlayerHunger.wire_name().into(),
                        min: 0.0,
                        max: 20.0,
                        current: hunger,
                        default: Some(20.0),
                        modifiers: [].into(),
                    }]
                    .into(),
                },
            )
            .unwrap();
        });
        let mut presentation = client_ui::test_support::mini_hud_presentation();
        presentation.enable_touch_controls(true);
        presentation
            .build(
                world.resource::<client_state::PlayerRuntime>(),
                world.resource::<UiRuntimeResource>(),
                0,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        world.insert_resource(UiPresentationResource(Box::new(presentation)));
        world.init_resource::<SemanticTouchTargets>();
        world.init_resource::<Touches>();
        world.init_resource::<Messages<TouchInput>>();
        world.init_resource::<crate::melee::MeleeTarget>();
        world.resource_mut::<crate::melee::MeleeTarget>().crosshair =
            Some(gameplay::melee::Crosshair::Block);
        let (window, size) = world
            .query::<(Entity, &Window)>()
            .single(&world)
            .map(|(id, w)| (id, w.size()))
            .unwrap();
        world.write_message(TouchInput {
            window,
            id: 1,
            phase: TouchPhase::Started,
            position: size * 0.5,
            force: None,
        });
        for _ in 0..RAY_SETTLE_FRAMES {
            world
                .run_system_cached(drive_gameplay_touch_targets)
                .unwrap();
        }
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(400));
        world
            .run_system_cached(drive_gameplay_touch_targets)
            .unwrap();
        let targets = world.resource::<SemanticTouchTargets>();
        assert_eq!(targets.target(1), Some(expected), "{item} at {hunger}");
        assert_eq!(targets.food_hold.is_some(), expected == touch::USE);
    }
}

/// Hold a golden apple with a snowball in the next slot, optionally starting the meal.
fn touch_food_fixture(already_eating: bool) -> (World, client_session::CapturedPackets, i32) {
    use crate::semantic_controls::{SemanticInputRuntime, SemanticTouchTargets};

    let (mut world, mut captured) = fixture();
    let vanilla = protocol::vanilla_item_registry();
    let entries = ["minecraft:golden_apple", "minecraft:snowball"].map(|name| {
        vanilla
            .iter()
            .find(|entry| entry.identifier.as_ref() == name)
            .unwrap()
            .clone()
    });
    let [apple, snowball] = entries.each_ref().map(|entry| entry.network_id);
    let registry = protocol::ItemRegistryEvent {
        entries: entries.into(),
    };
    {
        let mut client = world.resource_mut::<ClientWorld>();
        let stream = client.stream_mut().unwrap();
        assert!(stream.seed_item_registry(registry.clone()));
        stream.set_item_use_durations(std::sync::Arc::new(std::collections::BTreeMap::from([(
            Box::from("minecraft:golden_apple"),
            32,
        )])));
    }
    world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
        let mut player = world.resource_mut::<client_state::PlayerRuntime>();
        ui.publish_local_runtime_id(&mut player, 7, 42).unwrap();
        player.inventory.ledger_mut().apply_registry(&registry);
    });
    item_use_tests::hold_air_stack(&mut world, apple, 2, [].into());
    item_use_tests::set_air_stack(&mut world, 1, snowball, 16, [].into());
    world.insert_resource(SemanticInputRuntime::default());
    world.init_resource::<SemanticTouchTargets>();
    world.resource_mut::<SemanticTouchTargets>().food_hold = Some(TouchFood {
        slot: 0,
        item: apple,
    });
    if already_eating {
        touch_use(&mut world, true);
        world.run_system_cached(produce_block_use).unwrap();
        produce_air_use(&mut world);
        assert!(world.resource::<ItemUseRuntime>().is_using());
        assert!(
            captured
                .drain()
                .iter()
                .any(|packet| item_use(packet).is_some())
        );
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(300));
        attack_progress_tests::ticks(&mut world, 102, 108);
    }
    (world, captured, snowball)
}

/// The hotbar changes after touch sampling. A food hold must not throw the new item.
#[test]
fn a_same_frame_hotbar_change_cancels_touch_eating_before_item_use() {
    for already_eating in [false, true] {
        let (mut world, mut captured, snowball) = touch_food_fixture(already_eating);
        let input = touch_use(&mut world, true);
        assert_eq!(input.phases[Action::Use as usize].pressed, !already_eating);
        {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            let mode = player.facts.player_game_mode();
            player.inventory.queue_local_hotbar_selection(1, mode);
        }
        world
            .run_system_cached(crate::hotbar::flush_hotbar_selection)
            .unwrap();
        let selected =
            verified_use_selection(world.resource(), world.resource::<UiRuntimeResource>())
                .unwrap();
        assert_eq!(selected.item.network_id(), snowball);
        world.run_system_cached(produce_block_use).unwrap();
        produce_air_use(&mut world);
        assert!(!world.resource::<ItemUseRuntime>().is_using());
        assert!(
            captured
                .drain()
                .iter()
                .all(|packet| item_use(packet).is_none()),
            "stale food hold used the snowball, already_eating={already_eating}"
        );
    }
}

/// Dropping one of two apples leaves the same food selected while the drop waits to send.
#[test]
fn a_pending_drop_preserves_touch_eating_but_cannot_start_it() {
    for already_eating in [false, true] {
        let (mut world, mut captured, _) = touch_food_fixture(already_eating);
        touch_use(&mut world, true);
        {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            let ledger = player.inventory.ledger_mut();
            ledger.apply(&InventoryEvent::Authority(
                protocol::InventoryAuthority::Server,
            ));
            ledger.begin_world_drop(0, Some(1)).unwrap();
            assert!(ledger.slot_backing_transport_pending(0));
        }
        assert!(
            verified_use_selection(world.resource(), world.resource::<UiRuntimeResource>())
                .is_none()
        );
        world.run_system_cached(produce_block_use).unwrap();
        produce_air_use(&mut world);
        assert_eq!(
            world.resource::<ItemUseRuntime>().is_using(),
            already_eating
        );
        assert!(transaction_targets(&mut captured).is_empty());

        if already_eating {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            assert!(player.inventory.ledger_mut().mark_transport_enqueued(1_300));
            attack_progress_tests::ticks(&mut world, 108, 109);
            touch_use(&mut world, true);
            world.run_system_cached(produce_block_use).unwrap();
            produce_air_use(&mut world);
            assert!(world.resource::<ItemUseRuntime>().is_using());
            assert!(transaction_targets(&mut captured).is_empty());
        }
    }
}

/// The same targeted chest opens on a tap and receives no transaction during a food hold.
#[test]
fn touch_food_hold_leaves_chest_closed() {
    for (touch, food_hold) in [(true, true), (true, false), (false, true)] {
        let (mut world, mut captured) = fixture();
        item_use_tests::hold_air_item(&mut world, "minecraft:carrot", 1, [].into());
        if touch {
            world.insert_resource(crate::semantic_controls::SemanticInputRuntime::default());
            assert!(touch_use(&mut world, true).phases[Action::Use as usize].pressed);
        }
        let mut targets = crate::semantic_controls::SemanticTouchTargets::default();
        targets.food_hold = food_hold.then_some(TouchFood {
            slot: 0,
            item: world
                .resource::<client_state::PlayerRuntime>()
                .selected_stack()
                .unwrap()
                .network_id,
        });
        world.insert_resource(targets);
        let takes = world
            .run_system_cached(
                |target: crate::block_use::UsePressTarget, movement: Res<MovementTicker>| {
                    target.block_takes_press(&movement)
                },
            )
            .unwrap();
        assert_eq!(takes, !(touch && food_hold));
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(
            transaction_targets(&mut captured),
            if touch && food_hold {
                vec![]
            } else {
                vec![[4, 2, 6]]
            }
        );
    }
}

#[test]
fn touch_use_offers_the_carrot_to_the_pig_once() {
    let (mut world, mut captured) = fixture();
    item_use_tests::hold_air_item(&mut world, "minecraft:carrot", 1, [].into());
    actor_use_tests::spawn_without_pick(
        &mut world,
        7.5,
        protocol::ActorKind::Entity {
            identifier: "minecraft:pig".into(),
        },
    );
    world.insert_resource(crate::semantic_controls::SemanticInputRuntime::default());
    for _ in 0..2 {
        touch_use(&mut world, true);
        world.run_system_cached(produce_block_use).unwrap();
    }
    let packets = captured.drain();
    assert_eq!(packets.len(), 1);
    let packet = protocol::test_support::transactions::observe_transaction(&packets[0]).unwrap();
    let tx = packet.actor_use().unwrap();
    assert_eq!(tx.action, Some(protocol::ActorUseAction::Interact));
    assert_eq!(tx.runtime_id, 99);
}

#[test]
fn touch_use_places_a_block_and_release_ends_the_hold() {
    let (mut world, mut captured) =
        floor_fixture([4.5, 2.620_01, 8.32], Quat::from_rotation_x(-0.9601));
    let input = touch_use(&mut world, true);
    assert_eq!(input.input_mode, InputMode::Touch);
    assert!(input.phases[Action::Use as usize].pressed);
    assert!(input.ordered.is_none());

    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 0, 7]]);
    assert_eq!(
        world
            .resource::<BlockUseRuntime>()
            .last_success_destination(),
        Some([4, 1, 7])
    );

    let input = touch_use(&mut world, false);
    assert!(input.phases[Action::Use as usize].released);
    world.run_system_cached(produce_block_use).unwrap();
    assert!(transaction_targets(&mut captured).is_empty());
    assert_eq!(
        world
            .resource::<BlockUseRuntime>()
            .last_success_destination(),
        None
    );

    let input = touch_use(&mut world, true);
    assert!(input.phases[Action::Use as usize].pressed);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 1, 7]]);
}

#[test]
fn held_touch_use_repeats_without_another_press() {
    let (mut world, mut captured) =
        floor_fixture([4.5, 2.620_01, 8.32], Quat::from_rotation_x(-0.9601));
    touch_use(&mut world, true);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 0, 7]]);

    let mut targets = Vec::new();
    for _ in 0..8 {
        let input = touch_use(&mut world, true);
        assert!(!input.phases[Action::Use as usize].pressed);
        assert!(input.phases[Action::Use as usize].held);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(50));
        world.run_system_cached(produce_block_use).unwrap();
        targets.extend(transaction_targets(&mut captured));
        world
            .run_system_cached(crate::movement::advance_local_physics)
            .unwrap();
    }
    assert_eq!(targets.first(), Some(&[4, 1, 7]));
}

/// Walks forward for one tick from standing and returns whether that tick sprinted.
fn forward_tick_sprints(always_sprint: bool, device: DeviceFrame) -> bool {
    let (mut world, _captured) = floor_fixture([4.5, 2.620_01, 8.32], Quat::IDENTITY);
    assert!(
        world
            .resource_mut::<client_state::PlayerRuntime>()
            .facts
            .apply_hunger_attribute(&protocol::ActorAttribute {
                name: protocol_ids::Attribute::PlayerHunger.wire_name().into(),
                min: 0.0,
                max: 20.0,
                current: 20.0,
                default: Some(20.0),
                modifiers: [].into(),
            })
    );
    let mut settings = client_state::RuntimeSettings::default();
    let mut user = settings.user_settings_update().1.clone();
    user.gameplay.always_sprint = always_sprint;
    settings.replace_user_settings(user);
    world.insert_resource(settings);
    let snapshot = crate::semantic_controls::SemanticInputRuntime::default()
        .route_and_finalize(device)
        .unwrap();
    assert!(snapshot.movement[1] > 0.9, "the device walks forward");
    assert!(!snapshot.phases[Action::Sprint as usize].held);
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
    ));
    world
        .resource_mut::<Time<Real>>()
        .advance_by(simulation_clock::TICK_DURATION);
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    world
        .resource::<client_interaction::movement::LocalPhysicsController>()
        .sample_at(101)
        .expect("the frame simulated a tick")
        .processed
        .sprinting
}

#[test]
fn always_sprint_applies_to_touch_and_keyboard_but_not_gamepads() {
    let stick = DeviceFrame {
        touches: vec![TouchContact {
            contact_id: 1,
            activity_sequence: 1,
            position: [0.2, 0.8],
            delta: [0.0, 1.0],
            hit_id: Some(touch::JOYSTICK),
        }],
        ..Default::default()
    };
    let keyboard = DeviceFrame {
        keyboard_mouse: Some(KeyboardMouseFrame {
            activity_sequence: 1,
            keys: vec![0x1a],
            ..Default::default()
        }),
        ..Default::default()
    };
    let gamepad = DeviceFrame {
        controllers: vec![ControllerFrame {
            activity_sequence: 1,
            axes: [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(forward_tick_sprints(true, stick.clone()));
    assert!(!forward_tick_sprints(false, stick));
    assert!(forward_tick_sprints(true, keyboard));
    assert!(!forward_tick_sprints(true, gamepad));
}
