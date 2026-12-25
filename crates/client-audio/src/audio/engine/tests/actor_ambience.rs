//! End-to-end actor sound scheduling up to the request queue, without samples or a device.

use super::*;
use crate::{
    audio::systems::{IngestState, UiSoundCue, ingest_audio_events},
    audio_ingress::SequencedAudioEvent,
    observations::WorldObservation,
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
use simulation_clock::TICKS_PER_SECOND as SECOND;

const POSITION: [f32; 3] = [1.0, 2.0, 3.0];
const MOB: &str = "example:mob";

type Ingest<'w, 's> = (
    MessageReader<'w, 's, SequencedAudioEvent>,
    MessageReader<'w, 's, UiSoundCue>,
    ResMut<'w, AudioEngine>,
    Local<'s, IngestState>,
);

/// An empty file index suffices because these tests stop before the audio pump.
fn engine_without_samples() -> AudioEngine {
    let definitions = [
        definition("fixture.call", "neutral"),
        definition("fixture.excluded", "music"),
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
                "defaults": {"events": {"ambient": "fixture.call", "muted": "fixture.call"}},
                "entities": {(MOB): {"events": {
                    "ambient": "fixture.say",
                    "chatter": {"sound": "fixture.call", "volume": 0.5, "pitch": 1.25},
                    "muted": "",
                    "excluded": "fixture.excluded",
                    "interface": "fixture.ui",
                    "other": "fixture.call"
                }}}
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

/// Fix the interval at one second and override the default event.
fn fixed(event: &str) -> Vec<ActorMetadata> {
    vec![
        ActorMetadata {
            key: ActorDataKey::AmbientSoundInterval.wire_value(),
            value: ActorMetadataValue::Float(1.0),
        },
        ActorMetadata {
            key: ActorDataKey::AmbientSoundIntervalRange.wire_value(),
            value: ActorMetadataValue::Float(0.0),
        },
        ActorMetadata {
            key: ActorDataKey::AmbientSoundEventName.wire_value(),
            value: ActorMetadataValue::String(event.into()),
        },
    ]
}

struct Session {
    stream: WorldStream,
    world: World,
    state: SystemState<Ingest<'static, 'static>>,
    sequence: u64,
}

impl Session {
    /// Bind a live world with one remote actor to the same ingress state across frames.
    fn new(metadata: Vec<ActorMetadata>) -> Self {
        Self::with_entity(MOB, metadata)
    }

    /// Spawn an actor with or without an entity-specific sound route.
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
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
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

    /// Queue a server level event to be admitted on the next frame.
    fn packet(&mut self, event: &str, id: i64, position: [f32; 3]) {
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
                    actor_unique_id: id,
                    position,
                    data: -1,
                    is_baby: false,
                    is_global: false,
                    fire_at_position: None,
                }),
            });
    }

    /// Advance the real actor clock and simulate the mixer's elapsed seconds without pumping.
    fn advance(&mut self, ticks: u32) -> Vec<SoundRequest> {
        self.stream.advance_actor_interpolation_ticks(ticks);
        self.world.resource_mut::<AudioEngine>().clock += f64::from(ticks) / f64::from(SECOND);
        let (events, cues, engine, state) = self.state.get_mut(&mut self.world).unwrap();
        ingest_audio_events(
            events,
            cues,
            WorldObservation {
                stream: Some(&self.stream),
            },
            None,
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

#[test]
fn actor_ambience_waits_at_least_the_fractional_minimum() {
    let mut metadata = fixed("chatter");
    metadata[0].value = ActorMetadataValue::Float(1.5 / SECOND as f32);
    let mut session = Session::new(metadata);
    assert!(session.advance(1).is_empty());
    assert_eq!(session.advance(1).len(), 1);
}

#[test]
fn actor_ambience_uses_the_default_route_and_delay_bounds_without_metadata() {
    let mut session = Session::new(Vec::new());
    assert!(session.advance(8 * SECOND - 1).is_empty());
    let cues = session.advance(16 * SECOND + 1);
    assert_eq!(cues.len(), 1);
    assert_eq!(&*cues[0].name, "fixture.say");
}

#[test]
fn actor_ambience_requires_a_specific_route_when_the_component_is_absent() {
    let mut inferred = Session::with_entity("example:other", Vec::new());
    assert!(inferred.advance(24 * SECOND).is_empty());
    let mut interval = fixed("ambient");
    interval.retain(|field| field.key != ActorDataKey::AmbientSoundEventName.wire_value());
    let mut synced = Session::with_entity("example:other", interval);
    let cues = synced.advance(SECOND);
    assert_eq!(cues.len(), 1);
    assert_eq!(&*cues[0].name, "fixture.call");
}

#[test]
fn actor_ambience_does_not_queue_interface_sounds() {
    let mut session = Session::new(fixed("interface"));
    assert!(session.advance(SECOND).is_empty());
}

#[test]
fn actor_ambience_scales_the_pack_pitch_for_babies() {
    let mut session = Session::new(fixed("chatter"));
    session.update(vec![ActorMetadata {
        key: ActorDataKey::Flags.wire_value(),
        value: ActorMetadataValue::Flags(1 << ActorFlag::Baby.wire_value()),
    }]);
    let cues = session.advance(SECOND);
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].pitch.min, 1.875);
    assert_eq!(cues[0].pitch.max, 1.875);
    assert_eq!(cues[0].volume.min, 0.5);
}

#[test]
fn actor_ambience_honours_silence_and_changes_to_the_synced_event() {
    for event in ["muted", "missing", "excluded", ""] {
        assert!(Session::new(fixed(event)).advance(SECOND).is_empty());
    }
    let mut session = Session::new(fixed("chatter"));
    session.update(vec![ActorMetadata {
        key: ActorDataKey::Flags.wire_value(),
        value: ActorMetadataValue::Flags(1 << ActorFlag::Silent.wire_value()),
    }]);
    assert!(session.advance(SECOND).is_empty());
    let mut metadata = fixed("ambient");
    metadata.push(ActorMetadata {
        key: ActorDataKey::Flags.wire_value(),
        value: ActorMetadataValue::Flags(0),
    });
    session.update(metadata);
    assert!(session.advance(1).is_empty());
    let cues = session.advance(SECOND);
    assert_eq!(cues.len(), 1);
    assert_eq!(&*cues[0].name, "fixture.say");
}

#[test]
fn actor_ambience_pairs_a_named_or_anonymous_copy_in_either_order() {
    for id in [17, -1] {
        for packet_first in [true, false] {
            let mut session = Session::new(fixed("chatter"));
            if packet_first {
                session.packet("chatter", id, POSITION);
                assert_eq!(session.advance(SECOND - 1).len(), 1);
                assert!(session.advance(1).is_empty());
            } else {
                assert_eq!(session.advance(SECOND).len(), 1);
                session.packet("chatter", id, POSITION);
                assert!(session.advance(1).is_empty());
            }
            session.packet("chatter", id, POSITION);
            assert_eq!(session.advance(0).len(), 1, "a genuine repeat");
        }
    }
}

#[test]
fn actor_ambience_does_not_suppress_a_neighbor_or_an_unrelated_event() {
    let mut session = Session::new(fixed("chatter"));
    assert_eq!(session.advance(SECOND).len(), 1);
    session.packet("chatter", -1, [1.5, 2.0, 3.0]);
    session.packet("chatter", 18, POSITION);
    session.packet("other", -1, POSITION);
    assert_eq!(session.advance(1).len(), 3);
    session.packet("chatter", -1, POSITION);
    assert_eq!(
        session.advance(SECOND / 2).len(),
        1,
        "outside the echo window"
    );
}

#[test]
fn actor_ambience_keeps_the_last_actors_pending_echo_until_expiry() {
    for (delay, expected) in [(1, 0), (SECOND / 2, 1)] {
        let mut session = Session::new(fixed("chatter"));
        assert_eq!(session.advance(SECOND).len(), 1);
        session.apply(ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 17,
        }));
        assert!(session.advance(1).is_empty());
        session.packet("chatter", 17, POSITION);
        assert_eq!(session.advance(delay).len(), expected);
    }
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

#[test]
fn actor_ambience_only_resets_the_timer_for_a_changed_interval_or_event() {
    let mut session = Session::new(fixed("chatter"));
    session.update(fixed("chatter"));
    assert!(session.advance(SECOND - 1).is_empty());
    assert_eq!(session.advance(1).len(), 1);
    session.update(fixed("ambient"));
    assert!(session.advance(SECOND).is_empty());
    let cues = session.advance(SECOND);
    assert_eq!(cues.len(), 1);
    assert_eq!(&*cues[0].name, "fixture.say");
}

#[test]
fn actor_ambience_rejects_invalid_intervals_instead_of_repeating_every_tick() {
    for (key, seconds) in [
        (ActorDataKey::AmbientSoundInterval, 0.0),
        (ActorDataKey::AmbientSoundIntervalRange, -1.0),
        (ActorDataKey::AmbientSoundIntervalRange, f32::NAN),
    ] {
        let mut metadata = fixed("chatter");
        metadata
            .iter_mut()
            .find(|field| field.key == key.wire_value())
            .unwrap()
            .value = ActorMetadataValue::Float(seconds);
        assert!(Session::new(metadata).advance(SECOND).is_empty());
    }
}
