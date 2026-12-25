use bevy::{prelude::Time, time::Real};

use super::*;

/// The local player riding a boat on the fixture's stone row.
fn riding_world() -> ClientWorld {
    let mut stream = super::correction_presentation::grounded_stream([4.5, 2.62, 8.5]);
    ride_boat(&mut stream, 3, [5.5, 1.0, 8.5]);
    ClientWorld::with_stream(stream)
}

/// Spawns a boat with its origin at `position` and links the local player to it, as the
/// events at `sequence` and the one after.
fn ride_boat(stream: &mut WorldStream, sequence: u64, position: [f32; 3]) {
    let boat = protocol::ActorKind::Entity {
        identifier: "minecraft:boat".into(),
    };
    stream
        .submit(sequence, spawn(77, boat, position, &[]))
        .unwrap();
    stream
        .submit(
            sequence + 1,
            WorldEvent::ActorLink(protocol::ActorLinkEvent {
                dimension: 0,
                ridden_unique_id: 77,
                rider_unique_id: 1,
                link_type: protocol::ActorLinkType::Rider,
                immediate: false,
                rider_initiated: false,
            }),
        )
        .unwrap();
}

/// A resting actor's spawn, with `id` as both its identities.
fn spawn(
    id: u32,
    kind: protocol::ActorKind,
    position: [f32; 3],
    metadata: &[protocol::ActorMetadata],
) -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
        dimension: 0,
        unique_id: i64::from(id),
        runtime_id: u64::from(id),
        kind,
        position,
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
        held_item: Default::default(),
        metadata: metadata.into(),
        attributes: std::sync::Arc::from([]),
        properties: std::sync::Arc::from([]),
        links: std::sync::Arc::from([]),
    }))
}

/// Collision boxes around the boat in `world`.
fn boxes_at_the_boat(world: &impl sim::CollisionWorld) -> usize {
    let around = sim::Aabb::new(sim::Vec3::new(4.0, 0.5, 7.5), sim::Vec3::new(7.0, 2.0, 9.5));
    world.collision_boxes(around).unwrap().value.len()
}

/// Physics with the player's feet at `feet`.
fn physics_at(feet: [f32; 3]) -> LocalPhysicsController {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(
        [feet[0], feet[1] + protocol::PLAYER_NETWORK_OFFSET, feet[2]],
        100,
        true,
    );
    physics
}

/// Collision boxes at the boat while the player still rides it.
fn seated_boxes(client_world: &ClientWorld, registries: &PhysicsCollisionRegistries) -> usize {
    let session = client_world.session.as_ref().unwrap();
    let stream = &session.stream;
    assert_eq!(stream.authority().local_mount_unique_id(), Some(77));
    boxes_at_the_boat(&session_world::colliders::collision_world(
        stream,
        registries.registry(stream.network_id_mode()),
        &session.movement_colliders,
    ))
}

/// The frame's ticks after the player gets off run in a collision view that holds the boat
/// it left, so walking back into it stops at its side from the first tick.
#[test]
fn the_ticks_after_getting_off_collide_with_the_mount_left() {
    let registries = fixture_registries();
    let mut client_world = riding_world();
    let seated = seated_boxes(&client_world, &registries);
    // Beside the boat, touching its side.
    let physics = physics_at([5.5, 1.0, 9.5]);
    let world =
        super::super::runtime_system::leave_local_mount(&mut client_world, &registries, &physics)
            .expect("the stream stays connected");
    assert_eq!(boxes_at_the_boat(&world), seated + 1, "the boat collides");
}

/// Top water block of [`boating_app`]'s pool, too high above its bed for a floor in reach.
const SURFACE: i32 = 4;
/// How far a boat seats its rider's network position above its own origin.
const BOAT_SEAT: f32 = 1.020_01;
/// Where the rider's network position rests on the boat of [`boating_app`].
const SEAT: [f32; 3] = [8.5, SURFACE as f32 + 0.6 + BOAT_SEAT, 8.5];

/// The production movement system with the local player riding a boat that floats on a pool of
/// still water, and the packets it sends beside its movement.
fn boating_app() -> (App, client_session::CapturedPackets) {
    let records = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let still_water = records
        .iter()
        .find(|record| {
            record.name.as_ref() == "minecraft:water"
                && serde_json::from_str::<serde_json::Value>(&record.canonical_state).unwrap()
                    [assets::facts::BlockProperty::LiquidDepth.name()]["value"]
                    .as_u64()
                    == Some(0)
        })
        .unwrap()
        .sequential_id;
    let mut stream = super::correction_presentation::grounded_stream(SEAT);
    let mut pool = Vec::new();
    for x in 5..=11 {
        for y in 0..=SURFACE {
            for z in 5..=11 {
                pool.push(protocol::BlockUpdateEvent {
                    dimension: 0,
                    position: [x, y, z],
                    layer: 0,
                    network_id: still_water,
                });
            }
        }
    }
    stream.submit(3, WorldEvent::BlockUpdates(pool)).unwrap();
    test_time::eventually("the pool fills", || {
        stream.poll(SEAT, 0);
        stream.committed_sequence() >= 3
    });
    let rider = protocol::ActorKind::Player {
        uuid: [0; 16],
        username: "Rider".into(),
    };
    let seat = protocol::ActorMetadata {
        key: protocol_ids::ActorDataKey::SeatOffset.wire_value(),
        value: protocol::ActorMetadataValue::Vector([0.0, BOAT_SEAT, 0.0]),
    };
    stream.submit(4, spawn(1, rider, SEAT, &[seat])).unwrap();
    ride_boat(&mut stream, 5, [SEAT[0], SEAT[1] - BOAT_SEAT, SEAT[2]]);

    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(SEAT, 100, true);
    let mut ticker = authorized_ticker(false);
    ticker.reset(7, 100, SEAT);
    ticker.set_source(MovementSource::Physics);
    let mut app = wiring_app(ticker, physics);
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream);
    app.world_mut()
        .resource_mut::<client_state::PlayerRuntime>()
        .facts
        .set_mount(Some(77));
    let (network, packets) = NetworkHandle::<PackApplication>::stub_capturing_packets();
    app.insert_resource(network)
        .insert_resource(client_presentation::camera::AutoFly::new(false))
        .init_resource::<client_state::SemanticInputSnapshot>()
        .add_systems(
            Update,
            super::super::advance_local_physics.after(reconcile_world_stream_before_physics),
        );
    (app, packets)
}

/// Runs one tick's frame and writes its movement: the network positions the packets carry.
fn tick(app: &mut App) -> Vec<[f32; 3]> {
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(simulation_clock::TICK_DURATION);
    app.update();
    let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
    let mut sent = Vec::new();
    flush_player_auth_inputs(
        &mut ticker,
        8,
        Some(evidence_context()),
        |identity, packet| {
            let input = player_auth_input_trace_sample(&packet).expect("a movement packet");
            sent.push((identity, input.position));
            Ok::<_, &'static str>(())
        },
    )
    .unwrap();
    sent.into_iter()
        .map(|(identity, position)| {
            assert!(ticker.acknowledge_physics_send(identity));
            position
        })
        .collect()
}

/// The position `packet` reports when it is a stop-riding request.
fn stop_riding_position(packet: &Packet) -> Option<[f32; 3]> {
    let bytes = protocol::encode(packet).unwrap();
    // The Interact id and its stop-riding action follow the batch header and entry length.
    (bytes.get(2..4) == Some(&[0x21, 3][..])).then(|| {
        let position = &bytes[bytes.len() - 12..];
        std::array::from_fn(|axis| {
            f32::from_le_bytes(position[axis * 4..axis * 4 + 4].try_into().unwrap())
        })
    })
}

/// A player getting off on open water rises clear of the hull and falls back onto it: no packet
/// puts its feet below the boat's top, and it comes to rest there instead of sinking through.
#[test]
fn a_player_getting_off_on_open_water_lands_on_the_boat() {
    let (mut app, mut packets) = boating_app();
    let hull_top = {
        let world = app.world().resource::<ClientWorld>();
        let boat = world.stream().unwrap().authority().actor(77).unwrap();
        boat.bounding_box().unwrap().1[1]
    };
    assert_eq!(tick(&mut app).len(), 1);
    let physics = app.world().resource::<LocalPhysicsController>();
    assert_eq!(physics.mode(), sim::MovementMode::Riding);
    assert!(physics.predicted_vehicle_feed().is_some());

    let press = crate::semantic_controls::SemanticInputRuntime::default()
        .route_and_finalize(semantic_input::DeviceFrame {
            keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                activity_sequence: 1,
                keys: vec![0xe1],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(press.phases[semantic_input::Action::Sneak as usize].pressed);
    app.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(press),
    ));
    let mut sent = tick(&mut app);
    let exits: Vec<_> = packets
        .drain()
        .iter()
        .filter_map(stop_riding_position)
        .collect();
    assert_eq!(exits.len(), 1, "{exits:?}");
    let lift = sim::PLAYER_HEIGHT as f32 * 0.5 + 0.001;
    let exit = [SEAT[0], SEAT[1] + lift, SEAT[2]];
    for axis in 0..3 {
        assert!(
            (exits[0][axis] - exit[axis]).abs() < 1.0e-3,
            "{exits:?} != {exit:?}"
        );
    }

    app.insert_resource(client_state::SemanticInputSnapshot::default());
    for _ in 0..20 {
        sent.extend(tick(&mut app));
    }
    let feet: Vec<f32> = sent
        .iter()
        .map(|position| position[1] - protocol::PLAYER_NETWORK_OFFSET)
        .collect();
    assert_eq!(feet.len(), 21);
    assert!(
        feet.iter().all(|feet| *feet > hull_top - 1.0e-3),
        "{feet:?} sinks below {hull_top}"
    );
    assert!(
        (feet[20] - hull_top).abs() < 1.0e-3,
        "{feet:?} does not rest on {hull_top}"
    );
    let physics = app.world().resource::<LocalPhysicsController>();
    assert!(physics.state().unwrap().on_ground);
}

/// A player placed inside the boat's box passes through the boat instead of being pushed out
/// of it, until it no longer overlaps the boat.
#[test]
fn a_player_left_inside_the_boat_passes_through_it_until_clear() {
    let registries = fixture_registries();
    let mut client_world = riding_world();
    let seated = seated_boxes(&client_world, &registries);
    let world = super::super::runtime_system::leave_local_mount(
        &mut client_world,
        &registries,
        &physics_at([5.5, 1.0, 8.5]),
    )
    .expect("the stream stays connected");
    assert_eq!(
        boxes_at_the_boat(&world),
        seated,
        "the boat is passed through"
    );
    super::super::runtime_system::settle_passed_through_vehicle(
        &mut client_world,
        &physics_at([5.5, 1.0, 9.0]),
    );
    let session = client_world.session.as_ref().unwrap();
    let stream = &session.stream;
    let world = session_world::colliders::collision_world(
        stream,
        registries.registry(stream.network_id_mode()),
        &session.movement_colliders,
    );
    assert_eq!(boxes_at_the_boat(&world), seated, "still overlapping");
    super::super::runtime_system::settle_passed_through_vehicle(
        &mut client_world,
        &physics_at([5.5, 1.0, 9.5]),
    );
    let session = client_world.session.as_ref().unwrap();
    let stream = &session.stream;
    let world = session_world::colliders::collision_world(
        stream,
        registries.registry(stream.network_id_mode()),
        &session.movement_colliders,
    );
    assert_eq!(
        boxes_at_the_boat(&world),
        seated + 1,
        "clear of it, the boat collides"
    );
}
