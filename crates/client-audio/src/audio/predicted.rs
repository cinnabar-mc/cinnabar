//! Client-predicted sounds tied to local interaction: block hit/break, eating and drinking,
//! the player's own attacks, actor hurt/death status events, and dropped-item pickup.

use std::sync::Arc;

use bevy::prelude::{Local, Message, MessageReader, MessageWriter, Res, ResMut, Time};
use client_world::{ActorStatusNotice, ConsumeStep, WorldAuthority};
use protocol::{ActorKind, ActorStatusKind};
use sim::PaletteWorld;

use super::{
    echo::{EchoOrigin, EchoSubject},
    engine::{AudioEngine, SoundRequest},
    systems::{ACTOR_ECHO_SECONDS, BLOCK_ECHO_SECONDS, block_lookup, identifier_ref},
};

const PLAYER: &str = assets::facts::VanillaEntity::Player.identifier();
/// Height fraction of an actor's box standing in for its head attach point.
const HEAD_HEIGHT_FRACTION: f32 = 0.9;
/// Seconds between block hit sounds while mining (vanilla 200 ms).
const HIT_INTERVAL: f32 = 0.2;

/// One bite of the local player's food, in step with its eating sound; particles scatter the
/// item's crumbs from it.
#[derive(Debug, Clone, PartialEq, Eq, Message)]
pub struct LocalEatingCue {
    pub identifier: Arc<str>,
    pub metadata: u32,
}

/// A local block interaction the audio runtime should voice before the server confirms it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Message)]
pub enum LocalBlockCue {
    /// A locally completed destroy; preserve its id before prediction replaces it with air.
    Break {
        position: [i32; 3],
        block_runtime_id: i32,
    },
}

/// The local player's attack sound, voiced on the frame the attack is sent. Servers send
/// it only to other players, so no server copy is expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Message)]
pub struct LocalAttackCue {
    /// The player's level sound event, such as `attack.strong`.
    pub event: &'static str,
}

#[derive(Debug, Default)]
pub struct MiningAudio {
    target: Option<([i32; 3], Option<String>, Option<String>)>,
    hit_timer: f32,
}

/// A predicted block sound with the material captured before the world changes.
struct BlockSoundCue {
    event: &'static str,
    identifier: Option<String>,
    component_material: Option<String>,
    cell: [i32; 3],
}

fn center(cell: [i32; 3]) -> [f32; 3] {
    cell.map(|axis| axis as f32 + 0.5)
}

/// Selects the sound event from the same admitted consumption fact as first-person animation.
pub fn consume_event(consumption: assets::item_use::ItemConsumption) -> Option<&'static str> {
    match consumption {
        assets::item_use::ItemConsumption::Eat => Some("eat"),
        assets::item_use::ItemConsumption::Drink => Some("drink"),
        assets::item_use::ItemConsumption::Honey => Some("drink.honey"),
        assets::item_use::ItemConsumption::Unresolved | assets::item_use::ItemConsumption::None => {
            None
        }
    }
}

/// Whether the admitted use scatters food crumbs through local eating cues.
pub fn predicts_bites(consumption: assets::item_use::ItemConsumption) -> bool {
    matches!(
        actor_animation::consumables::consume_animation(consumption),
        Some(actor_animation::consumables::ConsumeAnimation::Eat)
    )
}

/// Voices mining hits and the predicted break of the mined block. Placement has no local sound:
/// vanilla's client-side `LevelSoundManager::broadcastSoundEvent` returns early, so only the
/// server's `place` event voices it.
#[allow(clippy::too_many_arguments)]
pub fn drive_block_cues(
    mut cues: MessageReader<LocalBlockCue>,
    time: Res<Time>,
    world: crate::observations::WorldObservation<'_>,
    collisions: Option<&dyn crate::observations::CollisionLookup>,
    survival: Option<&dyn crate::observations::MiningObservation>,
    mut engine: ResMut<AudioEngine>,
    mut mining: Local<MiningAudio>,
) {
    let (Some(stream), Some(collisions)) = (world.stream.as_ref(), collisions) else {
        cues.clear();
        *mining = MiningAudio::default();
        return;
    };
    if !engine.has_bank() {
        cues.clear();
        return;
    }
    let mode = stream.network_id_mode();
    let lookup = block_lookup(Some(collisions), mode);
    let palette = PaletteWorld::new(
        stream.collision_store(),
        collisions.registry(mode),
        stream.current_dimension(),
        Default::default(),
    );
    let mut requests = Vec::new();
    for cue in cues.read() {
        let LocalBlockCue::Break {
            position,
            block_runtime_id,
        } = *cue;
        let event = "break";
        let runtime_id = block_runtime_id as u32;
        requests.push(BlockSoundCue {
            event,
            identifier: lookup(runtime_id),
            component_material: collisions
                .block_sound_material(mode, runtime_id)
                .map(str::to_owned),
            cell: position,
        });
    }
    let target = survival
        .and_then(|survival| survival.destroying_target())
        .map(|(cell, _face)| cell);
    let previous = mining.target.as_ref().map(|(cell, _, _)| *cell);
    if target != previous {
        mining.hit_timer = 0.0;
        mining.target = target.map(|cell| {
            let runtime_id = palette.primary_runtime_id(cell).ok();
            let identifier = identifier_ref(&palette, collisions, mode, cell).map(str::to_owned);
            let component_material = runtime_id
                .and_then(|runtime_id| collisions.block_sound_material(mode, runtime_id))
                .map(str::to_owned);
            (cell, identifier, component_material)
        });
    }
    if let Some(cell) = mining.target.as_ref().map(|(cell, _, _)| *cell) {
        mining.hit_timer -= time.delta_secs();
        if mining.hit_timer <= 0.0 {
            mining.hit_timer = HIT_INTERVAL;
            let (identifier, component_material) = mining
                .target
                .as_ref()
                .map(|(_, identifier, component_material)| {
                    (identifier.clone(), component_material.clone())
                })
                .unwrap_or_default();
            requests.push(BlockSoundCue {
                event: "hit",
                identifier,
                component_material,
                cell,
            });
        }
    }
    let built: Vec<(&'static str, [i32; 3], SoundRequest)> = {
        let Some(bank) = engine.bank() else { return };
        let tables = bank.tables();
        requests
            .into_iter()
            .filter_map(
                |BlockSoundCue {
                     event,
                     identifier,
                     component_material,
                     cell,
                 }| {
                    let identifier = identifier?;
                    let material = tables
                        .material_of_with_component(&identifier, component_material.as_deref());
                    let route = tables.block(material, event)?;
                    let request = SoundRequest::new(route.sound)
                        .with_ranges(route.volume, route.pitch)
                        .at(center(cell));
                    Some((event, cell, request))
                },
            )
            .collect()
    };
    for (event, cell, request) in built {
        if event == "hit"
            || engine.admit_echo(
                EchoOrigin::Client,
                event,
                EchoSubject::Cell(cell),
                BLOCK_ECHO_SECONDS,
            )
        {
            engine.enqueue(request);
        }
    }
}

/// Voices the local player's due eating or drinking step at `eye`; each bite of food is also an
/// `eating` cue.
pub fn drive_consume_audio(
    step: Option<ConsumeStep>,
    world: crate::observations::WorldObservation<'_>,
    eye: bevy::prelude::Vec3,
    mut engine: ResMut<AudioEngine>,
    mut eating: MessageWriter<LocalEatingCue>,
) {
    let Some((step, stream)) = step.zip(world.stream) else {
        return;
    };
    let authority = stream.authority();
    if let Some(cue) = eating_cue(authority, step) {
        eating.write(cue);
    }
    let consumption = authority.item_use_profile(step.network_id).consumption;
    let requests = engine.bank().map_or_else(Vec::new, |bank| {
        consume_requests(bank.tables(), consumption, step.finishes, eye.into())
    });
    for request in requests {
        engine.enqueue(request);
    }
}

/// The step's crumbs, for food only.
fn eating_cue(authority: &WorldAuthority, step: ConsumeStep) -> Option<LocalEatingCue> {
    if !predicts_bites(authority.item_use_profile(step.network_id).consumption) {
        return None;
    }
    Some(LocalEatingCue {
        identifier: authority.item_identifier(step.network_id)?,
        metadata: step.metadata,
    })
}

/// The step's sound, then the burp of food it finishes.
fn consume_requests(
    tables: &assets::SoundEventTables,
    consumption: assets::item_use::ItemConsumption,
    finishes: bool,
    position: [f32; 3],
) -> Vec<SoundRequest> {
    let Some(event) = consume_event(consumption) else {
        return Vec::new();
    };
    let burp = (finishes && predicts_bites(consumption))
        .then(|| tables.individual("burp").cloned())
        .flatten();
    tables
        .entity(PLAYER, event, None)
        .into_iter()
        .chain(burp)
        .map(|route| {
            SoundRequest::new(route.sound)
                .with_ranges(route.volume, route.pitch)
                .at(position)
        })
        .collect()
}

/// Voices the local player's attack cues at `position`, unless the player is silent.
pub fn drive_attack_cues(
    mut cues: MessageReader<LocalAttackCue>,
    world: crate::observations::WorldObservation<'_>,
    position: bevy::prelude::Vec3,
    mut engine: ResMut<AudioEngine>,
) {
    use actor_animation::AnimatedActor;
    let silent = world.stream.as_ref().is_none_or(|stream| {
        stream
            .authority()
            .actor(stream.local_player_runtime_id())
            .is_some_and(|actor| actor.flag(protocol_ids::ActorFlag::Silent.wire_value()))
    });
    let requests: Vec<SoundRequest> = match engine.bank() {
        Some(bank) if !silent => cues
            .read()
            .filter_map(|cue| attack_request(bank.tables(), *cue, position.into()))
            .collect(),
        _ => {
            cues.clear();
            return;
        }
    };
    for request in requests {
        engine.enqueue(request);
    }
}

/// The player's sound for an attack cue at `position`.
fn attack_request(
    tables: &assets::SoundEventTables,
    cue: LocalAttackCue,
    position: [f32; 3],
) -> Option<SoundRequest> {
    let route = tables.entity(PLAYER, cue.event, None)?;
    Some(
        SoundRequest::new(route.sound)
            .with_ranges(route.volume, route.pitch)
            .at(position),
    )
}

/// Hurt or death sound of `identifier` for a status `notice`, from the actor's head.
fn status_request(
    tables: &assets::SoundEventTables,
    identifier: &str,
    class: assets::facts::entity::NativeEntityClass,
    notice: &ActorStatusNotice,
) -> Option<(&'static str, SoundRequest)> {
    let event = match notice.kind {
        ActorStatusKind::Hurt | ActorStatusKind::HurtWithoutDamage => "hurt",
        ActorStatusKind::Death
            if class == assets::facts::entity::NativeEntityClass::EnderDragon =>
        {
            return None;
        }
        ActorStatusKind::Death => "death",
        _ => return None,
    };
    let route = tables.entity(identifier, event, None)?;
    let mut head = notice.position;
    head[1] += notice.height.unwrap_or(0.0).max(0.0) * HEAD_HEIGHT_FRACTION;
    let request = SoundRequest::new(route.sound)
        .with_ranges(route.volume, route.pitch)
        .at(head);
    Some((event, request))
}

/// Splash a fishing hook plays from itself when a fish bites; a silent hook stays quiet.
fn fishing_bite_request(
    tables: &assets::SoundEventTables,
    notice: &ActorStatusNotice,
) -> Option<SoundRequest> {
    let hook = notice.fishing.as_ref()?;
    if notice.kind != ActorStatusKind::FishHookBite || hook.silent {
        return None;
    }
    let route = tables.entity(&hook.identifier, super::route::SPLASH_EVENT, None)?;
    Some(
        SoundRequest::new(route.sound)
            .with_ranges(route.volume, route.pitch)
            .at(notice.position),
    )
}

/// Voices every actor's hurt/death status and a fishing hook's bite.
pub fn drive_actor_audio(
    world: crate::observations::WorldObservation<'_>,
    inbox: Option<&mut dyn crate::observations::ParticleAudioObservation>,
    mut engine: ResMut<AudioEngine>,
) {
    let Some(stream) = world.stream.as_ref() else {
        if let Some(inbox) = inbox {
            inbox.take_status_audio();
        }
        return;
    };
    let notices = inbox
        .map(|inbox| inbox.take_status_audio())
        .unwrap_or_default();
    if !engine.has_bank() {
        return;
    }
    let local = stream.local_player_runtime_id();
    for notice in &notices {
        // Native plays the bite locally with no server copy to pair, so it bypasses the echo
        // ledger. The notice carries the hook's identifier, so a hook removed in the same batch
        // still splashes.
        if let Some(request) = engine
            .bank()
            .and_then(|bank| fishing_bite_request(bank.tables(), notice))
        {
            engine.enqueue(request);
            continue;
        }
        let (identifier, unique_id, class) = if notice.runtime_id == local {
            (
                PLAYER,
                stream.authority().local_player_unique_id(),
                assets::facts::entity::NativeEntityClass::Player,
            )
        } else {
            let Some(actor) = stream.authority().actor(notice.runtime_id) else {
                continue;
            };
            let identifier = match &actor.kind {
                ActorKind::Player { .. } => PLAYER,
                ActorKind::Entity { identifier } => identifier.as_ref(),
            };
            (identifier, actor.unique_id, actor.entity_fact.native_class)
        };
        let Some((event, request)) = engine
            .bank()
            .and_then(|bank| status_request(bank.tables(), identifier, class, notice))
        else {
            continue;
        };
        let subject = EchoSubject::Actor(unique_id);
        if engine.admit_echo(EchoOrigin::Client, event, subject, ACTOR_ECHO_SECONDS) {
            engine.enqueue(request);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resolves an original compatibility fixture before checking its consumption sound.
    fn fixture_consume_event(identifier: &str) -> Option<&'static str> {
        let profile = assets::item_use::diagnostic_profile(identifier);
        consume_event(client_world::resolve_item_use(&profile, Some(32), None).consumption)
    }

    #[test]
    fn consumables_are_classified() {
        assert_eq!(fixture_consume_event("minecraft:bread"), Some("eat"));
        assert_eq!(fixture_consume_event("minecraft:potion"), Some("drink"));
        assert_eq!(
            fixture_consume_event("minecraft:honey_bottle"),
            Some("drink.honey")
        );
        assert_eq!(
            fixture_consume_event("minecraft:experience_bottle"),
            None,
            "thrown"
        );
        assert_eq!(fixture_consume_event("minecraft:stone"), None);
    }

    #[test]
    fn only_admitted_eating_uses_predict_local_bites() {
        use assets::item_use::ItemConsumption;
        assert!(predicts_bites(ItemConsumption::Eat));
        for consumption in [
            ItemConsumption::Drink,
            ItemConsumption::Honey,
            ItemConsumption::None,
            ItemConsumption::Unresolved,
        ] {
            assert!(!predicts_bites(consumption));
        }
    }

    #[test]
    fn vanilla_food_overridden_to_drink_emits_no_crumbs() {
        use assets::item_use::ItemConsumption;
        use chunk_pipeline::WorldStream;

        for server_override in [false, true] {
            let mut stream = WorldStream::new(protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            });
            let identifier: Arc<str> = "minecraft:bread".into();
            let network_id = 15000;
            assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
                entries: Arc::from([protocol::ItemRegistryEntry {
                    identifier: Arc::clone(&identifier),
                    network_id,
                    component_based: true,
                    version: protocol::ItemRegistryVersion::DataDriven,
                    component_digest: [0; 32],
                    components: Some(Arc::new(protocol::ItemComponents {
                        use_duration_ticks: Some(32),
                        use_animation: server_override.then(|| "drink".into()),
                        ..Default::default()
                    })),
                    negotiated_max_stack_size: None,
                    canonical_empty_component_data: false,
                    item_tags: Arc::from([]),
                }]),
            }));
            let step = ConsumeStep {
                network_id,
                metadata: 0,
                finishes: false,
            };
            let consumption =
                |stream: &WorldStream| stream.authority().item_use_profile(network_id).consumption;
            if !server_override {
                assert_eq!(consumption(&stream), ItemConsumption::Eat);
                assert!(eating_cue(stream.authority(), step).is_some());
                stream.set_item_use_overlays(Arc::new(std::collections::BTreeMap::from([(
                    identifier.as_ref().into(),
                    assets::equipment::CompiledItemUseOverlay {
                        identifier: identifier.as_ref().into(),
                        consumption: Some(ItemConsumption::Drink),
                        ..Default::default()
                    },
                )])));
            }
            assert_eq!(consumption(&stream), ItemConsumption::Drink);
            assert!(eating_cue(stream.authority(), step).is_none());
        }
    }

    /// Every step sounds as its item is consumed; only food burps, on the step that finishes it.
    #[test]
    fn steps_voice_their_consumption_and_only_finished_food_burps() {
        use assets::item_use::ItemConsumption;
        let tables = assets::SoundEventTables::from_json(
            &serde_json::json!({
                "entity_sounds": {"entities": {"player": {"events": {
                    "eat": "random.eat", "drink": "random.drink",
                    "drink.honey": "random.drink_honey"}}}},
                "individual_event_sounds": {"events": {"burp": "random.burp"}}}),
            &serde_json::json!({}),
        );
        for (consumption, finishes, expected) in [
            (ItemConsumption::Eat, false, vec!["random.eat"]),
            (
                ItemConsumption::Eat,
                true,
                vec!["random.eat", "random.burp"],
            ),
            (ItemConsumption::Drink, false, vec!["random.drink"]),
            (ItemConsumption::Drink, true, vec!["random.drink"]),
            (ItemConsumption::Honey, true, vec!["random.drink_honey"]),
            (ItemConsumption::None, true, vec![]),
        ] {
            let requests = consume_requests(&tables, consumption, finishes, [1.0, 65.62, 1.0]);
            let names: Vec<_> = requests.iter().map(|request| &*request.name).collect();
            assert_eq!(names, expected, "{consumption:?}, finishes: {finishes}");
        }
    }

    // Only the local player's status was voiced; remote players and mobs stayed silent.
    #[test]
    fn remote_actor_status_voices_its_own_hurt_sound_from_the_head() {
        let tables = assets::SoundEventTables::from_json(
            &serde_json::json!({"entity_sounds": {
                "defaults": {"events": {"hurt": "game.hurt", "death": "game.death"}},
                "entities": {"zombie": {"events": {"hurt": "mob.zombie.hurt"}},
                    "armor_stand": {"events": {"hurt": ""}}}}}),
            &serde_json::json!({}),
        );
        let notice = |kind| ActorStatusNotice {
            runtime_id: 9,
            kind,
            data: 0,
            position: [1.0, 64.0, 1.0],
            height: Some(2.0),
            eating_position: [0.0; 3],
            fishing: None,
        };
        let (event, hurt) = status_request(
            &tables,
            "minecraft:zombie",
            assets::facts::entity::EntityFacts::pinned()
                .get("minecraft:zombie")
                .native_class,
            &notice(ActorStatusKind::Hurt),
        )
        .unwrap();
        assert_eq!((event, &*hurt.name), ("hurt", "mob.zombie.hurt"));
        assert_eq!(hurt.position, Some([1.0, 65.8, 1.0]));
        let (_, death) = status_request(
            &tables,
            "minecraft:zombie",
            assets::facts::entity::EntityFacts::pinned()
                .get("minecraft:zombie")
                .native_class,
            &notice(ActorStatusKind::Death),
        )
        .unwrap();
        assert_eq!(&*death.name, "game.death");
        let silent = status_request(
            &tables,
            "minecraft:armor_stand",
            assets::facts::entity::EntityFacts::pinned()
                .get("minecraft:armor_stand")
                .native_class,
            &notice(ActorStatusKind::Hurt),
        );
        assert!(silent.is_none());
    }

    #[test]
    fn a_fish_bite_splashes_from_the_hook_unless_it_is_silent() {
        let tables = assets::SoundEventTables::from_json(
            &serde_json::json!({"entity_sounds": {"entities": {"fishing_hook": {
                "volume": 0.25, "pitch": [0.6, 1.4], "events": {"splash": "random.splash"}
            }}}}),
            &serde_json::json!({}),
        );
        let hook = client_world::FishingHookPose {
            identifier: "minecraft:fishing_hook".into(),
            bottom: 62.75,
            width: 0.25,
            fish_offset: [0.0; 2],
            fish_angle: 0.0,
            silent: false,
        };
        let notice = ActorStatusNotice {
            runtime_id: 9,
            kind: ActorStatusKind::FishHookBite,
            data: 0,
            position: [4.25, 62.75, -3.5],
            height: Some(0.25),
            eating_position: [4.25, 62.75, -3.5],
            fishing: Some(hook.clone()),
        };
        // The notice alone routes the splash, so a hook removed in the same batch still sounds.
        let splash = fishing_bite_request(&tables, &notice).unwrap();
        assert_eq!(&*splash.name, "random.splash");
        assert_eq!(splash.position, Some([4.25, 62.75, -3.5]));
        assert_eq!((splash.volume.min, splash.volume.max), (0.25, 0.25));
        assert_eq!((splash.pitch.min, splash.pitch.max), (0.6, 1.4));
        for quiet in [
            ActorStatusNotice {
                fishing: Some(client_world::FishingHookPose {
                    silent: true,
                    ..hook.clone()
                }),
                ..notice.clone()
            },
            ActorStatusNotice {
                kind: ActorStatusKind::FishHookPosition,
                ..notice.clone()
            },
            ActorStatusNotice {
                fishing: None,
                ..notice.clone()
            },
        ] {
            assert!(fishing_bite_request(&tables, &quiet).is_none());
        }
    }

    #[test]
    fn dragon_death_audio_waits_for_the_server_sound_event() {
        let tables = assets::SoundEventTables::from_json(
            &serde_json::json!({"entity_sounds": {"entities": {
                "ender_dragon": {"volume": 80.0, "pitch": [0.8, 1.2], "events": {
                    "death": "mob.enderdragon.death", "hurt": "mob.enderdragon.hit"
                }}
            }}}),
            &serde_json::json!({}),
        );
        let notice = ActorStatusNotice {
            runtime_id: 9,
            kind: ActorStatusKind::Death,
            data: 0,
            position: [1.0, 64.0, 1.0],
            height: Some(4.0),
            eating_position: [0.0; 3],
            fishing: None,
        };
        assert!(
            status_request(
                &tables,
                "minecraft:ender_dragon",
                assets::facts::entity::EntityFacts::pinned()
                    .get("minecraft:ender_dragon")
                    .native_class,
                &notice
            )
            .is_none(),
            "the death status starts the visual sequence without an early voice"
        );
        let hurt = ActorStatusNotice {
            kind: ActorStatusKind::Hurt,
            ..notice
        };
        assert!(
            status_request(
                &tables,
                "minecraft:ender_dragon",
                assets::facts::entity::EntityFacts::pinned()
                    .get("minecraft:ender_dragon")
                    .native_class,
                &hurt
            )
            .is_some()
        );
        let event = protocol::LevelAudioEvent {
            sound_event: "death".into(),
            position: [1.0, 64.2, 1.0],
            data: -1,
            actor_identifier: "minecraft:ender_dragon".into(),
            is_baby: false,
            is_global: false,
            actor_unique_id: -1,
            fire_at_position: None,
        };
        let request = super::super::route::level_sound_request(&tables, &event, &|_| None)
            .expect("the explicit server event owns the death voice");
        assert_eq!(&*request.name, "mob.enderdragon.death");
        assert_eq!(request.position, Some(event.position));
        assert_eq!(
            request.volume,
            assets::FloatRange {
                min: 80.0,
                max: 80.0
            }
        );
        assert_eq!(request.pitch, assets::FloatRange { min: 0.8, max: 1.2 });
    }

    /// Vanilla spaces mining hit sounds 200 ms apart.
    #[test]
    fn mining_hits_follow_the_reference_interval() {
        assert_eq!(HIT_INTERVAL, 0.2);
    }

    #[test]
    fn cell_centers_offset_by_half_a_block() {
        assert_eq!(center([1, -2, 3]), [1.5, -1.5, 3.5]);
    }

    #[test]
    fn attack_cues_voice_the_player_attack_sound_at_the_player() {
        let tables = assets::SoundEventTables::from_json(
            &serde_json::json!({"entity_sounds": {"entities": {"player": {
                "volume": 1.0, "pitch": [0.8, 1.2], "events": {
                    "attack.critical": "game.player.attack.critical",
                    "attack.strong": "game.player.attack.strong"}}}}}),
            &serde_json::json!({}),
        );
        let request = attack_request(
            &tables,
            LocalAttackCue {
                event: "attack.critical",
            },
            [1.0, 65.62, 1.0],
        )
        .unwrap();
        assert_eq!(&*request.name, "game.player.attack.critical");
        assert_eq!(request.position, Some([1.0, 65.62, 1.0]));
        let missing = LocalAttackCue {
            event: "attack.nodamage",
        };
        assert!(attack_request(&tables, missing, [0.0; 3]).is_none());
    }
}
