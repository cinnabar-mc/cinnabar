use super::*;
use protocol::test_support::packets::{ActorAbsoluteFixture, move_actor_absolute_event};

/// Starts a session without a client-fed rig to exercise early incoming movement too.
fn authority() -> WorldAuthority {
    WorldAuthority::new(
        WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.5, 2.620_01, 0.5],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    )
}

#[test]
fn actor_move_controls_admit_only_marked_local_positions() {
    for runtime_id in [1, 2] {
        for (flags, allowed) in [
            (0, false),
            (1, false),
            (2, true),
            (3, true),
            (4, true),
            (5, true),
            (6, true),
            (7, true),
            (8, false),
            (15, true),
        ] {
            let mut authority = authority();
            let event = move_actor_absolute_event(ActorAbsoluteFixture {
                runtime_id,
                flags,
                position: [3.0, 64.5, 4.0],
                ..Default::default()
            })
            .unwrap()
            .unwrap();
            authority.apply_ordered_event(event, Some(1)).unwrap();
            assert_eq!(
                authority.has_pending_spatial_control(),
                runtime_id == 1 && allowed
            );
            let controls = authority.take_committed_controls();
            if runtime_id == 1 && allowed {
                assert!(
                    matches!(controls.as_slice(), [CommittedControlEvent::LocalActorMove { sequence: 1, resolved, .. }] if resolved.position == [3.0,64.5,4.0])
                );
            } else {
                assert!(controls.is_empty());
                assert_eq!(
                    authority.resolved_server_position().position,
                    [0.5, 2.620_01, 0.5]
                );
            }
        }
    }
}

#[test]
fn partial_marked_moves_merge_the_latest_decoded_target_without_admitting_unmarked_moves() {
    let mut authority = authority();
    let event = move_actor_absolute_event(ActorAbsoluteFixture {
        runtime_id: 1,
        flags: 0,
        position: [10.0, 64.5, 20.0],
        ..Default::default()
    })
    .unwrap()
    .unwrap();
    authority
        .apply_ordered_event(event.clone(), Some(1))
        .unwrap();
    assert!(authority.take_committed_controls().is_empty());
    let WorldEvent::Actor(ActorEvent::Move(mut movement)) = event else {
        panic!("move")
    };
    movement.position = [None, Some(65.0), None];
    movement.force_local_move = true;
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(2))
        .unwrap();
    assert!(
        matches!(authority.take_committed_controls().as_slice(), [CommittedControlEvent::LocalActorMove { resolved, .. }] if resolved.position == [10.0,65.0,20.0])
    );
    movement.dimension = 1;
    movement.position = [Some(999.0); 3];
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(3))
        .unwrap();
    assert!(authority.take_committed_controls().is_empty());
    assert_eq!(
        authority.resolved_server_position().position,
        [10.0, 65.0, 20.0]
    );
}

#[test]
fn the_first_partial_move_starts_from_the_position_before_it_in_wire_order() {
    let mut authority = authority();
    let event = move_actor_absolute_event(ActorAbsoluteFixture {
        runtime_id: 1,
        flags: 0,
        position: [10.0, 64.5, 20.0],
        ..Default::default()
    })
    .unwrap()
    .unwrap();
    let WorldEvent::Actor(ActorEvent::Move(mut movement)) = event else {
        panic!("move")
    };
    movement.position = [None, Some(80.0), None];
    let mut moved = |authority: &mut WorldAuthority, sequence| {
        let event = WorldEvent::Actor(ActorEvent::Move(movement));
        authority
            .apply_ordered_event(event, Some(sequence))
            .unwrap();
        movement.force_local_move = true;
    };
    moved(&mut authority, 3);
    authority.resolve_position(2, [2.0, 70.0, 3.0]);
    authority.resolve_position(4, [5.0, 71.0, 6.0]);
    moved(&mut authority, 5);
    assert_eq!(
        authority.resolved_server_position().position,
        [2.0, 80.0, 3.0]
    );
}

#[test]
fn only_a_dimension_change_replaces_what_a_partial_move_leaves_out() {
    let mut authority = authority();
    let event = move_actor_absolute_event(ActorAbsoluteFixture {
        runtime_id: 1,
        flags: 0,
        position: [10.0, 64.5, 20.0],
        ..Default::default()
    })
    .unwrap()
    .unwrap();
    authority
        .apply_ordered_event(event.clone(), Some(1))
        .unwrap();
    authority.reset_dimension(2, 1);
    authority.resolve_position(2, [30.0, 80.0, 40.0]);
    authority.take_committed_controls();
    // A delayed old-dimension update must not seed the new dimension's target.
    authority
        .apply_ordered_event(event.clone(), Some(3))
        .unwrap();
    let WorldEvent::Actor(ActorEvent::Move(mut movement)) = event else {
        panic!("move")
    };
    movement.dimension = 1;
    movement.force_local_move = true;
    movement.position = [None, Some(81.0), None];
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(4))
        .unwrap();
    assert!(
        matches!(authority.take_committed_controls().as_slice(), [CommittedControlEvent::LocalActorMove { resolved, .. }] if resolved.position == [30.0,81.0,40.0])
    );
    authority.apply_player_move(
        5,
        MovePlayerEvent {
            runtime_id: 1,
            position: [50.0, 90.0, 60.0],
            ..Default::default()
        },
    );
    movement.position = [Some(51.0), None, None];
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(6))
        .unwrap();
    assert!(
        matches!(authority.take_committed_controls().as_slice(), [CommittedControlEvent::LocalActorMove { resolved, .. }] if resolved.position == [51.0,81.0,40.0])
    );
    // The server compares each axis with its last actor move, not with its last teleport.
    authority.apply_player_move(
        7,
        MovePlayerEvent {
            runtime_id: 1,
            position: [0.0, 32_000.0, 0.0],
            mode: protocol::MovePlayerMode::Teleport,
            ..Default::default()
        },
    );
    movement.position = [None, Some(91.0), None];
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(8))
        .unwrap();
    assert!(
        matches!(authority.take_committed_controls().as_slice(), [CommittedControlEvent::LocalActorMove { resolved, .. }] if resolved.position == [51.0,91.0,40.0])
    );
}

#[test]
fn marked_moves_keep_the_aim_of_axes_the_server_left_out() {
    let mut authority = authority();
    let WorldEvent::Actor(ActorEvent::Move(mut movement)) =
        move_actor_absolute_event(ActorAbsoluteFixture {
            runtime_id: 1,
            flags: 4,
            position: [10.0, 64.5, 20.0],
            ..Default::default()
        })
        .unwrap()
        .unwrap()
    else {
        panic!("move")
    };
    for (sequence, (yaw, pitch, force_local_move, expected)) in (1..).zip([
        (None, None, true, Some([0.0, 0.0])),
        (Some(75.0), Some(19.5), true, Some([75.0, 19.5])),
        (Some(-129.0), None, false, None),
        (None, Some(-33.75), true, Some([-129.0, -33.75])),
    ]) {
        movement.yaw = yaw;
        movement.pitch = pitch;
        movement.force_local_move = force_local_move;
        authority
            .apply_ordered_event(
                WorldEvent::Actor(ActorEvent::Move(movement)),
                Some(sequence),
            )
            .unwrap();
        let published = authority
            .take_committed_controls()
            .into_iter()
            .find_map(|control| match control {
                CommittedControlEvent::LocalActorMove { aim, .. } => Some(aim),
                _ => None,
            });
        assert_eq!(published, expected);
    }
}
