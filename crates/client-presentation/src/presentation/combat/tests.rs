//! Original synthetic actors for combat presentation contracts.
use super::*;
use chunk_pipeline::WorldStream;
use protocol::{ActorEvent, ActorSpawnEvent, ActorStatusEvent, ActorStatusKind, WorldEvent};
use std::sync::Arc;

/// Creates one ordinary player without installed artwork or a live account.
pub(crate) fn player_stream() -> WorldStream {
    actor_stream(
        2,
        protocol::ActorKind::Player {
            uuid: [1; 16],
            username: "fixture".into(),
        },
    )
}

/// Creates actor 2 without metadata in a session with the given local player.
fn actor_stream(local_runtime_id: u64, kind: protocol::ActorKind) -> WorldStream {
    let mut stream = WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: local_runtime_id,
        local_player_unique_id: local_runtime_id as i64,
        player_position: [0.0, 64.0, 0.0],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind,
                position: [0.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
    stream
}

/// Delivers one accepted actor event in its requested sequence.
pub(crate) fn event(stream: &mut WorldStream, sequence: u64, kind: ActorStatusKind) {
    stream
        .submit(
            sequence,
            WorldEvent::Actor(ActorEvent::Status(ActorStatusEvent {
                runtime_id: 2,
                kind,
                data: 0,
            })),
        )
        .unwrap();
}

#[test]
fn overlays_remain_flat_for_positive_ticks_and_restart_on_real_damage() {
    let mut stream = player_stream();
    for profile in [CombatVisuals::Legacy112, CombatVisuals::Modern] {
        event(&mut stream, 2, ActorStatusKind::Hurt);
        let expected = overlay(stream.authority().actor(2).unwrap(), profile);
        assert_ne!(expected, 0);
        for _ in 0..BEDROCK_112.hurt_ticks {
            assert_eq!(
                overlay(stream.authority().actor(2).unwrap(), profile),
                expected
            );
            stream.advance_actor_interpolation_frame(1);
        }
        assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
        event(&mut stream, 3, ActorStatusKind::Hurt);
        stream.advance_actor_interpolation_frame(7);
        event(&mut stream, 4, ActorStatusKind::Hurt);
        let actor = stream.authority().actor(2).unwrap();
        assert_eq!(actor.status.hurt_time, BEDROCK_112.hurt_ticks);
        assert_eq!(overlay(actor, profile), expected);
        event(&mut stream, 5, ActorStatusKind::HurtWithoutDamage);
        assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
        event(&mut stream, 6, ActorStatusKind::Death);
        assert_eq!(
            overlay(stream.authority().actor(2).unwrap(), profile),
            expected
        );
        event(&mut stream, 7, ActorStatusKind::SpawnAlive);
        assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
        // Start a fresh session so the next profile's events are independent.
        stream = player_stream();
    }
    let mut stream = player_stream();
    event(&mut stream, 2, ActorStatusKind::Hurt);
    let actor = stream.authority().actor(2).unwrap();
    assert_eq!(
        overlay(actor, CombatVisuals::Legacy112),
        pack_overlay_rgba8(BEDROCK_112.hurt_overlay)
    );
    assert_eq!(
        overlay(actor, CombatVisuals::Modern),
        pack_overlay_rgba8([1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA])
    );
}

#[test]
fn wither_death_uses_white_without_invulnerability_metadata() {
    let mut stream = actor_stream(
        1,
        protocol::ActorKind::Entity {
            identifier: assets::facts::VanillaEntity::Wither.identifier().into(),
        },
    );
    let profile = CombatVisuals::Modern;
    event(&mut stream, 2, ActorStatusKind::Hurt);
    assert_eq!(
        overlay(stream.authority().actor(2).unwrap(), profile),
        pack_overlay_rgba8([1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA])
    );
    event(&mut stream, 3, ActorStatusKind::Death);
    assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
    for (ticks, alpha) in [(20, 0.1), (80, 0.5), (100, 1.0), (1, 1.0)] {
        stream.advance_actor_interpolation_frame(ticks);
        for profile in [CombatVisuals::Legacy112, CombatVisuals::Modern] {
            assert_eq!(
                overlay(stream.authority().actor(2).unwrap(), profile),
                pack_overlay_rgba8([1.0, 1.0, 1.0, alpha])
            );
        }
    }
    event(&mut stream, 4, ActorStatusKind::SpawnAlive);
    assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
}

#[test]
fn custom_wither_inherits_the_white_death_overlay_only_with_the_native_base() {
    let white = pack_overlay_rgba8([1.0, 1.0, 1.0, 0.5]);
    let red = pack_overlay_rgba8([1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA]);
    for (base, expected) in [
        (assets::facts::VanillaEntity::Wither.identifier(), white),
        ("", red),
    ] {
        let mut stream = actor_stream(
            1,
            protocol::ActorKind::Entity {
                identifier: "custom:wither".into(),
            },
        );
        stream
            .submit(
                2,
                WorldEvent::Actor(ActorEvent::Identifiers(protocol::ActorIdentifierRegistry {
                    entries: [protocol::ActorIdentifier {
                        identifier: "custom:wither".into(),
                        base_identifier: base.into(),
                    }]
                    .into(),
                    skipped: 0,
                })),
            )
            .unwrap();
        event(&mut stream, 3, ActorStatusKind::Death);
        stream.advance_actor_interpolation_frame(100);
        assert_eq!(
            overlay(stream.authority().actor(2).unwrap(), CombatVisuals::Modern),
            expected,
            "{base}"
        );
    }
}
