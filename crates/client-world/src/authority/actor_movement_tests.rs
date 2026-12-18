use super::*;
use assets::RuntimeAssets;
use protocol::{ActorEvent, ActorKind, ActorSpawnEvent, WorldBootstrap, WorldEvent};
use std::sync::Arc;

/// Spawns a remote actor at the origin with an optional resident all-air column.
fn authority(player: bool, loaded: bool) -> WorldAuthority {
    let mut authority = WorldAuthority::new(
        WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    );
    if loaded {
        authority.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
    }
    authority
        .apply_ordered_event(
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind: if player {
                    ActorKind::Player {
                        uuid: [2; 16],
                        username: "Remote".into(),
                    }
                } else {
                    ActorKind::Entity {
                        identifier: "minecraft:pig".into(),
                    }
                },
                position: [0.0; 3],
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
            })),
            Some(1),
        )
        .unwrap();
    authority
}

/// Builds a partial MoveActor update without changing its vertical native origin.
fn movement(x: Option<f32>, forced: bool) -> ActorMoveEvent {
    ActorMoveEvent {
        dimension: 0,
        runtime_id: 2,
        position: [x, None, None],
        position_origin: ActorPositionOrigin::NetworkOffset,
        pitch: None,
        yaw: None,
        head_yaw: None,
        on_ground: None,
        teleported: forced,
        force_local_move: false,
        player_mode: None,
        source_tick: None,
        interpolation: Default::default(),
    }
}

#[test]
fn forced_actor_move_interpolates_below_two_blocks_and_snaps_at_the_boundary() {
    for player in [false, true] {
        for x in [f32::from_bits(2.0_f32.to_bits() - 1), 2.0] {
            let mut authority = authority(player, true);
            authority
                .apply_ordered_event(
                    WorldEvent::Actor(ActorEvent::Move(movement(Some(x), true))),
                    Some(2),
                )
                .unwrap();
            if x < 2.0 {
                assert_eq!(authority.actor(2).unwrap().position[0], 0.0);
                authority.advance_actor_interpolation_ticks(1);
                assert_eq!(authority.actor(2).unwrap().position[0], x * (1.0 / 3.0));
            } else {
                assert_eq!(authority.actor(2).unwrap().position[0], x);
            }
        }
    }
}

#[test]
fn minecart_late_base_preserves_spawn_origin_and_teleport_boundary() {
    for late in [false, true] {
        let mut authority = authority(false, true);
        let registry = || {
            WorldEvent::Actor(ActorEvent::Identifiers(protocol::ActorIdentifierRegistry {
                entries: Arc::from([protocol::ActorIdentifier {
                    identifier: "fixture:cart".into(),
                    base_identifier: "minecraft:hopper_minecart".into(),
                }]),
                skipped: 0,
            }))
        };
        if !late {
            authority.apply_ordered_event(registry(), Some(2)).unwrap();
        }
        authority
            .apply_ordered_event(
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: 2,
                    runtime_id: 2,
                    kind: ActorKind::Entity {
                        identifier: "fixture:cart".into(),
                    },
                    position: [0.0, -32.0, 0.0],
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
                })),
                Some(if late { 2 } else { 3 }),
            )
            .unwrap();
        if late {
            authority.apply_ordered_event(registry(), Some(3)).unwrap();
        }
        let actor = authority.actor(2).unwrap();
        assert_eq!(
            actor.native_position()[1].to_bits(),
            (-32.0_f32).to_bits(),
            "late {late}"
        );
        assert_eq!(
            actor.last_received_native_position()[1].to_bits(),
            (-32.0_f32).to_bits()
        );
        let mut movement = movement(None, true);
        movement.position[1] = Some(-30.0);
        authority
            .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(4))
            .unwrap();
        let actor = authority.actor(2).unwrap();
        assert!(
            actor.teleported,
            "a two-block movement must snap, late {late}"
        );
        assert_eq!(actor.interpolation_ticks_remaining, 0);
        assert_eq!(actor.native_position()[1].to_bits(), (-30.0_f32).to_bits());
    }
}

#[test]
fn ordinary_moves_snap_only_when_the_target_column_is_absent() {
    for loaded in [false, true] {
        let mut authority = authority(false, loaded);
        authority
            .apply_ordered_event(
                WorldEvent::Actor(ActorEvent::Move(movement(Some(1.0), false))),
                Some(2),
            )
            .unwrap();
        assert_eq!(
            authority.actor(2).unwrap().position[0],
            if loaded { 0.0 } else { 1.0 }
        );
    }
}

#[test]
fn partial_forced_updates_measure_from_the_latest_decoded_target() {
    let mut authority = authority(false, true);
    authority
        .apply_ordered_event(
            WorldEvent::Actor(ActorEvent::Move(movement(Some(1.0), false))),
            Some(2),
        )
        .unwrap();
    assert_eq!(authority.actor(2).unwrap().position[0], 0.0);
    authority
        .apply_ordered_event(
            WorldEvent::Actor(ActorEvent::Move(movement(None, true))),
            Some(3),
        )
        .unwrap();
    // The target is already the latest decoded one, so nothing further to snap to.
    assert_eq!(authority.actor(2).unwrap().position[0], 0.0);
    authority.advance_actor_interpolation_ticks(1);
    assert_eq!(authority.actor(2).unwrap().position[0], 1.0 / 3.0);
    authority
        .apply_ordered_event(
            WorldEvent::Actor(ActorEvent::Move(movement(Some(3.0), true))),
            Some(4),
        )
        .unwrap();
    assert_eq!(
        authority.actor(2).unwrap().position[0],
        3.0,
        "a flagged jump of two blocks or more from the latest target snaps"
    );
}

#[test]
fn flagged_steps_of_a_steadily_moving_actor_never_snap() {
    // A server that flags every scripted per-tick move must not make an actor jump ahead of its
    // own glide, including the 0.5 to 0.9 block steps of a replayed walker's jumps and step-ups.
    let mut authority = authority(false, true);
    let mut previous = 0.0_f32;
    let mut x = 0.0_f32;
    for step in 1..=12_u64 {
        x += if step % 4 == 0 { 0.85 } else { 0.28 };
        authority
            .apply_ordered_event(
                WorldEvent::Actor(ActorEvent::Move(movement(Some(x), true))),
                Some(step + 1),
            )
            .unwrap();
        authority.advance_actor_interpolation_ticks(1);
        let actor = authority.actor(2).unwrap();
        assert!(!actor.teleported, "step {step} snapped");
        assert!(
            actor.position[0] > previous && actor.position[0] < x,
            "step {step}: {} should trail {x} and advance past {previous}",
            actor.position[0]
        );
        previous = actor.position[0];
    }
}

#[test]
fn move_player_teleports_keep_their_own_rules() {
    let mut authority = authority(true, true);
    let mut movement = movement(Some(0.1), true);
    movement.position_origin = ActorPositionOrigin::Feet;
    movement.player_mode = Some(protocol::MovePlayerMode::Teleport);
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(2))
        .unwrap();
    assert_eq!(authority.actor(2).unwrap().position[0], 0.1);
}

/// Normal player updates place the actor directly until its first completed actor tick.
#[test]
fn normal_player_moves_before_the_first_tick_do_not_start_interpolation() {
    let mut authority = authority(true, true);
    for (sequence, x) in [(2, 1.0), (3, 2.0)] {
        let mut movement = movement(Some(x), false);
        movement.player_mode = Some(protocol::MovePlayerMode::Normal);
        authority
            .apply_ordered_event(
                WorldEvent::Actor(ActorEvent::Move(movement)),
                Some(sequence),
            )
            .unwrap();
        let actor = authority.actor(2).unwrap();
        assert_eq!(actor.position[0], x);
        assert_eq!(actor.last_received_pose().position[0], x);
        assert_eq!(actor.interpolation_ticks_remaining, 0);
        assert!(!actor.teleported);
    }
    authority.advance_actor_interpolation_ticks(1);
    let mut movement = movement(Some(5.0), false);
    movement.player_mode = Some(protocol::MovePlayerMode::Normal);
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(movement)), Some(4))
        .unwrap();
    assert_eq!(authority.actor(2).unwrap().position[0], 2.0);
    authority.advance_actor_interpolation_ticks(1);
    assert_eq!(authority.actor(2).unwrap().position[0], 3.0);
}

/// A target outside resident terrain moves directly without cancelling an earlier lerp.
#[test]
fn normal_player_moves_without_terrain_preserve_the_active_interpolation() {
    let mut authority = authority(true, true);
    authority.advance_actor_interpolation_ticks(1);
    let mut ordinary = movement(Some(9.0), false);
    ordinary.player_mode = Some(protocol::MovePlayerMode::Normal);
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(ordinary)), Some(2))
        .unwrap();
    authority.advance_actor_interpolation_ticks(1);
    assert_eq!(authority.actor(2).unwrap().position[0], 3.0);
    ordinary.position[0] = Some(20.0);
    authority
        .apply_ordered_event(WorldEvent::Actor(ActorEvent::Move(ordinary)), Some(3))
        .unwrap();
    let actor = authority.actor(2).unwrap();
    assert_eq!(actor.position[0], 20.0);
    assert_eq!(actor.interpolation_ticks_remaining, 2);
    assert_eq!(actor.received_pose.position[0], 9.0);
    assert_eq!(actor.last_received_pose().position[0], 20.0);
    assert!(!actor.teleported);
    authority.advance_actor_interpolation_ticks(1);
    assert_eq!(authority.actor(2).unwrap().position[0], 14.5);
    authority.advance_actor_interpolation_ticks(1);
    assert_eq!(authority.actor(2).unwrap().position[0], 9.0);
}
