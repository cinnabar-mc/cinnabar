use assets::facts::ParticleEffect;
use protocol::{
    ActorEvent, ActorMetadata, ActorMetadataValue, ParticleEvent, SpawnParticleEffectEvent,
};
use protocol_ids::ActorDataKey;

use crate::actor_store::{
    ActorStore,
    tests::{entity_spawn, network_move},
};

fn wither(flying: i16, invulnerable: i32) -> ActorStore {
    let mut store = ActorStore::new(1, 0);
    spawn_wither(&mut store, flying, invulnerable);
    store
}

fn spawn_wither(store: &mut ActorStore, flying: i16, invulnerable: i32) {
    store.apply(1, 1, wither_spawn(7, store.dimension, flying, invulnerable));
}

fn wither_spawn(runtime: u64, dimension: i32, flying: i16, invulnerable: i32) -> ActorEvent {
    let ActorEvent::Spawn(mut spawn) = entity_spawn(
        runtime,
        runtime as i64 + 10,
        "minecraft:wither",
        [
            ActorMetadata {
                key: ActorDataKey::AerialAttack.wire_value(),
                value: ActorMetadataValue::Short(flying),
            },
            ActorMetadata {
                key: ActorDataKey::InvulnerableTicks.wire_value(),
                value: ActorMetadataValue::Int(invulnerable),
            },
        ]
        .into(),
    ) else {
        unreachable!()
    };
    spawn.dimension = dimension;
    ActorEvent::Spawn(spawn)
}

fn tick(store: &mut ActorStore) -> Vec<SpawnParticleEffectEvent> {
    store.advance_interpolation_ticks(1);
    take_effects(store)
}

fn take_effects(store: &mut ActorStore) -> Vec<SpawnParticleEffectEvent> {
    let dimension = store.dimension;
    store
        .take_particle_effects()
        .into_iter()
        .map(|event| {
            assert_eq!(event.dimension, dimension);
            let ParticleEvent::Spawn(effect) = event.event else {
                unreachable!()
            };
            assert_eq!(effect.dimension, dimension);
            assert_eq!(effect.actor_unique_id, None);
            assert!(effect.position.iter().all(|value| value.is_finite()));
            effect
        })
        .collect()
}

#[test]
fn smoke_and_swirls_follow_each_head_and_both_boss_states() {
    for (flying, ticks, swirls) in [(1, 0, 0), (0, 0, 3), (1, 10, 3), (0, 10, 6)] {
        let effects = tick(&mut wither(flying, ticks));
        assert_eq!(effects.len(), 3 + swirls);
        for head in effects.chunks_exact(1 + swirls / 3) {
            assert_eq!(
                head[0].effect.as_ref(),
                ParticleEffect::BasicSmokeParticle.identifier()
            );
            assert_eq!(head[0].molang_variables, None);
            for swirl in &head[1..] {
                assert_eq!(
                    swirl.effect.as_ref(),
                    ParticleEffect::WitherBossInvulnerable.identifier()
                );
                assert!(swirl.molang_variables.is_some());
            }
        }
    }
}

#[test]
fn smoke_tracks_fixed_ticks_and_stops_when_the_runtime_id_is_reused() {
    let mut store = wither(1, 0);
    store.advance_interpolation_frame(0);
    assert!(store.take_particle_effects().is_empty());
    store.advance_interpolation_frame(2);
    let batched = store.take_particle_effects();
    assert_eq!(batched.len(), 6);
    let mut other = wither(1, 0);
    for _ in 0..2 {
        other.advance_interpolation_ticks(1);
    }
    assert_eq!(batched, other.take_particle_effects());
    store.apply(1, 2, entity_spawn(7, 18, "custom:wither", [].into()));
    assert!(tick(&mut store).is_empty());
}

#[test]
fn side_heads_rotate_around_the_body_below_the_center_head() {
    let at = [0.0, 64.0, 0.0];
    let [center, first, second] = super::heads(at, 0.0, 1.0);
    assert_eq!(center, [0.0, 67.0, 0.0]);
    assert_eq!(first, [f64::from(1.3_f32), 64.0 + f64::from(2.2_f32), 0.0]);
    assert_eq!(
        second,
        [f64::from(-1.3_f32), 64.0 + f64::from(2.2_f32), 0.0]
    );
    let [rotated, first, second] = super::heads(at, 90.0, 1.0);
    assert_eq!(rotated, center);
    assert!(first[0].abs() < 1e-6 && second[0].abs() < 1e-6);
    assert_eq!(
        [first[2], second[2]],
        [f64::from(1.3_f32), f64::from(-1.3_f32)]
    );
}

#[test]
fn smoke_follows_the_body_through_interpolated_movement() {
    let compiled = actor_animation::test_support::counting_random_compiled("minecraft:wither");
    let assets = std::sync::Arc::new(
        assets::RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    for rigged in [true, false] {
        let make_store = |yaw| {
            let mut store = if rigged {
                ActorStore::new_with_entity_assets(1, 0, assets.clone())
            } else {
                ActorStore::new(1, 0)
            };
            spawn_wither(&mut store, 1, 0);
            assert_eq!(tick(&mut store).len(), 3);
            let ActorEvent::Move(mut movement) = network_move(7, 64.0, false) else {
                unreachable!()
            };
            movement.position = [Some(3.0), None, None];
            movement.yaw = Some(yaw);
            movement.head_yaw = Some(yaw);
            store.apply(1, 2, ActorEvent::Move(movement));
            store
        };
        let mut turning = make_store(120.0);
        let mut straight = make_store(0.0);
        let mut batched = make_store(120.0);
        let mut stepped = Vec::new();
        for _ in 0..4 {
            let turned = tick(&mut turning);
            let unturned = tick(&mut straight);
            assert_eq!(turned.len(), 3);
            assert_eq!(unturned.len(), 3);
            let rig = turning.actor_rig(7);
            assert_eq!(rig.is_some(), rigged);
            let yaw = rig.map_or_else(|| turning.get(7).unwrap().yaw, |rig| rig.body_yaw);
            assert!(yaw > 0.0);
            let (sin, cos) = yaw.to_radians().sin_cos();
            let offset = [1.3 * (cos - 1.0), 0.0, 1.3 * sin];
            for ((turned, unturned), sign) in turned.iter().zip(&unturned).zip([0.0, 1.0, -1.0]) {
                for (axis, delta) in offset.into_iter().enumerate() {
                    let actual = turned.position[axis] - unturned.position[axis];
                    assert!(
                        (actual - delta * sign).abs() < 1e-5,
                        "body yaw={yaw}, axis={axis}"
                    );
                }
            }
            stepped.extend(turned);
        }
        batched.advance_interpolation_frame(4);
        assert_eq!(take_effects(&mut batched), stepped);
    }
}

#[test]
fn wither_smoke_and_swirls_follow_metadata_scale_about_the_feet() {
    for (scale, expected) in [(2.0, 2.0), (0.5, 0.5), (0.0, 0.0), (f32::NAN, 1.0)] {
        let mut scaled = wither(0, 10);
        let mut unscaled = wither(0, 10);
        assert_eq!(tick(&mut scaled), tick(&mut unscaled));
        scaled.apply(
            1,
            2,
            ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 7,
                metadata: [ActorMetadata {
                    key: ActorDataKey::Scale.wire_value(),
                    value: ActorMetadataValue::Float(scale),
                }]
                .into(),
                properties: [].into(),
                tick: 2,
            }),
        );
        let scaled = tick(&mut scaled);
        let unscaled = tick(&mut unscaled);
        assert_eq!(scaled.len(), 9);
        let head_offsets = [[0.0, 3.0, 0.0], [1.3, 2.2, 0.0], [-1.3, 2.2, 0.0]];
        for (index, (scaled, unscaled)) in scaled.iter().zip(&unscaled).enumerate() {
            assert_eq!(scaled.effect, unscaled.effect);
            for (axis, offset) in head_offsets[index / 3].into_iter().enumerate() {
                let actual = scaled.position[axis] - unscaled.position[axis];
                assert!(
                    (actual - (expected - 1.0) * offset).abs() < 1e-5,
                    "scale={scale}, effect={index}, axis={axis}, actual={actual}"
                );
            }
        }
    }
}

#[test]
fn wither_wave_publishes_every_smoke_and_swirl_from_both_ticks() {
    let mut stepped = wither_wave(30);
    let mut expected = Vec::new();
    for _ in 0..2 {
        stepped.advance_actor_interpolation_ticks(1);
        let effects = take_wave_effects(&mut stepped);
        assert_eq!(effects.len(), 30 * 9);
        expected.extend(effects);
    }
    let mut batched = wither_wave(30);
    batched.advance_actor_interpolation_frame(2);
    let effects = take_wave_effects(&mut batched);
    assert_eq!(effects.len(), expected.len());
    assert_eq!(effects, expected);
    let mut explicit = wither_wave(30);
    explicit.advance_actor_interpolation_ticks(2);
    assert_eq!(take_wave_effects(&mut explicit), expected);

    let mut inbox = crate::ParticleQueue::default();
    let mut mixed = wither_wave(30);
    let packet = |sequence| crate::CommittedParticleEvent {
        sequence,
        dimension: 0,
        actor_origin: None,
        event: ParticleEvent::ActorCritical {
            actor_runtime_id: 7,
            magic: false,
            particle_count: 1.0,
        },
    };
    mixed.push_committed_particle(packet(36));
    mixed.advance_actor_interpolation_frame(2);
    inbox.append(mixed.take_committed_particle_queue());
    let last = 36 + crate::COMMITTED_PARTICLE_CAPACITY as u64;
    for sequence in 37..=last {
        mixed.push_committed_particle(packet(sequence));
    }
    inbox.append(mixed.take_committed_particle_queue());
    let mut effects = inbox.drain();
    assert!(
        effects
            .by_ref()
            .take(expected.len())
            .map(|event| normalize_wave_session(event, mixed.actor_session_id()))
            .eq(expected)
    );
    assert!(effects.map(|event| event.sequence).eq(37..=last));
}

#[test]
fn oversized_wither_waves_keep_the_latest_effects_without_displacing_packet_events() {
    for (count, ticks) in [(1_000, 1), (100, 10), (2_000, 1), (200, 10)] {
        let mut wave = wither_wave(count);
        let mut inbox = crate::ParticleQueue::default();
        wave.advance_actor_interpolation_frame(1);
        inbox.append(wave.take_committed_particle_queue());
        for sequence in 0..crate::COMMITTED_PARTICLE_CAPACITY as u64 {
            inbox.push(crate::CommittedParticleEvent {
                sequence,
                dimension: 0,
                actor_origin: None,
                event: ParticleEvent::ActorCritical {
                    actor_runtime_id: 7,
                    magic: false,
                    particle_count: 1.0,
                },
            });
        }
        for _ in 1..ticks {
            wave.advance_actor_interpolation_frame(1);
            inbox.append(wave.take_committed_particle_queue());
        }
        assert!(
            inbox
                .take_ready(0)
                .drain()
                .map(|event| event.sequence)
                .eq(0..crate::COMMITTED_PARTICLE_CAPACITY as u64)
        );
        let mut actors = Vec::new();
        for _ in 0..2 {
            let mut batch = inbox.take_ready(8_192);
            let before = actors.len();
            actors.extend(
                batch
                    .drain()
                    .map(|event| event.actor_origin.unwrap().actor.runtime_id),
            );
            assert!(actors.len() - before <= 8_192);
        }
        assert_eq!(inbox.drain().count(), 0);
        let expected: Vec<_> = (0..ticks)
            .flat_map(|_| (7..7 + count).flat_map(|id| [id; 9]))
            .collect();
        assert_eq!(actors.len(), expected.len().min(16_384));
        assert!(expected.ends_with(&actors));
    }
}

#[test]
fn a_frame_without_a_tick_keeps_unpresented_wither_effects() {
    let mut authority = wither_wave(1);
    let mut inbox = crate::ParticleQueue::default();
    authority.advance_actor_interpolation_frame(1);
    inbox.append(authority.take_committed_particle_queue());
    authority.advance_actor_interpolation_frame(0);
    inbox.append(authority.take_committed_particle_queue());
    inbox.retain_dimension(0);
    assert_eq!(inbox.drain().count(), 9);
    assert_eq!(inbox.drain().count(), 0);
}

#[test]
fn wither_backlog_retains_the_latest_complete_frame_when_the_consumer_stalls() {
    let frame_ticks = simulation_clock::MAX_TICKS_PER_FRAME;
    let mut expected = wither_wave(30);
    let mut retained = Vec::new();
    let mut unread = wither_wave(30);
    let mut forwarded = wither_wave(30);
    let mut inbox = crate::ParticleQueue::default();
    for tick in 0..frame_ticks * 3 {
        expected.advance_actor_interpolation_ticks(1);
        let effects = take_wave_effects(&mut expected);
        assert_eq!(effects.len(), 30 * 9);
        if tick >= frame_ticks * 2 {
            retained.extend(effects);
        }
        unread.advance_actor_interpolation_ticks(1);
        forwarded.advance_actor_interpolation_ticks(1);
        inbox.append(forwarded.take_committed_particle_queue());
    }
    let mut batched = wither_wave(30);
    batched.advance_actor_interpolation_ticks(frame_ticks * 3);
    let unread = take_wave_effects(&mut unread);
    assert_eq!(unread.len(), retained.len());
    assert_eq!(unread, retained);
    let batched = take_wave_effects(&mut batched);
    assert_eq!(batched.len(), retained.len());
    assert_eq!(batched, retained);
    assert!(
        inbox
            .drain()
            .map(|event| normalize_wave_session(event, forwarded.actor_session_id()))
            .eq(retained)
    );
}

#[test]
fn a_small_wither_wave_keeps_the_existing_effect_history_capacity() {
    let mut reference = wither_wave(1);
    let mut expected = Vec::new();
    let mut unread = wither_wave(1);
    for _ in 0..100 {
        reference.advance_actor_interpolation_ticks(1);
        expected.extend(take_wave_effects(&mut reference));
        unread.advance_actor_interpolation_ticks(1);
    }
    let effects = take_wave_effects(&mut unread);
    assert_eq!(effects.len(), crate::COMMITTED_PARTICLE_CAPACITY);
    assert!(expected.ends_with(&effects));
}

/// Matches waves run in distinct sessions after checking each effect's actor namespace.
fn take_wave_effects(authority: &mut crate::WorldAuthority) -> Vec<crate::CommittedParticleEvent> {
    let session = authority.actor_session_id();
    authority
        .take_committed_particles()
        .into_iter()
        .map(|event| normalize_wave_session(event, session))
        .collect()
}

/// Checks the session before removing its per-run allocation from fixture comparisons.
fn normalize_wave_session(
    mut event: crate::CommittedParticleEvent,
    session: u64,
) -> crate::CommittedParticleEvent {
    let origin = event.actor_origin.as_mut().unwrap();
    assert_eq!(origin.actor.session_id, session);
    origin.actor.session_id = 0;
    event
}

/// Creates a wave whose bosses emit smoke, shield swirls and spawn swirls on every tick.
fn wither_wave(count: u64) -> crate::WorldAuthority {
    let mut authority = crate::WorldAuthority::new(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: true,
        },
        std::sync::Arc::new(assets::RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    );
    for runtime in 7..7 + count {
        authority
            .apply_ordered_event(
                protocol::WorldEvent::Actor(wither_spawn(runtime, 0, 0, 10)),
                Some(runtime),
            )
            .unwrap();
    }
    authority
}

#[test]
fn smoke_and_swirls_are_committed_in_custom_dimensions() {
    for dimension in [1000, i32::from(u16::MAX)] {
        let mut store = ActorStore::new(1, dimension);
        spawn_wither(&mut store, 0, 10);
        assert!(store.get(7).is_some());
        store.advance_interpolation_frame(1);
        let effects = take_effects(&mut store);
        assert_eq!(effects.len(), 9);
        for (index, effect) in effects.into_iter().enumerate() {
            let expected = if index.is_multiple_of(3) {
                ParticleEffect::BasicSmokeParticle
            } else {
                ParticleEffect::WitherBossInvulnerable
            };
            assert_eq!(effect.effect.as_ref(), expected.identifier());
        }
    }
}

#[test]
fn wither_effects_stop_on_removal_or_dimension_change() {
    let mut store = wither(0, 10);
    assert_eq!(tick(&mut store).len(), 9);
    store.apply(
        1,
        2,
        protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 17,
        }),
    );
    assert!(store.effect_members.withers.is_empty());
    assert!(tick(&mut store).is_empty());
    store.apply(1, 3, entity_spawn(7, 18, "minecraft:wither", [].into()));
    assert_eq!(tick(&mut store).len(), 6);
    store.reset_dimension(1, 4, 1);
    assert!(store.effect_members.withers.is_empty());
    assert!(tick(&mut store).is_empty());
}

#[test]
fn smoke_varies_between_ticks_and_skips_invalid_poses() {
    let mut store = wither(1, 0);
    let first = tick(&mut store);
    assert_ne!(first, tick(&mut store));

    let actor = store.actors.get_mut(&7).unwrap();
    let body_yaw = actor.body_yaw;
    actor.body_yaw = f32::NAN;
    store.advance_wither_particles();
    assert!(store.take_particle_effects().is_empty());

    let actor = store.actors.get_mut(&7).unwrap();
    actor.body_yaw = body_yaw;
    actor.yaw = f32::NAN;
    store.advance_wither_particles();
    assert!(store.take_particle_effects().is_empty());
}

#[test]
fn wither_spawn_swirls_accept_short_invulnerability_ticks() {
    let mut store = wither(1, 0);
    let key = ActorDataKey::InvulnerableTicks.wire_value();
    store
        .actors
        .get_mut(&7)
        .unwrap()
        .metadata
        .insert(key, ActorMetadataValue::Short(10));
    assert_eq!(tick(&mut store).len(), 6);
    store
        .actors
        .get_mut(&7)
        .unwrap()
        .metadata
        .insert(key, ActorMetadataValue::Short(0));
    assert_eq!(tick(&mut store).len(), 3);
}

#[test]
fn wither_particles_follow_the_advertised_base_even_after_spawn() {
    for late in [false, true] {
        let mut store = ActorStore::new(1, 0);
        let register = |store: &mut ActorStore| {
            store.apply_actor_interactions(protocol::ActorIdentifierRegistry {
                entries: [protocol::ActorIdentifier {
                    identifier: "fixture:boss".into(),
                    base_identifier: "minecraft:wither".into(),
                }]
                .into(),
                skipped: 0,
            });
        };
        if !late {
            register(&mut store);
        }
        store.apply(1, 1, entity_spawn(7, 17, "fixture:boss", [].into()));
        if late {
            assert!(tick(&mut store).is_empty());
            register(&mut store);
        }
        let particles = tick(&mut store);
        assert_eq!(particles.len(), 6, "late registration = {late}");
        for [smoke, swirl] in particles.as_chunks::<2>().0 {
            assert_eq!(
                smoke.effect.as_ref(),
                ParticleEffect::BasicSmokeParticle.identifier()
            );
            assert_eq!(
                swirl.effect.as_ref(),
                ParticleEffect::WitherBossInvulnerable.identifier()
            );
        }
    }
}
