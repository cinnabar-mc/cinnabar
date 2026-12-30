//! Reuses the committed-authority harness to check movement/probe ordering.

use super::*;
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use gameplay::movement::MovementSource;
use protocol::{ActorUseAction, TransactionRequestEvent, VerifiedNetworkItemStack};
use sim::{Aabb, CollisionQuery, CollisionWorld, MovementInput, WorldQueryError};
use std::time::Duration;

struct EmptyWorld;

impl CollisionWorld for EmptyWorld {
    /// Supplies empty space for the isolated impulse ordering witness.
    fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(Vec::new()))
    }
}

/// Minimal admission context; the outbox refuses to flush queued inputs without one.
fn evidence_context() -> gameplay::movement::PhysicsTickEvidenceContext {
    gameplay::movement::PhysicsTickEvidenceContext {
        fifo_sequence: 1,
        pose_generation: 1,
        dimension: 0,
        perspective: semantic_input::PerspectiveMode::FirstPerson,
        camera_blocked: false,
        camera_fallback: false,
        local_avatar_visible: false,
        look_delta: [0.0, 0.0],
        outbound_authorized: true,
        outbox_depth: 1,
        outbox_drops: 0,
        free_camera_packet_count: 0,
    }
}

/// Admits completed movement to the actual outbound command FIFO.
fn flush_inputs(app: &mut App) {
    let mut ticker = app.world_mut().remove_resource::<MovementTicker>().unwrap();
    let network = app.world().resource::<NetworkHandle<PackApplication>>();
    gameplay::movement::flush_player_auth_inputs(
        &mut ticker,
        8,
        Some(evidence_context()),
        |identity, packet| network.send_physics_packet(identity, packet, None),
    )
    .unwrap();
    app.insert_resource(ticker);
}

#[test]
fn old_input_precedes_probe_reply_and_new_input_follows_it() {
    let mut app = app();
    let (network, mut packets) = NetworkHandle::<PackApplication>::stub_capturing_packets();
    app.insert_resource(network);
    let anchor = [0.0, 70.0, 0.0];
    let sample = {
        let mut physics = app.world_mut().resource_mut::<LocalPhysicsController>();
        physics.reanchor_network_position(anchor, 0, false);
        physics
            .advance(
                Duration::from_millis(50),
                MovementInput::default(),
                &EmptyWorld,
            )
            .samples
            .remove(0)
    };
    let old_velocity = app
        .world()
        .resource::<LocalPhysicsController>()
        .state()
        .unwrap()
        .velocity;
    {
        let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
        ticker.reset(1, 0, anchor);
        ticker.set_source(MovementSource::Physics);
        ticker.enqueue_completed_physics(sample).unwrap();
    }
    {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        stream
            .submit(
                1,
                WorldEvent::ActorMotion(protocol::ActorMotionEvent {
                    actor_runtime_id: 42,
                    motion: [0.0, 0.4, 0.0],
                    tick: 0,
                }),
            )
            .unwrap();
        stream
            .submit(2, WorldEvent::NetworkStackLatency(777))
            .unwrap();
    }
    app.world_mut()
        .run_system_once(reconcile_world_stream_before_physics)
        .unwrap();
    // Knockback before the probe applies now; only the reply waits for the older input.
    let velocity = app
        .world()
        .resource::<LocalPhysicsController>()
        .state()
        .unwrap()
        .velocity;
    assert_ne!(velocity, old_velocity);
    assert_eq!(velocity.y, f64::from(0.4_f32));
    assert!(packets.drain().is_empty());
    assert!(
        !app.world()
            .resource::<MovementTicker>()
            .can_advance_physics_frame()
    );
    assert!(
        app.world()
            .resource::<MovementTicker>()
            .accepting_physics_admissions()
    );
    flush_inputs(&mut app);
    let sent = packets.drain();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        protocol::player_auth_input_trace_sample(&sent[0])
            .unwrap()
            .tick,
        1
    );

    app.world_mut()
        .run_system_once(reconcile_world_stream_before_physics)
        .unwrap();
    assert!(
        app.world()
            .resource::<MovementTicker>()
            .can_advance_physics_frame()
    );
    let echoes = packets.drain();
    assert_eq!(echoes.len(), 1);
    assert_eq!(
        protocol::encode(&echoes[0]).unwrap(),
        protocol::encode(&protocol::network_stack_latency_reply(777)).unwrap()
    );
    let sample = app
        .world_mut()
        .resource_mut::<LocalPhysicsController>()
        .advance(
            Duration::from_millis(50),
            MovementInput::default(),
            &EmptyWorld,
        )
        .samples
        .remove(0);
    assert_eq!(sample.movement[1], 0.4);
    app.world_mut()
        .resource_mut::<MovementTicker>()
        .enqueue_completed_physics(sample)
        .unwrap();
    flush_inputs(&mut app);
    let sent = packets.drain();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        protocol::player_auth_input_trace_sample(&sent[0])
            .unwrap()
            .tick,
        2
    );
}

/// A correction committed ahead of a fenced probe applies with the next tick, whether or not the
/// probe's reply has gone out.
#[test]
fn correction_before_fenced_probe_applies_with_the_next_tick() {
    let mut app = app();
    let (network, mut packets) = NetworkHandle::<PackApplication>::stub_capturing_packets();
    app.insert_resource(network);
    let anchor = [0.0, 70.0, 0.0];
    let mut samples = {
        let mut physics = app.world_mut().resource_mut::<LocalPhysicsController>();
        physics.reanchor_network_position(anchor, 0, false);
        physics
            .advance(
                Duration::from_millis(100),
                MovementInput::default(),
                &EmptyWorld,
            )
            .samples
    };
    assert_eq!(samples.len(), 2);
    {
        let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
        ticker.reset(1, 0, anchor);
        ticker.set_source(MovementSource::Physics);
        ticker.enqueue_completed_physics(samples.remove(0)).unwrap();
    }
    // The server corrects a sent tick while the next input is still unsent.
    flush_inputs(&mut app);
    assert_eq!(packets.drain().len(), 1);
    app.world_mut()
        .resource_mut::<MovementTicker>()
        .enqueue_completed_physics(samples.remove(0))
        .unwrap();
    let corrected = [0.0, 75.0, 0.0];
    {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        stream
            .submit(
                1,
                WorldEvent::PlayerMovementCorrection(protocol::PlayerMovementCorrectionEvent {
                    position: corrected,
                    delta: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    subject: protocol::MovementCorrectionSubject::Player,
                    on_ground: false,
                    tick: 1,
                    vehicle_angular_velocity: None,
                }),
            )
            .unwrap();
        stream
            .submit(2, WorldEvent::NetworkStackLatency(777))
            .unwrap();
    }
    app.world_mut()
        .run_system_once(reconcile_world_stream_before_physics)
        .unwrap();
    let position = |app: &App| {
        app.world()
            .resource::<LocalPhysicsController>()
            .network_position()
            .unwrap()
    };
    assert!(position(&app)[1] < anchor[1]);
    app.world_mut()
        .resource_scope(|world, mut ticker: Mut<MovementTicker>| {
            let mut physics = world.resource_mut::<LocalPhysicsController>();
            gameplay::movement::settle_server_writes(&mut ticker, &mut physics, &EmptyWorld);
        });
    let position = position(&app);
    assert!(
        (position[1] - corrected[1]).abs() < 1.0,
        "correction from {corrected:?} not applied: {position:?}"
    );
    // The reply may only go out once no older input is queued.
    let mut sent = packets.drain();
    assert!(
        sent.is_empty() || !app.world().resource::<MovementTicker>().has_unsent_inputs(),
        "{sent:?}"
    );
    flush_inputs(&mut app);
    app.world_mut()
        .run_system_once(reconcile_world_stream_before_physics)
        .unwrap();
    sent.extend(packets.drain());
    let reply = protocol::encode(&protocol::network_stack_latency_reply(777)).unwrap();
    let replies = sent
        .iter()
        .filter(|packet| protocol::encode(packet).unwrap() == reply)
        .count();
    assert_eq!(replies, 1);
}

/// Reconciliation admits the echo after its impulse without splitting the ordinary frame.
#[test]
fn latency_reply_shares_the_frame_that_applies_its_predecessor() {
    let mut app = app();
    let (network, mut packets) = NetworkHandle::<PackApplication>::stub_capturing_packets();
    app.insert_resource(network);
    app.world_mut()
        .resource_mut::<LocalPhysicsController>()
        .reanchor_network_position([0.0, 70.0, 0.0], 0, false);
    {
        let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
        ticker.reset(1, 0, [0.0, 70.0, 0.0]);
        ticker.set_source(MovementSource::Physics);
    }
    {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        stream
            .submit(
                1,
                WorldEvent::ActorMotion(protocol::ActorMotionEvent {
                    actor_runtime_id: 42,
                    motion: [0.0, 0.4, 0.0],
                    tick: 0,
                }),
            )
            .unwrap();
        stream
            .submit(2, WorldEvent::NetworkStackLatency(777))
            .unwrap();
    }
    app.world_mut()
        .run_system_once(reconcile_world_stream_before_physics)
        .unwrap();
    assert_eq!(
        app.world()
            .resource::<LocalPhysicsController>()
            .state()
            .unwrap()
            .velocity
            .y,
        f64::from(0.4_f32)
    );
    assert!(packets.take_flushed_frame().is_none());
    let later = protocol::network_stack_latency_reply(778);
    let network = app.world().resource::<NetworkHandle<PackApplication>>();
    network.send_packet(later.clone()).unwrap();
    assert!(packets.take_flushed_frame().is_none());
    network.flush_frame();
    let sent = packets
        .take_flushed_frame()
        .expect("the ordinary frame delimiter submits both packets");
    assert_eq!(sent.len(), 2);
    assert_eq!(
        protocol::encode(&sent[0]).unwrap(),
        protocol::encode(&protocol::network_stack_latency_reply(777)).unwrap()
    );
    assert_eq!(
        protocol::encode(&sent[1]).unwrap(),
        protocol::encode(&later).unwrap()
    );
    assert!(packets.take_flushed_frame().is_none());
}

const REMOTE_PLAYER: u64 = (-77_i64) as u64;
const HIT: [f32; 3] = [0.25, 1.5, -0.25];
/// Where the server put the player on join.
const ANCHOR: [f32; 3] = [0.0, 70.0, 0.0];

/// Adds what real world ingress needs, with an outbound queue of `capacity` packets.
fn transaction_app(capacity: usize) -> (App, client_session::CapturedPackets) {
    let mut app = app();
    let (network, packets) =
        NetworkHandle::<PackApplication>::stub_capturing_packets_with_capacity(capacity);
    app.insert_resource(network)
        .init_resource::<client_interaction::item_use::ItemUseRuntime>()
        .init_resource::<client_interaction::melee::MeleeRuntime>()
        .insert_resource(client_presentation::camera::AutoFly::new(false));
    crate::tests::with_ui_player(&mut app, |ui, player| {
        ui.publish_local_runtime_id(player, 1, 42).unwrap();
    });
    let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
    ticker.reset(1, 0, ANCHOR);
    (app, packets)
}

fn receive(app: &mut App, first: u64, events: impl IntoIterator<Item = WorldEvent>) {
    crate::tests::receive_world_events(app.world_mut(), 1, first, events);
}

/// Gives local physics the authority that inputs and server movement flags need.
fn authorize_physics(app: &mut App) {
    app.world_mut()
        .resource_mut::<LocalPhysicsController>()
        .reanchor_network_position(ANCHOR, 0, false);
    let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
    ticker.reset(1, 0, ANCHOR);
    ticker.set_source(MovementSource::Physics);
}

/// Leaves one completed input waiting for the outbound queue.
fn queue_old_input(app: &mut App) {
    authorize_physics(app);
    let sample = app
        .world_mut()
        .resource_mut::<LocalPhysicsController>()
        .advance(
            Duration::from_millis(50),
            MovementInput::default(),
            &EmptyWorld,
        )
        .samples
        .remove(0);
    app.world_mut()
        .resource_mut::<MovementTicker>()
        .enqueue_completed_physics(sample)
        .unwrap();
}

fn remote_player() -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
        dimension: 0,
        unique_id: REMOTE_PLAYER as i64,
        runtime_id: REMOTE_PLAYER,
        kind: protocol::ActorKind::Entity {
            identifier: "minecraft:player".into(),
        },
        position: [0.0, 70.0, 0.0],
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
        held_item: Default::default(),
        metadata: [].into(),
        attributes: [].into(),
        properties: [].into(),
        links: [].into(),
    }))
}

fn interact() -> WorldEvent {
    WorldEvent::TransactionRequest(TransactionRequestEvent::Actor {
        actor_runtime_id: REMOTE_PLAYER,
        action: ActorUseAction::Interact,
        hit_position: HIT,
    })
}

fn held_stack(network_id: i32) -> NetworkItemStack {
    NetworkItemStack {
        network_id,
        stack_network_id: network_id + 100,
        count: 1,
        ..NetworkItemStack::empty()
    }
}

fn slot(slot: u16, stack: &NetworkItemStack) -> WorldEvent {
    WorldEvent::Inventory(InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
            slot,
        },
        stack: stack.clone(),
        storage_item: None,
    }))
}

/// A server `PlayerHotbar`, which waits in the inventory queue.
fn hotbar(slot: u8) -> WorldEvent {
    WorldEvent::Inventory(InventoryEvent::SelectedSlot(protocol::SelectedSlotEvent {
        container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
        slot,
        select_slot: true,
    }))
}

/// A server `MobEquipment` for the local player, which applies as it is received.
fn equipment(slot: u8, stack: &NetworkItemStack) -> WorldEvent {
    WorldEvent::Equipment(protocol::EquipmentEvent {
        actor_runtime_id: 42,
        stack: stack.clone(),
        inventory_slot: i32::from(slot),
        selected_slot: slot,
        window_id: 0,
        handedness: None,
    })
}

fn verified(stack: &NetworkItemStack) -> VerifiedNetworkItemStack {
    VerifiedNetworkItemStack::try_new(stack.clone(), stack.nbt_digest).unwrap()
}

/// Where a reply built now places the player.
fn reply_position(app: &App) -> [f32; 3] {
    let movement = app.world().resource::<MovementTicker>();
    movement
        .build_action_state()
        .map_or(ANCHOR, |state| state.position)
}

fn interact_reply(app: &App, slot: u8, stack: &NetworkItemStack) -> protocol::Packet {
    protocol::use_actor_packet(protocol::ActorUseRequest {
        actor_runtime_id: REMOTE_PLAYER,
        action: ActorUseAction::Interact,
        selected_slot: slot,
        selected_item: verified(stack),
        player_position: reply_position(app),
        hit_position: HIT,
    })
    .unwrap()
}

fn release_reply(app: &App, stack: &NetworkItemStack) -> protocol::Packet {
    protocol::release_item_packet(protocol::HeldItemRequest {
        hand: protocol::ItemUseHand::Mainhand,
        selected_slot: 0,
        selected_item: verified(stack),
        player_position: reply_position(app),
    })
    .unwrap()
}

fn encoded(packets: &[protocol::Packet]) -> Vec<Vec<u8>> {
    packets
        .iter()
        .map(|packet| protocol::encode(packet).unwrap().to_vec())
        .collect()
}

/// Holds `stack` in slot 0, applied in an earlier frame, and starts using it.
fn start_use(app: &mut App, stack: &NetworkItemStack) {
    receive(app, 1, [slot(0, stack)]);
    app.update();
    let frame = gameplay::item_use::UseFrame {
        main_miss: None,
        hand: protocol::ItemUseHand::Mainhand,
        riptide: None,
        riptide_facing: Default::default(),
        tick: 1,
        now_millis: 50,
        position: [0.0, 70.0, 0.0],
        held: false,
        selection: Some(gameplay::mining::FrozenMiningSelection {
            slot: 0,
            item: verified(stack),
        }),
        air_use: None,
        ready: true,
        creative: false,
        inventory_revision: None,
        charge_projectile: None,
        press_consumed: false,
        target_takes_use: false,
    };
    let mut item_use = app
        .world_mut()
        .resource_mut::<client_interaction::item_use::ItemUseRuntime>();
    item_use.adopt_server_using_item(Some(true));
    assert!(item_use.resolve_server_using_item(&frame));
}

/// The interact reply waits for older input and keeps its place before the next echo.
#[test]
fn interact_reply_follows_old_input_and_precedes_the_next_echo() {
    let (mut app, mut packets) = transaction_app(16);
    queue_old_input(&mut app);
    receive(
        &mut app,
        1,
        [
            remote_player(),
            interact(),
            WorldEvent::NetworkStackLatency(777),
        ],
    );
    app.update();
    assert!(packets.drain().is_empty());
    flush_inputs(&mut app);
    assert_eq!(packets.drain().len(), 1);

    app.update();
    let expected = [
        interact_reply(&app, 0, &NetworkItemStack::empty()),
        protocol::network_stack_latency_reply(777),
    ];
    assert_eq!(encoded(&packets.drain()), encoded(&expected));
}

/// Before local movement is authorized a reply gives the server's own position, never the eased
/// camera's. With no position at all it is dropped, but a release still ends its use.
#[test]
fn a_reply_never_reports_the_camera_position() {
    let stack = held_stack(6);
    let release = || WorldEvent::TransactionRequest(TransactionRequestEvent::ReleaseItem);
    let echo = protocol::network_stack_latency_reply(777);
    for positioned in [true, false] {
        let (mut app, mut packets) = transaction_app(16);
        start_use(&mut app, &stack);
        app.world_mut()
            .resource_mut::<LocalViewPose>()
            .set_eye_translation(bevy::prelude::Vec3::new(9.0, 80.0, 9.0));
        if !positioned {
            let mut movement = app.world_mut().resource_mut::<MovementTicker>();
            movement.deactivate();
        }
        let mut expected = vec![echo.clone()];
        if positioned {
            assert_eq!(reply_position(&app), ANCHOR);
            expected.insert(0, interact_reply(&app, 0, &stack));
            expected.insert(1, release_reply(&app, &stack));
        }
        receive(
            &mut app,
            2,
            [
                remote_player(),
                interact(),
                release(),
                WorldEvent::NetworkStackLatency(777),
            ],
        );
        app.update();
        assert_eq!(
            encoded(&packets.drain()),
            encoded(&expected),
            "positioned: {positioned}"
        );
        let item_use = app
            .world()
            .resource::<client_interaction::item_use::ItemUseRuntime>();
        assert!(!item_use.is_using() && !item_use.owes_server_release());
    }
}

/// A reply names what the player held when its request arrived: earlier server updates count in
/// packet order and later ones never do, even while the reply waits for older input.
#[test]
fn a_reply_names_the_item_held_when_its_request_arrived() {
    let [held, other] = [6, 7].map(held_stack);
    let cases = [
        (
            "earlier slot update",
            vec![slot(0, &other), slot(0, &held)],
            vec![],
        ),
        (
            "later slot update",
            vec![slot(0, &held)],
            vec![slot(0, &other)],
        ),
        (
            "later equipment",
            vec![slot(0, &held), slot(5, &other)],
            vec![equipment(5, &other)],
        ),
        (
            "equipment after a hotbar change",
            vec![
                slot(0, &held),
                slot(5, &other),
                hotbar(5),
                equipment(0, &held),
            ],
            vec![],
        ),
    ];
    let mut wrong = Vec::new();
    for waits in [false, true] {
        for (name, before, after) in &cases {
            let (mut app, mut packets) = transaction_app(16);
            if waits {
                queue_old_input(&mut app);
            }
            let request = [interact()];
            let events = before.iter().chain(&request).chain(after).cloned();
            receive(&mut app, 1, [remote_player()].into_iter().chain(events));
            app.update();
            if waits {
                assert!(packets.drain().is_empty(), "{name}");
                flush_inputs(&mut app);
                assert_eq!(packets.drain().len(), 1, "{name}");
                app.update();
            }
            if encoded(&packets.drain()) != encoded(&[interact_reply(&app, 0, &held)]) {
                wrong.push((name, waits));
            }
        }
    }
    assert!(wrong.is_empty(), "wrong item: {wrong:?}");
}

/// A release the full queue refuses still ends its use with a packet once the queue drains.
#[test]
fn a_release_refused_by_a_full_queue_is_answered_when_it_drains() {
    let (mut app, mut packets) = transaction_app(1);
    let stack = held_stack(6);
    start_use(&mut app, &stack);
    app.world()
        .resource::<NetworkHandle<PackApplication>>()
        .send_latency_reply(1)
        .unwrap();
    receive(
        &mut app,
        2,
        [
            WorldEvent::NetworkStackLatency(2),
            WorldEvent::TransactionRequest(TransactionRequestEvent::ReleaseItem),
        ],
    );
    let mut sent = Vec::new();
    for _ in 0..4 {
        app.update();
        sent.extend(packets.drain());
    }
    let expected = [
        protocol::network_stack_latency_reply(1),
        protocol::network_stack_latency_reply(2),
        release_reply(&app, &stack),
    ];
    assert_eq!(encoded(&sent), encoded(&expected));
}

/// An item attack reply reads the cooldowns the server started before it, never a later one.
#[test]
fn an_item_attack_reply_reads_server_cooldowns_in_packet_order() {
    let spear = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:iron_spear")
        .unwrap()
        .network_id;
    let direction = [0.0, 0.0, 1.0];
    let attack = || {
        WorldEvent::TransactionRequest(TransactionRequestEvent::UseItemAsAttack {
            slot: 0,
            direction,
        })
    };
    for waits in [false, true] {
        let (mut app, mut packets) = transaction_app(16);
        {
            let mut world = app.world_mut().resource_mut::<ClientWorld>();
            let stream = world.stream_mut().unwrap();
            assert!(stream.seed_item_registry(ItemRegistryEvent {
                entries: protocol::vanilla_item_registry(),
            }));
            // Without a piercing weapon only the server starts this timer.
            let timing = protocol::ItemAttackTiming {
                attack_cooldown: Some(protocol::ItemAttackCooldown {
                    category: "fixture:jab".into(),
                    ticks: 20,
                }),
                ..Default::default()
            };
            stream.set_item_attack_timings(std::sync::Arc::new(
                [("minecraft:iron_spear".into(), timing)]
                    .into_iter()
                    .collect(),
            ));
        }
        if waits {
            queue_old_input(&mut app);
        }
        let stack = held_stack(spear);
        let cooldown = WorldEvent::ItemCooldown(protocol::ItemCooldownEvent {
            category: "fixture:jab".into(),
            ticks: 20,
        });
        receive(&mut app, 1, [slot(0, &stack), attack(), cooldown, attack()]);
        app.update();
        if waits {
            assert!(packets.drain().is_empty());
            flush_inputs(&mut app);
            assert_eq!(packets.drain().len(), 1);
            app.update();
        }
        let expected = [false, true].map(|on_cooldown| {
            protocol::use_item_as_attack_packet(
                protocol::HeldItemRequest {
                    hand: protocol::ItemUseHand::Mainhand,
                    selected_slot: 0,
                    selected_item: verified(&stack),
                    player_position: reply_position(&app),
                },
                direction,
                on_cooldown,
            )
            .unwrap()
        });
        assert_eq!(
            encoded(&packets.drain()),
            encoded(&expected),
            "waits: {waits}"
        );
    }
}

/// The release clears the use flag in packet order, so a server start behind it survives and one
/// before it does not.
#[test]
fn a_server_use_start_survives_only_an_earlier_release() {
    for start_first in [false, true] {
        let (mut app, mut packets) = transaction_app(16);
        authorize_physics(&mut app);
        let stack = held_stack(6);
        start_use(&mut app, &stack);
        let mut events = [
            WorldEvent::TransactionRequest(TransactionRequestEvent::ReleaseItem),
            WorldEvent::Actor(protocol::ActorEvent::Metadata(
                protocol::ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: 42,
                    tick: 0,
                    metadata: [protocol::ActorMetadata {
                        key: protocol_ids::ActorDataKey::Flags.wire_value(),
                        value: protocol::ActorMetadataValue::Flags(
                            1 << protocol_ids::ActorFlag::UsingItem.wire_value(),
                        ),
                    }]
                    .into(),
                    properties: [].into(),
                },
            )),
        ];
        if start_first {
            events.reverse();
        }
        receive(&mut app, 2, events);
        app.update();
        let expected = [release_reply(&app, &stack)];
        assert_eq!(encoded(&packets.drain()), encoded(&expected));

        // Item use publishes its own flag before the next tick starts with the server's.
        let local = app
            .world_mut()
            .resource_mut::<client_interaction::item_use::ItemUseRuntime>()
            .take_local_using_item();
        let mut physics = app
            .world_mut()
            .remove_resource::<LocalPhysicsController>()
            .unwrap();
        if let Some(using) = local {
            physics.write_local_using_item(using);
        }
        let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
        gameplay::movement::settle_server_writes(&mut ticker, &mut physics, &EmptyWorld);
        assert_eq!(physics.live_using_item(), !start_first);
        let taken = physics.take_server_using_item();
        assert_eq!(taken, (!start_first).then_some(true));
    }
}

/// Vanilla refuses a server's transaction while dead, but still echoes the probe behind it.
#[test]
fn a_dead_player_answers_only_the_latency_probe() {
    for (dead, replies) in [(false, 2), (true, 1)] {
        let (mut app, mut packets) = transaction_app(16);
        // State 0 searches for a spawn; state 2 is the client's own and changes nothing.
        let respawn = WorldEvent::Respawn(protocol::RespawnEvent {
            state: if dead { 0 } else { 2 },
            runtime_entity_id: 0,
            position: [0.0, 70.0, 0.0],
        });
        let request = WorldEvent::TransactionRequest(TransactionRequestEvent::UseItem { slot: 0 });
        receive(
            &mut app,
            1,
            [respawn, request, WorldEvent::NetworkStackLatency(777)],
        );
        app.update();
        let sent = packets.drain();
        assert_eq!(sent.len(), replies, "dead: {dead}, {sent:?}");
        assert_eq!(
            encoded(&sent[replies - 1..]),
            encoded(&[protocol::network_stack_latency_reply(777)])
        );
    }
}
