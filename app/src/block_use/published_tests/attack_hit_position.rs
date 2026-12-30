//! Attack packets retain the actor intercept published before the press frame.
use super::*;
use protocol::test_support::transactions::observe_transaction;

/// Supplies an actor and successfully written movement without publishing a melee pick.
pub(super) fn unpublished_attack_fixture(z: f32) -> (World, client_session::CapturedPackets) {
    let (mut world, mut captured) = fixture();
    actor_use_tests::spawn(&mut world, z);
    world.init_resource::<crate::melee::MeleeTarget>();
    world.init_resource::<client_presentation::aim_assist::AimAssistFrame>();
    world.init_resource::<client_presentation::camera::ServerCameraView>();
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
    captured.drain();
    (world, captured)
}

/// Supplies one selectable actor and publishes the frame before its attack.
pub(crate) fn attack_fixture(z: f32) -> (World, client_session::CapturedPackets) {
    let (mut world, captured) = unpublished_attack_fixture(z);
    // Publish the frame before the attack without pressing the attack button.
    world
        .run_system_cached(crate::melee::prepare_melee)
        .unwrap();
    (world, captured)
}

/// Reads the fixture actor's first interaction box for a selected assisted target.
pub(super) fn actor_pick_bounds(world: &World) -> (Vec3, Vec3) {
    let client = world.resource::<session_world::ClientWorld>();
    let authority = client.stream().unwrap().authority();
    let (minimum, maximum) = authority
        .pick_hit_boxes(authority.actor(99).unwrap())
        .into_inner()
        .next()
        .unwrap();
    (Vec3::from_array(minimum), Vec3::from_array(maximum))
}

/// Reads the complete lifetime captured with an assisted actor's geometry.
pub(super) fn actor_pick_lifetime(world: &World) -> actor_animation::ActorLifetimeId {
    world
        .resource::<session_world::ClientWorld>()
        .stream()
        .unwrap()
        .authority()
        .actor_lifetime(99)
        .unwrap()
}

/// Admits a fresh attack through the production pick and packet producers.
pub(crate) fn attack(world: &mut World) {
    let snapshot = world
        .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
        .route_and_finalize(semantic_input::DeviceFrame {
            keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                mouse_buttons: vec![1],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
    ));
    world
        .run_system_cached(crate::melee::prepare_melee)
        .unwrap();
    world
        .run_system_cached(crate::melee::produce_attacks)
        .unwrap();
}

/// Reads the ordinary actor ray without changing its frame or interaction authority.
pub(super) fn picked_point(world: &World) -> [f32; 3] {
    let client = world.resource::<session_world::ClientWorld>();
    let authority = client.stream().unwrap().authority();
    let ray = world
        .resource::<InteractionOriginSnapshot>()
        .outbound_ray()
        .unwrap();
    gameplay::melee::pick_actor_by(
        authority.remote_actors(),
        |actor| authority.pick_hit_boxes(actor),
        ray.origin().to_array(),
        ray.direction().to_array(),
        3.0,
    )
    .unwrap()
    .point
}

/// Applies one ordered actor movement and advances the requested interpolation steps.
pub(super) fn move_actor(world: &mut World, position: [Option<f32>; 3], ticks: u32) {
    let mut client = world.resource_mut::<session_world::ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Move(protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: 99,
                position,
                position_origin: protocol::ActorPositionOrigin::Feet,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: None,
                teleported: false,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            })),
        )
        .unwrap();
    stream.poll([4.5, 2.620_01, 8.5], 0);
    assert_eq!(stream.committed_sequence(), sequence);
    stream.advance_actor_interpolation_frame(ticks);
}

#[test]
fn repeated_actor_publication_refreshes_boxes_lifetimes_and_removals() {
    let (mut world, _captured) = attack_fixture(7.5);
    let publish = |world: &mut World| {
        world
            .run_system_cached(crate::melee::complete_melee_actor_frame)
            .unwrap();
        world
            .run_system_cached(crate::melee::prepare_melee)
            .unwrap();
        world.resource::<crate::melee::MeleeTarget>().crosshair
    };
    for z in [7.6, 7.7, 7.8, 7.5] {
        move_actor(&mut world, [None, None, Some(z)], 1);
        let point = picked_point(&world);
        assert!(
            matches!(publish(&mut world), Some(gameplay::melee::Crosshair::Actor(hit))
            if hit.runtime_id == 99 && hit.point == point)
        );
    }
    let original = actor_pick_lifetime(&world);
    actor_use_tests::remove(&mut world);
    actor_use_tests::spawn(&mut world, 7.9);
    assert_ne!(actor_pick_lifetime(&world), original);
    let point = picked_point(&world);
    assert!(
        matches!(publish(&mut world), Some(gameplay::melee::Crosshair::Actor(hit))
        if hit.runtime_id == 99 && hit.point == point)
    );
    actor_use_tests::remove(&mut world);
    assert!(!matches!(
        publish(&mut world),
        Some(gameplay::melee::Crosshair::Actor(_))
    ));
}

#[test]
fn attack_hit_position_keeps_the_previous_frame_intercept_when_the_actor_moves() {
    let (mut world, mut captured) = attack_fixture(7.5);
    let previous = picked_point(&world);
    move_actor(&mut world, [None, None, Some(7.8)], 1);
    let current = picked_point(&world);
    assert_ne!(previous, current, "the actor must move before this press");
    attack(&mut world);
    let packets = captured.drain();
    let tx = packets.iter().find_map(observe_transaction).unwrap();
    let actor = tx.actor_use().unwrap();
    assert_eq!(actor.runtime_id, 99);
    assert_eq!(actor.hit_position, previous);
    assert_eq!(actor.from_position, [4.5, 2.620_01, 8.5]);
}

#[test]
fn attack_hit_position_retains_completed_geometry_after_catchup() {
    for assisted in [false, true] {
        let (mut world, mut captured) = attack_fixture(7.5);
        if assisted {
            let (minimum, maximum) = actor_pick_bounds(&world);
            let lifetime = actor_pick_lifetime(&world);
            world
                .resource_mut::<client_presentation::aim_assist::AimAssistFrame>()
                .target = Some(client_presentation::aim_assist::AimAssistTarget {
                kind: client_presentation::aim_assist::TargetKind::Actor(lifetime),
                minimum,
                maximum,
                point: (minimum + maximum) * 0.5,
                direction: Vec3::NEG_Z,
                score: 0.0,
            });
            world
                .run_system_cached(crate::melee::prepare_melee)
                .unwrap();
        }
        let before = picked_point(&world);
        move_actor(&mut world, [None, None, Some(6.66)], 2);
        let completed = picked_point(&world);
        assert_ne!(before, completed);
        world
            .run_system_cached(crate::melee::complete_melee_actor_frame)
            .unwrap();
        attack(&mut world);
        let packets = captured.drain();
        let tx = packets.iter().find_map(observe_transaction).unwrap();
        assert_eq!(tx.actor_use().unwrap().hit_position, completed);
    }
}

/// Publishes a frame whose interaction admission waits for its hotbar announcement.
pub(super) fn defer_hand_admission(world: &mut World) {
    let runtime_id = world
        .resource::<session_world::ClientWorld>()
        .stream()
        .unwrap()
        .local_player_runtime_id();
    {
        let mut player = world.resource_mut::<client_state::PlayerRuntime>();
        let session = player.inventory.session_id();
        player
            .inventory
            .publish_local_runtime_id(session, runtime_id)
            .unwrap();
        player
            .inventory
            .ledger_mut()
            .apply(&InventoryEvent::Slot(InventorySlotEvent {
                identity: SlotIdentity {
                    container: ContainerIdentity::window(0),
                    slot: 1,
                },
                stack: protocol::NetworkItemStack::empty(),
                storage_item: None,
            }));
        let mode = player.facts.player_game_mode();
        player.inventory.queue_local_hotbar_selection(1, mode);
        assert!(gameplay::mining::hand_interaction_selection(&player).is_none());
    }
    world
        .run_system_cached(crate::melee::prepare_melee)
        .unwrap();
}

/// Sends the pending announcement and confirms that hand admission has resumed.
pub(super) fn resume_hand_admission(world: &mut World) {
    assert!(
        world
            .run_system_cached(crate::hotbar::ordered::flush_existing)
            .unwrap()
    );
    let player = world.resource::<client_state::PlayerRuntime>();
    assert!(gameplay::mining::hand_interaction_selection(player).is_some());
}

#[test]
fn attack_hit_position_retains_completed_geometry_while_hand_admission_waits() {
    let (mut world, mut captured) = attack_fixture(7.5);
    defer_hand_admission(&mut world);
    move_actor(&mut world, [None, None, Some(6.66)], 2);
    let completed = picked_point(&world);
    world
        .run_system_cached(crate::melee::complete_melee_actor_frame)
        .unwrap();
    resume_hand_admission(&mut world);
    attack(&mut world);
    let packets = captured.drain();
    let tx = packets.iter().find_map(observe_transaction).unwrap();
    assert_eq!(tx.actor_use().unwrap().hit_position, completed);
}

#[test]
fn attack_hit_position_uses_the_published_ray_when_the_press_frame_looks_away() {
    let (mut world, mut captured) = attack_fixture(7.5);
    let previous = picked_point(&world);
    let ray = frame_origin(
        &world,
        Vec3::new(4.5, 2.5, 8.5),
        Quat::from_rotation_y(std::f32::consts::PI),
    );
    world.insert_resource(ray);
    attack(&mut world);
    let packets = captured.drain();
    let tx = packets
        .iter()
        .find_map(observe_transaction)
        .expect("the published actor hit survives the new look direction");
    assert_eq!(tx.actor_use().unwrap().hit_position, previous);
}

#[test]
fn attack_hit_position_keeps_the_ray_origin_for_an_enclosing_box() {
    let (mut world, mut captured) = attack_fixture(8.5);
    let previous = picked_point(&world);
    assert_eq!(previous, [4.5, 2.5, 8.5]);
    let ray = frame_origin(&world, Vec3::new(4.6, 2.5, 8.5), Quat::IDENTITY);
    world.insert_resource(ray);
    attack(&mut world);
    let packets = captured.drain();
    let tx = packets.iter().find_map(observe_transaction).unwrap();
    assert_eq!(tx.actor_use().unwrap().hit_position, previous);
}

#[test]
fn attack_hit_position_does_not_redirect_published_geometry_to_a_reused_runtime_id() {
    let (mut world, mut captured) = attack_fixture(7.5);
    actor_use_tests::spawn(&mut world, 7.8);
    attack(&mut world);
    let packets = captured.drain();
    assert!(
        packets.iter().all(|packet| {
            observe_transaction(packet).is_none_or(|tx| tx.actor_use().is_none())
        })
    );
}

#[test]
fn attack_hit_position_retires_the_pick_after_a_position_reset() {
    let (mut world, mut captured) = attack_fixture(7.5);
    {
        let mut movement = world.resource_mut::<MovementTicker>();
        movement.reset(7, 101, [4.5, 2.620_01, 8.5]);
        movement.set_source(gameplay::movement::MovementSource::Physics);
    }
    attack(&mut world);
    assert!(captured.drain().is_empty());
}

#[test]
fn attack_hit_position_recasts_after_a_position_reset_with_new_movement() {
    let (mut world, mut captured) = attack_fixture(7.5);
    let previous = picked_point(&world);
    let position = [4.6, 2.620_01, 8.5];
    {
        let mut movement = world.resource_mut::<MovementTicker>();
        movement.reset(7, 101, position);
        movement.set_source(gameplay::movement::MovementSource::Physics);
        let mut sample = gameplay::test_support::survival_mining::completed(102);
        sample.position = position;
        movement.enqueue_completed_physics(sample).unwrap();
    }
    world.resource_scope(|world, mut movement: Mut<MovementTicker>| {
        let network = world.resource::<NetworkHandle<PackApplication>>();
        gameplay::movement::flush_player_auth_inputs_guarded(
            &mut movement,
            gameplay::movement::OUTBOX_CAPACITY,
            Some(gameplay::test_support::survival_mining::evidence()),
            |identity, packet, guard, _| network.send_physics_packet(identity, packet, guard),
        )
        .unwrap();
    });
    captured.drain();
    let ray = frame_origin(&world, Vec3::new(4.6, 2.5, 8.5), Quat::IDENTITY);
    world.insert_resource(ray);
    let current = picked_point(&world);
    assert_ne!(previous, current);
    attack(&mut world);
    let packets = captured.drain();
    let tx = packets.iter().find_map(observe_transaction).unwrap();
    let actor = tx.actor_use().unwrap();
    assert_eq!(actor.from_position, position);
    assert_eq!(actor.hit_position, current);
}

#[test]
fn attack_hit_position_keeps_the_assisted_actor_point_instead_of_the_box_entry() {
    for moved_x in [None, Some(6.5), Some(60.5)] {
        let (mut world, mut captured) = attack_fixture(7.5);
        let point = Vec3::new(4.5, 2.4, 7.5);
        let (minimum, maximum) = actor_pick_bounds(&world);
        let lifetime = actor_pick_lifetime(&world);
        let direction = (point - Vec3::new(4.5, 2.5, 8.5)).normalize();
        world
            .resource_mut::<client_presentation::aim_assist::AimAssistFrame>()
            .target = Some(client_presentation::aim_assist::AimAssistTarget {
            kind: client_presentation::aim_assist::TargetKind::Actor(lifetime),
            minimum,
            maximum,
            point,
            direction,
            score: 0.0,
        });
        world
            .resource_mut::<InteractionOriginSnapshot>()
            .assist_direction(direction);
        assert_ne!(picked_point(&world), point.to_array());
        world
            .run_system_cached(crate::melee::prepare_melee)
            .unwrap();
        if let Some(x) = moved_x {
            move_actor(&mut world, [Some(x), None, None], 3);
        }
        attack(&mut world);
        let packets = captured.drain();
        let tx = packets.iter().find_map(observe_transaction).unwrap();
        let actor = tx.actor_use().unwrap();
        assert_eq!(actor.runtime_id, 99);
        assert_eq!(actor.hit_position, point.to_array());
    }
}

#[test]
fn attack_hit_position_uses_the_published_actor_pose_after_a_large_press_frame_move() {
    let (mut world, mut captured) = attack_fixture(7.5);
    let point = picked_point(&world);
    move_actor(&mut world, [Some(60.5), None, None], 3);
    attack(&mut world);
    let packets = captured.drain();
    let tx = packets.iter().find_map(observe_transaction).unwrap();
    assert_eq!(tx.actor_use().unwrap().hit_position, point);
}
