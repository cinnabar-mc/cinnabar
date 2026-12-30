//! A server release keeps its place among server events while older input delays its reply.
use super::*;
use client_interaction::item_use::ItemUseRuntime;
use protocol::{
    TransactionRequestEvent, WorldEvent,
    test_support::transactions::{TransactionBody, observe_transaction},
};

/// Holds Use through the ordered desktop adapter, whose drain also watches for world changes.
fn hold_use(world: &mut World) {
    let snapshot = world
        .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
        .route_and_finalize(semantic_input::DeviceFrame {
            desktop_events: Some(Default::default()),
            keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                mouse_buttons: vec![2],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
    ));
}

/// The start of a production frame: ingress, ordered controls, then inventory.
fn receive(world: &mut World, first: u64, events: Vec<WorldEvent>) {
    crate::tests::receive_world_events(world, 7, first, events);
    world
        .run_system_cached(crate::runtime::world::reconcile_world_stream_before_physics)
        .unwrap();
    world
        .run_system_cached(crate::ui_runtime::drain_inventory_authority)
        .unwrap();
}

/// One production frame with Use held, ending in the item-use phases around the movement flush.
fn frame(world: &mut World, first: u64, events: Vec<WorldEvent>) {
    receive(world, first, events);
    hold_use(world);
    respawn::item_phases(world);
}

/// The item-use transactions sent so far, in order.
fn transactions(captured: &mut client_session::CapturedPackets) -> Vec<&'static str> {
    captured
        .drain()
        .iter()
        .filter_map(observe_transaction)
        .map(|transaction| match transaction.body {
            TransactionBody::ItemUse(_) => "use",
            TransactionBody::Release(_) => "release",
            _ => "other",
        })
        .collect()
}

/// How many releases the client sends when `events` arrive in one frame behind an older input.
fn releases(events: Vec<WorldEvent>) -> usize {
    let (mut world, mut captured) = respawn::charging_world(2);
    frame(&mut world, 3, Vec::new());
    assert!(world.resource::<ItemUseRuntime>().is_using());
    tick(&mut world);
    frame(&mut world, 3, events);
    for _ in 0..2 {
        frame(&mut world, 0, Vec::new());
    }
    let sent = transactions(&mut captured);
    sent.iter().filter(|kind| **kind == "release").count()
}

fn release() -> WorldEvent {
    WorldEvent::TransactionRequest(TransactionRequestEvent::ReleaseItem)
}

fn death() -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Status(protocol::ActorStatusEvent {
        runtime_id: 42,
        kind: protocol::ActorStatusKind::Death,
        data: 0,
    }))
}

/// Replaces the trident in slot 0.
fn other_item() -> WorldEvent {
    WorldEvent::Inventory(InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: protocol::NetworkItemStack {
            network_id: 6,
            stack_network_id: 90,
            count: 1,
            ..protocol::NetworkItemStack::empty()
        },
        storage_item: None,
    }))
}

fn dimension_change() -> WorldEvent {
    WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
        dimension: 1,
        position: [4.5, 70.0, 8.5],
        respawn: false,
        loading_screen_id: None,
    })
}

#[test]
fn later_server_events_do_not_swallow_a_waiting_release() {
    let wrong: Vec<_> = [
        ("nothing", None),
        ("death", Some(death())),
        ("item change", Some(other_item())),
        ("dimension change", Some(dimension_change())),
    ]
    .into_iter()
    .map(|(name, later)| {
        let events = [release()].into_iter().chain(later).collect();
        (name, releases(events))
    })
    .filter(|(_, sent)| *sent != 1)
    .collect();
    assert!(wrong.is_empty(), "releases sent before a later {wrong:?}");
}

/// Vanilla refuses a release that arrives after the death, even while both wait for older input.
#[test]
fn a_release_after_a_death_stays_unanswered() {
    assert_eq!(releases(vec![death(), release()]), 0);
    let probe = WorldEvent::NetworkStackLatency(1);
    assert_eq!(releases(vec![probe, death(), release()]), 0);
}

/// Selects slot 1 as an expired ordered edge does.
fn select_slot_1(world: &mut World) {
    world
        .run_system_cached_with(
            crate::hotbar::ordered::select,
            semantic_input::Action::Hotbar2,
        )
        .unwrap();
}

/// Starts a held use of slot 1, as pressing Use with a brush on a block does.
fn use_slot_1_on_a_block(world: &mut World) {
    item_use_tests::set_air_stack(world, 1, 300, 1, [].into());
    select_slot_1(world);
    let player = world.resource::<client_state::PlayerRuntime>();
    let selection = gameplay::mining::verified_selection(player).unwrap();
    assert_eq!(selection.slot, 1);
    let tick = world.resource::<MovementTicker>().next_tick();
    assert!(world.resource_mut::<ItemUseRuntime>().start_use_on(
        protocol::ItemUseHand::Mainhand,
        selection,
        200,
        1.0,
        tick
    ));
    respawn::use_button(world, true);
}

/// Lets go of Use and presses it again while the older input still waits.
fn press_again(world: &mut World) {
    respawn::use_button(world, false);
    world
        .run_system_cached(crate::item_use::prepare_item_release)
        .unwrap();
    world
        .run_system_cached(crate::item_use::produce_item_use)
        .unwrap();
    respawn::use_button(world, true);
}

/// A waiting release answers for the use it arrived to end, and only for that one: the player's
/// next selection or use neither drops the answer nor is ended by it.
#[test]
fn local_play_does_not_change_what_a_waiting_release_ends() {
    type Play = fn(&mut World);
    let cases: [(&str, bool, Play, &[&str], bool); 5] = [
        ("selection", true, select_slot_1, &["release"], false),
        ("block use", true, use_slot_1_on_a_block, &["release"], true),
        ("press", true, press_again, &["release", "use"], true),
        (
            "block use from idle",
            false,
            use_slot_1_on_a_block,
            &[],
            true,
        ),
        ("press from idle", false, press_again, &["use"], true),
    ];
    let mut wrong = Vec::new();
    for (name, in_use, play, sent, using) in cases {
        let (mut world, mut captured) = respawn::charging_world(2);
        if !in_use {
            respawn::use_button(&mut world, false);
            respawn::item_phases(&mut world);
            // The button-up's own release follows the next input.
            tick(&mut world);
            respawn::item_phases(&mut world);
            assert!(!world.resource::<MovementTicker>().has_held_release());
        }
        assert_eq!(world.resource::<ItemUseRuntime>().is_using(), in_use);
        // Past the delay between two uses.
        world
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs(1));
        captured.drain();
        tick(&mut world);
        receive(&mut world, 3, vec![release()]);
        play(&mut world);
        respawn::item_phases(&mut world);
        for _ in 0..2 {
            receive(&mut world, 0, Vec::new());
            respawn::item_phases(&mut world);
        }
        let result = (
            transactions(&mut captured),
            world.resource::<ItemUseRuntime>().is_using(),
        );
        if result != (sent.to_vec(), using) {
            wrong.push((name, result));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A desktop press made while a server release waits throws only the item it was made with, so a
/// slot change before the release goes out cancels it.
#[test]
fn a_waiting_desktop_press_does_not_use_the_next_slot() {
    for (reselects, expected) in [(false, vec!["release", "use"]), (true, vec!["release"])] {
        let (mut world, mut captured) = respawn::charging_world(2);
        world.init_resource::<crate::melee::MeleeTarget>();
        world.init_resource::<client_state::GameplayScreenControls>();
        world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
            let mut player = world.resource_mut::<client_state::PlayerRuntime>();
            ui.publish_local_runtime_id(&mut player, 7, 42).unwrap();
        });
        item_use_tests::set_air_stack(&mut world, 1, 300, 1, riptide_data());
        // Past the delay between two uses.
        world
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs(1));
        // Looks at the sky, so no block takes the press.
        world
            .resource_mut::<InteractionOriginSnapshot>()
            .assist_direction(Vec3::Y);
        world.resource_mut::<BlockUseRuntime>().clear_picks();
        world
            .run_system_cached(crate::block_use::retain_block_use_pick)
            .unwrap();
        tick(&mut world);
        receive(&mut world, 3, vec![release()]);
        // The older input goes out, but the release has to wait for the next frame.
        flush_and_acknowledge(&mut world);
        captured.drain();

        let mut events = semantic_input::DesktopEvents::default();
        for pressed in [false, true] {
            events.push(semantic_input::DesktopEvent::Button {
                control: semantic_input::PhysicalControl::MouseButton(2),
                pressed,
                modifiers: Default::default(),
            });
        }
        if reselects {
            events.push(semantic_input::DesktopEvent::Scroll { next: true });
        }
        ordered::ordered_frame(&mut world, events, vec![2]);
        respawn::item_phases(&mut world);
        assert_eq!(transactions(&mut captured), Vec::<&str>::new());
        for _ in 0..3 {
            frame(&mut world, 0, Vec::new());
            tick(&mut world);
        }
        assert_eq!(
            world
                .resource::<client_state::PlayerRuntime>()
                .selected_hotbar_slot(),
            Some(u8::from(reselects))
        );
        assert_eq!(
            transactions(&mut captured),
            expected,
            "reselects: {reselects}"
        );
    }
}
