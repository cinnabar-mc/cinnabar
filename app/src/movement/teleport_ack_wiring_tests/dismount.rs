use super::*;

/// The local player riding a boat on the fixture's stone row.
fn riding_world() -> ClientWorld {
    let mut stream = super::correction_presentation::grounded_stream([4.5, 2.62, 8.5]);
    stream
        .submit(
            3,
            WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 77,
                runtime_id: 77,
                kind: protocol::ActorKind::Entity {
                    identifier: "minecraft:boat".into(),
                },
                position: [5.5, 1.0, 8.5],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: std::sync::Arc::from([]),
                attributes: std::sync::Arc::from([]),
                properties: std::sync::Arc::from([]),
                links: std::sync::Arc::from([]),
            })),
        )
        .unwrap();
    stream
        .submit(
            4,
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
    ClientWorld::with_stream(stream)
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

/// A player getting off on open water starts above the hull, so the boat collides from the
/// first tick and the player lands on it instead of sinking through it.
#[test]
fn a_player_lifted_out_of_the_boat_lands_on_it() {
    let registries = fixture_registries();
    let mut client_world = riding_world();
    let seated = seated_boxes(&client_world, &registries);
    // The boat's origin is at y = 1, so its hull spans 0.625 to 1.08.
    let physics = physics_at([5.5, 1.301, 8.5]);
    let world =
        super::super::runtime_system::leave_local_mount(&mut client_world, &registries, &physics)
            .expect("the stream stays connected");
    assert_eq!(boxes_at_the_boat(&world), seated + 1, "the boat collides");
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
