//! End-to-end actor sound scheduling up to the request queue, without samples or a device.

use super::*;
use crate::{
    audio::systems::{IngestState, UiSoundCue, ingest_audio_events},
    audio_ingress::SequencedAudioEvent,
    observations::{CollisionLookup, WorldObservation},
};
use bevy::{
    ecs::{message::Messages, system::SystemState},
    prelude::{Local, MessageReader, ResMut, World},
};
use chunk_pipeline::WorldStream;
use protocol::{
    ActorEvent, ActorKind, ActorMetadata, ActorMetadataValue, ActorSpawnEvent, WorldEvent,
};
use protocol_ids::{ActorDataKey, ActorFlag};
use serde_json::json;
use sim::{BlockPhysicsFlags, CollisionRegistry, SurfaceResponse};
use simulation_clock::TICKS_PER_SECOND as SECOND;

const POSITION: [f32; 3] = [1.0, 2.0, 3.0];
/// Cells holding the feet and the breathing point of a default-sized actor at [`POSITION`].
const FEET_CELL: [i32; 3] = [1, 2, 3];
const HEAD_CELL: [i32; 3] = [1, 3, 3];
const AIR: u32 = 0;
const WATER: u32 = 1;
/// Its pack entry names no water, air or baby call.
const MOB: &str = "example:mob";
/// Its pack entry names a call for every situation.
const CHATTY: &str = "example:chatty";

type Ingest<'w, 's> = (
    MessageReader<'w, 's, SequencedAudioEvent>,
    MessageReader<'w, 's, UiSoundCue>,
    ResMut<'w, AudioEngine>,
    Local<'s, IngestState>,
);

/// Air and water with no block identifiers, so no block sound can stand in for an actor's.
struct Fluids(CollisionRegistry);

impl Fluids {
    fn new() -> Self {
        let mut registry = CollisionRegistry::new();
        registry.register(AIR, []).unwrap();
        registry
            .register_physics(
                WATER,
                [],
                0.6,
                1.0,
                1.0,
                0.875,
                BlockPhysicsFlags::WATER,
                SurfaceResponse::None,
            )
            .unwrap();
        Self(registry)
    }
}

impl CollisionLookup for Fluids {
    fn registry(&self, _: assets::NetworkIdMode) -> &CollisionRegistry {
        &self.0
    }

    fn block_identifier(&self, _: assets::NetworkIdMode, _: u32) -> Option<&str> {
        None
    }
}

/// An empty file index suffices because these tests stop before the audio pump.
fn engine_without_samples() -> AudioEngine {
    let definitions = [
        definition("fixture.call", "neutral"),
        definition("fixture.music", "music"),
        definition("fixture.say", "hostile"),
        definition("fixture.ui", "ui"),
    ];
    let catalog = RuntimeAudioCatalog::decode(
        &assets::encode_audio_catalog([0; 32], [0; 32], &definitions).unwrap(),
    )
    .unwrap();
    let bytes = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &[]).unwrap();
    let index = SoundBankIndex::decode_prefix(&bytes).unwrap();
    let tables = SoundEventTables::from_json(
        &json!({
            "entity_sounds": {
                "defaults": {"events": {"muted": "fixture.call"}},
                "entities": {
                    (MOB): {"events": {
                        "ambient": {"sound": "fixture.say", "volume": 0.75, "pitch": 1.25},
                        "chatter": {"sound": "fixture.call", "volume": 0.5, "pitch": 1.25},
                        "muted": "",
                        "tune": "fixture.music",
                        "interface": "fixture.ui"
                    }},
                    (CHATTY): {"events": {
                        "ambient": "fixture.say",
                        "ambient.baby": "fixture.baby",
                        "ambient.in.air": "fixture.air",
                        "ambient.in.water": {"sound": "fixture.water", "volume": 0.5},
                        "chatter": "fixture.call"
                    }}
                }
            },
            "individual_event_sounds": {"events": {"missing": "fixture.say"}}
        }),
        &json!({}),
    );
    AudioEngine::new(Some(SoundBank::from_parts(
        index,
        tables,
        Some(Arc::new(catalog)),
    )))
}

fn field(key: ActorDataKey, value: ActorMetadataValue) -> ActorMetadata {
    ActorMetadata {
        key: key.wire_value(),
        value,
    }
}

/// Actor data for one call of `event` per second, with no random extra delay.
fn fixed(event: &str) -> Vec<ActorMetadata> {
    timed(1.0, 0.0, event)
}

fn timed(seconds: f32, range: f32, event: &str) -> Vec<ActorMetadata> {
    vec![
        field(
            ActorDataKey::AmbientSoundInterval,
            ActorMetadataValue::Float(seconds),
        ),
        field(
            ActorDataKey::AmbientSoundIntervalRange,
            ActorMetadataValue::Float(range),
        ),
        field(
            ActorDataKey::AmbientSoundEventName,
            ActorMetadataValue::String(event.into()),
        ),
    ]
}

/// Actor data replacing the primary flag word with `set`.
fn flags(set: &[ActorFlag]) -> Vec<ActorMetadata> {
    let word = set
        .iter()
        .fold(0_u64, |word, flag| word | (1 << flag.wire_value()));
    vec![field(ActorDataKey::Flags, ActorMetadataValue::Flags(word))]
}

struct Session {
    stream: WorldStream,
    collisions: Fluids,
    world: World,
    state: SystemState<Ingest<'static, 'static>>,
    sequence: u64,
}

impl Session {
    /// Bind a live world with one remote actor to the same ingress state across frames.
    fn new(metadata: Vec<ActorMetadata>) -> Self {
        Self::with_entity(MOB, metadata)
    }

    /// Spawn an actor whose identifier selects the pack entry under test.
    fn with_entity(identifier: &str, metadata: Vec<ActorMetadata>) -> Self {
        let mut world = World::new();
        world.init_resource::<Messages<SequencedAudioEvent>>();
        world.init_resource::<Messages<UiSoundCue>>();
        world.insert_resource(engine_without_samples());
        let state = SystemState::new(&mut world);
        let mut stream = WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: AIR,
            block_network_ids_are_hashes: false,
        });
        stream
            .submit(
                1,
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: 17,
                    runtime_id: 7,
                    kind: ActorKind::Entity {
                        identifier: identifier.into(),
                    },
                    position: POSITION,
                    velocity: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    head_yaw: 0.0,
                    body_yaw: 0.0,
                    held_item: Default::default(),
                    metadata: metadata.into(),
                    attributes: Arc::from([]),
                    properties: Arc::from([]),
                    links: Arc::from([]),
                })),
            )
            .unwrap();
        let mut session = Self {
            stream,
            collisions: Fluids::new(),
            world,
            state,
            sequence: 1,
        };
        assert!(session.advance(0).is_empty(), "no cue at spawn");
        session
    }

    /// Commit a lifecycle change in the current session.
    fn apply(&mut self, event: ActorEvent) {
        self.sequence += 1;
        self.stream
            .submit(self.sequence, WorldEvent::Actor(event))
            .unwrap();
    }

    /// Submit new actor data without replacing the current lifetime.
    fn update(&mut self, metadata: Vec<ActorMetadata>) {
        self.apply(ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: 7,
            metadata: metadata.into(),
            properties: Arc::from([]),
            tick: self.sequence + 1,
        }));
    }

    /// Report whether the actor stands on the ground, leaving its pose alone.
    fn set_on_ground(&mut self, on_ground: bool) {
        self.apply(ActorEvent::Move(protocol::ActorMoveEvent {
            dimension: 0,
            runtime_id: 7,
            position: [None; 3],
            position_origin: protocol::ActorPositionOrigin::Feet,
            pitch: None,
            yaw: None,
            head_yaw: None,
            on_ground: Some(on_ground),
            teleported: false,
            force_local_move: false,
            player_mode: None,
            source_tick: None,
            interpolation: Default::default(),
        }));
        assert_eq!(
            self.stream.authority().actor(7).unwrap().on_ground,
            Some(on_ground)
        );
    }

    /// Load the actor's chunk with one cell of water.
    fn flood(&mut self, cell: [i32; 3]) {
        // No block sections: one biome palette, repeated for the rest of the column.
        let sections = protocol::vanilla_dimension_range(0)
            .unwrap()
            .sub_chunk_count;
        let mut payload = vec![1, 2];
        payload.extend(std::iter::repeat_n(0xff, sections - 1));
        payload.push(0);
        for event in [
            WorldEvent::LevelChunk(protocol::LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: protocol::LevelChunkMode::LimitedRequests { highest: 0 },
                payload,
            }),
            WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                dimension: 0,
                position: cell,
                layer: 0,
                network_id: WATER,
            }]),
        ] {
            self.sequence += 1;
            self.stream.submit(self.sequence, event).unwrap();
        }
        let sequence = self.sequence;
        test_time::eventually("resident water cell", || {
            self.stream.poll(POSITION, 0);
            self.stream.committed_sequence() >= sequence
        });
    }

    /// Queue a server level event from the actor to be admitted on the next frame.
    fn packet(&mut self, event: &str) {
        self.sequence += 1;
        self.world
            .resource_mut::<Messages<SequencedAudioEvent>>()
            .write(SequencedAudioEvent {
                origin_stream_session_id: self.stream.authority().actor_session_id(),
                sequence: self.sequence,
                dimension: self.stream.current_dimension(),
                dimension_epoch: self.stream.form_dimension_epoch(),
                client_generated: false,
                actor_synchronization: None,
                event: protocol::AudioEvent::Level(protocol::LevelAudioEvent {
                    sound_event: event.into(),
                    actor_identifier: MOB.into(),
                    actor_unique_id: 17,
                    position: POSITION,
                    data: -1,
                    is_baby: false,
                    is_global: false,
                    fire_at_position: None,
                }),
            });
    }

    /// Advance the real actor clock and drain the calls it queued, without pumping the mixer.
    fn advance(&mut self, ticks: u32) -> Vec<SoundRequest> {
        self.stream.advance_actor_interpolation_ticks(ticks);
        let (events, cues, engine, state) = self.state.get_mut(&mut self.world).unwrap();
        ingest_audio_events(
            events,
            cues,
            WorldObservation {
                stream: Some(&self.stream),
            },
            Some(&self.collisions),
            engine,
            state,
        );
        std::mem::take(&mut self.world.resource_mut::<AudioEngine>().queue)
            .into_iter()
            .filter(|request| request.name.starts_with("fixture."))
            .collect()
    }
}

#[test]
fn actor_ambience_uses_the_pack_route_after_the_synced_interval() {
    let mut session = Session::new(fixed("chatter"));
    assert!(session.advance(SECOND - 1).is_empty());
    let cues = session.advance(1);
    assert_eq!(cues.len(), 1);
    assert_eq!(&*cues[0].name, "fixture.call");
    assert_eq!(cues[0].position, Some(POSITION));
    assert_eq!(cues[0].volume.min, 0.5);
    assert_eq!(cues[0].pitch.max, 1.25);
    assert!(session.advance(0).is_empty());
    assert_eq!(session.advance(4 * SECOND).len(), 1);
    assert!(session.advance(1).is_empty());
}

/// A pack route alone is no sign that the server gave the actor an ambient timer.
#[test]
fn actor_ambience_is_silent_without_ambient_metadata() {
    let mut session = Session::with_entity(CHATTY, flags(&[]));
    assert!(session.advance(60 * SECOND).is_empty());
    session.update(fixed("ambient"));
    assert!(session.advance(1).is_empty(), "the timer starts here");
    assert!(session.advance(SECOND - 1).is_empty());
    assert_eq!(session.advance(1).len(), 1);
}

/// Each key alone starts a timer; the others keep the defaults every actor starts with.
#[test]
fn actor_ambience_starts_from_any_one_ambient_key() {
    for (index, delays, expected) in [
        (0, SECOND..=17 * SECOND, "fixture.say"),
        (1, 8 * SECOND..=8 * SECOND, "fixture.say"),
        (2, 8 * SECOND..=24 * SECOND, "fixture.call"),
    ] {
        let mut session = Session::new(vec![fixed("chatter").swap_remove(index)]);
        let (delay, cue) = (1..=24 * SECOND)
            .find_map(|tick| Some((tick, session.advance(1).pop()?)))
            .unwrap();
        assert!(delays.contains(&delay), "key {index}: {delay}");
        assert_eq!(&*cue.name, expected);
    }
}

/// Bad or tiny intervals call once a second instead of every tick or never.
#[test]
fn actor_ambience_never_repeats_within_twenty_ticks() {
    for (seconds, range) in [
        (0.0, 0.0),
        (-5.0, 0.0),
        (0.5, 0.0),
        (f32::NAN, 0.0),
        (f32::INFINITY, 0.0),
        (1.0, -1.0),
        (1.0, f32::NAN),
    ] {
        let mut session = Session::new(timed(seconds, range, "chatter"));
        for _ in 0..3 {
            assert!(session.advance(SECOND - 1).is_empty(), "{seconds} {range}");
            assert_eq!(session.advance(1).len(), 1, "{seconds} {range}");
        }
    }
}

/// Fractions of a tick are dropped from the minimum and the range separately.
#[test]
fn actor_ambience_truncates_the_interval_and_range_to_ticks() {
    let tick = 1.0 / SECOND as f32;
    let mut session = Session::new(timed(1.0 + 1.75 * tick, 0.75 * tick, "chatter"));
    assert!(session.advance(SECOND).is_empty());
    assert_eq!(session.advance(1).len(), 1);
}

/// The random extra delay spans the whole range, both ends included.
#[test]
fn actor_ambience_delays_cover_the_range() {
    let mut session = Session::new(timed(1.0, 2.0 / SECOND as f32, "chatter"));
    let mut delays = std::collections::BTreeSet::new();
    let mut waited = 0;
    for _ in 0..200 * SECOND {
        waited += 1;
        if !session.advance(1).is_empty() {
            delays.insert(waited);
            waited = 0;
        }
    }
    assert_eq!(
        delays.into_iter().collect::<Vec<_>>(),
        [SECOND, SECOND + 1, SECOND + 2]
    );
}

/// A frozen lobby NPC stays quiet, then finishes the delay it had left.
#[test]
fn actor_ambience_pauses_without_resetting_while_ai_is_off() {
    let mut session = Session::new(fixed("chatter"));
    assert!(session.advance(SECOND - 1).is_empty());
    session.update(flags(&[ActorFlag::NoAI]));
    for _ in 0..3 {
        assert!(session.advance(10 * SECOND).is_empty());
    }
    session.update(flags(&[]));
    assert!(session.advance(0).is_empty());
    assert_eq!(session.advance(1).len(), 1);
}

/// Water around the head comes before the air and baby calls; water at the feet does not count.
#[test]
fn actor_ambience_uses_the_water_call_with_the_head_under_water() {
    for (cell, expected) in [(FEET_CELL, "fixture.air"), (HEAD_CELL, "fixture.water")] {
        let mut session = Session::with_entity(CHATTY, fixed("ambient"));
        session.flood(cell);
        session.set_on_ground(false);
        session.update(flags(&[ActorFlag::Baby]));
        let cues = session.advance(SECOND);
        assert_eq!(cues.len(), 1);
        assert_eq!(&*cues[0].name, expected);
    }
}

/// A pack with no water call plays the ordinary one, quietly, whatever event the server named.
#[test]
fn actor_ambience_quiets_the_ordinary_call_under_water() {
    let mut session = Session::new(fixed("chatter"));
    session.flood(HEAD_CELL);
    let cues = session.advance(SECOND);
    assert_eq!(cues.len(), 1);
    assert_eq!(&*cues[0].name, "fixture.say");
    assert_eq!((cues[0].volume.min, cues[0].volume.max), (0.2, 0.2));
    assert_eq!(cues[0].pitch.min, 1.25);
}

#[test]
fn actor_ambience_uses_the_air_call_or_the_ordinary_one_off_the_ground() {
    for (identifier, expected, volume) in [(CHATTY, "fixture.air", 1.0), (MOB, "fixture.say", 0.75)]
    {
        let mut session = Session::with_entity(identifier, fixed("chatter"));
        session.set_on_ground(false);
        let cues = session.advance(SECOND);
        assert_eq!(cues.len(), 1);
        assert_eq!(&*cues[0].name, expected);
        assert_eq!(cues[0].volume.min, volume);
        session.set_on_ground(true);
        assert_eq!(&*session.advance(SECOND)[0].name, "fixture.call");
    }
}

/// Only the default event has a baby form, and a pack without one leaves the baby silent.
#[test]
fn actor_ambience_uses_the_baby_call_for_the_default_event() {
    for (identifier, event, expected) in [
        (CHATTY, "ambient", Some("fixture.baby")),
        (CHATTY, "", Some("fixture.baby")),
        (CHATTY, "chatter", Some("fixture.call")),
        (MOB, "ambient", None),
    ] {
        let mut session = Session::with_entity(identifier, fixed(event));
        session.update(flags(&[ActorFlag::Baby]));
        let cues = session.advance(SECOND);
        assert_eq!(cues.first().map(|cue| &*cue.name), expected, "{event}");
    }
}

#[test]
fn actor_ambience_scales_the_pack_pitch_for_babies() {
    let mut session = Session::new(fixed("chatter"));
    session.update(flags(&[ActorFlag::Baby]));
    let cues = session.advance(SECOND);
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].pitch.min, 1.875);
    assert_eq!(cues[0].pitch.max, 1.875);
    assert_eq!(cues[0].volume.min, 0.5);
}

/// The pack's category never mutes a call.
#[test]
fn actor_ambience_plays_calls_of_any_category() {
    for (event, expected) in [("tune", "fixture.music"), ("interface", "fixture.ui")] {
        let cues = Session::new(fixed(event)).advance(SECOND);
        assert_eq!(cues.len(), 1);
        assert_eq!(&*cues[0].name, expected);
    }
}

#[test]
fn actor_ambience_honours_muted_and_missing_routes() {
    for event in ["muted", "missing", ""] {
        assert!(Session::new(fixed(event)).advance(SECOND).is_empty());
    }
}

/// Silence mutes calls while their timer keeps running.
#[test]
fn actor_ambience_keeps_time_while_silent() {
    let mut session = Session::new(fixed("chatter"));
    session.update(flags(&[ActorFlag::Silent]));
    assert!(session.advance(SECOND).is_empty());
    assert!(session.advance(SECOND - 1).is_empty());
    session.update(flags(&[]));
    assert_eq!(session.advance(1).len(), 1);
}

/// The server's own copy of an event is a separate sound, on the same frame or the next.
#[test]
fn actor_ambience_does_not_suppress_server_sounds() {
    let mut session = Session::new(fixed("chatter"));
    session.packet("chatter");
    assert_eq!(session.advance(SECOND).len(), 2);
    session.packet("chatter");
    assert_eq!(session.advance(1).len(), 1);
}

#[test]
fn actor_ambience_drops_dead_and_removed_actors_before_the_deadline() {
    for event in [
        ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 17,
        }),
        ActorEvent::Status(protocol::ActorStatusEvent {
            runtime_id: 7,
            kind: protocol::ActorStatusKind::Death,
            data: 0,
        }),
    ] {
        let mut session = Session::new(fixed("chatter"));
        assert!(session.advance(SECOND - 1).is_empty());
        session.apply(event);
        assert!(session.advance(1).is_empty());
    }
}

/// New timing counts from its arrival; other actor data leaves the countdown alone.
#[test]
fn actor_ambience_restarts_the_timer_for_a_changed_interval_or_event() {
    let mut session = Session::new(fixed("chatter"));
    assert!(session.advance(SECOND - 1).is_empty());
    session.update(flags(&[]));
    assert_eq!(session.advance(1).len(), 1);
    assert!(session.advance(SECOND - 1).is_empty());
    session.update(fixed("ambient"));
    assert!(session.advance(1).is_empty(), "the timer restarts here");
    assert!(session.advance(SECOND - 1).is_empty());
    let cues = session.advance(1);
    assert_eq!(cues.len(), 1);
    assert_eq!(&*cues[0].name, "fixture.say");
}
