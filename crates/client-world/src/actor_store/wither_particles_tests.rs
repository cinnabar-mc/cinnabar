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
    let ActorEvent::Spawn(mut spawn) = entity_spawn(
        7,
        17,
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
    spawn.dimension = store.dimension;
    store.apply(1, 1, ActorEvent::Spawn(spawn));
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
            assert_eq!(i64::from(effect.dimension), i64::from(dimension));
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
    let [center, first, second] = super::heads(at, 0.0);
    assert_eq!(center, [0.0, 67.0, 0.0]);
    assert_eq!(first, [1.3, 66.2, 0.0]);
    assert_eq!(second, [-1.3, 66.2, 0.0]);
    let [rotated, first, second] = super::heads(at, 90.0);
    assert_eq!(rotated, center);
    assert!(first[0].abs() < 1e-6 && second[0].abs() < 1e-6);
    assert_eq!([first[2], second[2]], [1.3, -1.3]);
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
        for pair in particles.chunks_exact(2) {
            assert_eq!(
                pair[0].effect.as_ref(),
                ParticleEffect::BasicSmokeParticle.identifier()
            );
            assert_eq!(
                pair[1].effect.as_ref(),
                ParticleEffect::WitherBossInvulnerable.identifier()
            );
        }
    }
}
