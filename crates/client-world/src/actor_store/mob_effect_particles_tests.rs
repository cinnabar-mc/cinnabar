use std::collections::BTreeSet;

use protocol::{
    ActorEvent, ActorMetadata, ActorMetadataUpdateEvent, ActorRemoveEvent, GameModeUpdate,
    ParticleEvent, PlayerGameMode,
};

use super::*;
use crate::actor_store::{local_tests::local_feed, tests::entity_spawn};

const SPEED: u8 = 1;
const POISON: u8 = 19;
const WIDTH: f32 = 2.0;
const HEIGHT: f32 = 3.0;

/// Packs `(effect id, ambient)` entries as a server does, newest in the low bits.
fn packed(effects: &[(u8, bool)]) -> ActorMetadataValue {
    ActorMetadataValue::Long(effects.iter().fold(0_i64, |word, &(id, ambient)| {
        (word << EFFECT_BITS) | (i64::from(id) << 1) | i64::from(ambient)
    }))
}

fn visible(effects: &[(u8, bool)]) -> ActorMetadata {
    ActorMetadata {
        key: ActorDataKey::VisibleMobEffects.wire_value(),
        value: packed(effects),
    }
}

/// Spawns one `WIDTH` by `HEIGHT` actor with its feet at `[0, 64, 0]`.
fn actor(identifier: &str, effects: &[(u8, bool)]) -> ActorStore {
    let mut store = ActorStore::new(1, 0);
    let metadata = [
        ActorMetadata {
            key: ActorDataKey::Width.wire_value(),
            value: ActorMetadataValue::Float(WIDTH),
        },
        ActorMetadata {
            key: ActorDataKey::Height.wire_value(),
            value: ActorMetadataValue::Float(HEIGHT),
        },
        visible(effects),
    ];
    store.apply(1, 1, entity_spawn(7, 17, identifier, metadata.into()));
    store
}

fn mob(effects: &[(u8, bool)]) -> ActorStore {
    actor("minecraft:bee", effects)
}

fn update(store: &mut ActorStore, metadata: ActorMetadata) {
    store.apply(
        1,
        store.latest_sequence + 1,
        ActorEvent::Metadata(ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: 7,
            metadata: [metadata].into(),
            properties: [].into(),
            tick: 0,
        }),
    );
}

fn take(store: &mut ActorStore) -> Vec<SpawnParticleEffectEvent> {
    store
        .take_particle_effects()
        .into_iter()
        .map(|event| match event.event {
            ParticleEvent::Spawn(effect) => effect,
            _ => unreachable!(),
        })
        .collect()
}

fn swirls(store: &mut ActorStore, ticks: u32) -> Vec<SpawnParticleEffectEvent> {
    (0..ticks)
        .flat_map(|_| {
            store.advance_interpolation_ticks(1);
            take(store)
        })
        .collect()
}

/// Reads a swirl's opaque tint back as RGB.
fn rgb(swirl: &SpawnParticleEffectEvent) -> u32 {
    let variables = swirl.molang_variables.as_deref().unwrap();
    let [red, green, blue, alpha] = ["r", "g", "b", "a"].map(|member| {
        let key = format!("\"variable.color.{member}\":");
        let value = variables.split_once(key.as_str()).unwrap().1;
        let value: f32 = value.split([',', '}']).next().unwrap().parse().unwrap();
        (value * 255.0).round() as u8
    });
    assert_eq!(alpha, u8::MAX);
    u32::from_be_bytes([0, red, green, blue])
}

#[test]
fn ambient_and_invisible_mobs_emit_their_own_effect_less_often() {
    const TICKS: u32 = 6_000;
    for (ambient, invisible, chance) in [
        (false, false, 1.0 / 4.0),
        (true, false, 1.0 / 20.0),
        (false, true, 1.0 / 15.0),
        (true, true, 1.0 / 75.0),
    ] {
        let mut store = mob(&[(POISON, ambient)]);
        if invisible {
            update(
                &mut store,
                ActorMetadata {
                    key: ActorDataKey::Flags.wire_value(),
                    value: ActorMetadataValue::Flags(1 << ActorFlag::Invisible.wire_value()),
                },
            );
        }
        let swirls = swirls(&mut store, TICKS);
        let expected = f64::from(TICKS) * chance;
        assert!(
            (swirls.len() as f64 - expected).abs() < expected * 0.1,
            "ambient {ambient}, invisible {invisible}: {} swirls, expected about {expected}",
            swirls.len()
        );
        let effect = if ambient {
            ParticleEffect::MobspellAmbient
        } else {
            ParticleEffect::MobspellEmitter
        };
        assert!(swirls.iter().all(|swirl| {
            swirl.effect.as_ref() == effect.identifier()
                && swirl.actor_unique_id.is_none()
                && rgb(swirl) == EFFECT_SWIRLS[usize::from(POISON)].color
        }));
    }
}

#[test]
fn each_swirl_shows_one_of_up_to_eight_effects_without_blending() {
    let effects: Vec<_> = (1..=8).map(|id| (id, false)).collect();
    let shown: BTreeSet<_> = swirls(&mut mob(&effects), 1_000).iter().map(rgb).collect();
    assert_eq!(
        shown,
        BTreeSet::from_iter(EFFECT_SWIRLS[1..=8].iter().map(|swirl| swirl.color))
    );

    let mixed = swirls(&mut mob(&[(SPEED, false), (POISON, true)]), 1_000);
    let shown: BTreeSet<_> = mixed
        .iter()
        .map(|swirl| (swirl.effect.to_string(), rgb(swirl)))
        .collect();
    assert_eq!(
        shown,
        BTreeSet::from([
            (
                ParticleEffect::MobspellEmitter.identifier().to_owned(),
                EFFECT_SWIRLS[usize::from(SPEED)].color
            ),
            (
                ParticleEffect::MobspellAmbient.identifier().to_owned(),
                EFFECT_SWIRLS[usize::from(POISON)].color
            ),
        ])
    );
}

/// Effects 31 to 36 have their own particles; their neighbours keep the shared ones.
#[test]
fn omens_and_death_effects_emit_their_own_particles() {
    for (id, name) in [
        (30, "mobspell"),
        (31, "trial_omen"),
        (32, "wind_charged"),
        (33, "weaving"),
        (34, "oozing"),
        (35, "infested"),
        (36, "raid_omen"),
        (37, "mobspell"),
    ] {
        for (ambient, form) in [(false, "emitter"), (true, "ambient")] {
            let expected = format!("minecraft:{name}_{form}");
            let swirls = swirls(&mut mob(&[(id, ambient)]), 400);
            assert!(!swirls.is_empty(), "{expected}");
            for swirl in &swirls {
                assert_eq!(swirl.effect.as_ref(), expected.as_str(), "effect {id}");
                assert_eq!(rgb(swirl), EFFECT_SWIRLS[usize::from(id)].color);
            }
        }
    }
}

#[test]
fn unknown_effect_ids_use_the_empty_effect_color() {
    for id in [EFFECT_SWIRLS.len() as u8, EFFECT_ID_MASK as u8] {
        let swirls = swirls(&mut mob(&[(id, false)]), 100);
        assert!(!swirls.is_empty());
        assert!(
            swirls
                .iter()
                .all(|swirl| rgb(swirl) == EFFECT_SWIRLS[0].color)
        );
    }
}

#[test]
fn swirls_fill_the_enlarged_collision_box_from_the_feet_up() {
    let swirls = swirls(&mut mob(&[(POISON, false)]), 6_000);
    let range = |axis: usize| {
        swirls
            .iter()
            .map(|swirl| swirl.position[axis])
            .fold((f32::MAX, f32::MIN), |(min, max), value| {
                (min.min(value), max.max(value))
            })
    };
    let reach = WIDTH * SPREAD * 0.5;
    for (min, max) in [range(0), range(2)] {
        assert!(-reach <= min && min < -WIDTH * 0.5, "{min}");
        assert!(WIDTH * 0.5 < max && max <= reach, "{max}");
    }
    let (bottom, top) = range(1);
    assert!((64.0..64.1).contains(&bottom), "{bottom}");
    assert!(
        64.0 + HEIGHT < top && top <= 64.0 + HEIGHT * SPREAD,
        "{top}"
    );
}

/// The lid lengthens only one side of the box, but swirls spread by it on both.
#[test]
fn a_sideways_open_shulker_spreads_swirls_by_its_longer_side() {
    for (face, lid_axis) in [(2, 2), (4, 0)] {
        let mut store = actor("minecraft:shulker", &[(POISON, false)]);
        for (key, value) in [
            (ActorDataKey::AttachFace, ActorMetadataValue::Byte(face)),
            (ActorDataKey::PeekID, ActorMetadataValue::Int(100)),
        ] {
            update(
                &mut store,
                ActorMetadata {
                    key: key.wire_value(),
                    value,
                },
            );
        }
        // Lets the lid open fully first.
        swirls(&mut store, 20);
        let open = swirls(&mut store, 2_000);
        for axis in [0, 2] {
            let reach = open
                .iter()
                .map(|swirl| swirl.position[axis].abs())
                .fold(0.0, f32::max);
            assert!(
                (1.0..=SPREAD).contains(&reach),
                "lid axis {lid_axis}, axis {axis}: {reach}"
            );
        }
    }
}

#[test]
fn the_local_player_emits_in_first_person_and_spectators_never_do() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(7);
    let mut feed = local_feed(5.0, 0.0);
    feed.first_person = true;
    store.sync_local_player(7, 17, &feed);
    update(&mut store, visible(&[(POISON, false)]));
    let own = swirls(&mut store, 200);
    assert!(!own.is_empty());
    assert!(
        own.iter()
            .all(|swirl| (swirl.position[0] - 5.0).abs() < 1.0 && swirl.position[1] >= 64.0)
    );

    store.actors.get_mut(&7).unwrap().player_game_mode =
        Some(GameModeUpdate::Explicit(PlayerGameMode::Spectator));
    assert!(swirls(&mut store, 200).is_empty());
}

#[test]
fn swirls_stop_when_effects_clear_and_when_the_actor_leaves() {
    let mut store = mob(&[(POISON, false)]);
    for stopped in [
        packed(&[]),
        // Only the native 64-bit value type carries effects.
        ActorMetadataValue::Int(i32::from(POISON) << 1),
    ] {
        update(&mut store, visible(&[(POISON, false)]));
        assert!(!swirls(&mut store, 200).is_empty());
        update(
            &mut store,
            ActorMetadata {
                key: ActorDataKey::VisibleMobEffects.wire_value(),
                value: stopped,
            },
        );
        assert!(swirls(&mut store, 200).is_empty());
    }

    update(&mut store, visible(&[(POISON, false)]));
    store.apply(
        1,
        store.latest_sequence + 1,
        ActorEvent::Remove(ActorRemoveEvent {
            dimension: 0,
            unique_id: 17,
        }),
    );
    assert!(store.effect_members.mob_effects.is_empty());
    assert!(swirls(&mut store, 200).is_empty());
}

#[test]
fn actors_that_are_not_mobs_ignore_the_effect_word() {
    for identifier in ["minecraft:boat", "minecraft:arrow", "minecraft:item"] {
        let mut store = actor(identifier, &[(POISON, false)]);
        assert!(swirls(&mut store, 200).is_empty(), "{identifier}");
    }
    for identifier in ["minecraft:armor_stand", "minecraft:zombie", "test:custom"] {
        let mut store = actor(identifier, &[(POISON, false)]);
        assert!(!swirls(&mut store, 200).is_empty(), "{identifier}");
    }
}

#[test]
fn frame_batching_preserves_swirls() {
    let mut per_tick = mob(&[(SPEED, false), (POISON, false)]);
    let mut per_frame = mob(&[(SPEED, false), (POISON, false)]);
    let expected = swirls(&mut per_tick, 40);
    assert!(!expected.is_empty());
    per_frame.advance_interpolation_frame(40);
    assert_eq!(take(&mut per_frame), expected);
}
