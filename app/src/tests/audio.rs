use std::sync::Arc;

use bevy::{
    ecs::schedule::{InternedSystemSet, NodeId},
    prelude::{App, IntoSystemSet, SystemSet, Update},
};
use client_audio::audio_ingress::drain_committed_audio;
use protocol::{AudioEvent, PlayAudioEvent};

use super::*;
use crate::{
    app::{configure_client_production_frame_systems, session::configure_finish_system},
    audio::{drain_actor_audio, ingest_audio_events},
    game_frame::configure_client_frame_schedule,
    local_player::publish_local_player_frame,
    runtime::world::{publication::drive_world_stream, reconcile_world_stream_before_physics},
    session::{drive_session, follow_server_transfer, recover_session_failure},
};

fn audio_event(name: &str) -> WorldEvent {
    WorldEvent::Audio(AudioEvent::Play(PlayAudioEvent {
        name: Arc::from(name),
        position: [4, -5, 6],
        volume: 1.5,
        pitch: -2.0,
        loop_count: 17,
        server_sound_handle: Some(91),
    }))
}

#[test]
fn app_audio_seam_drains_each_committed_event_once_in_the_same_call() {
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0, 64.0, 0.0],
        world_spawn_position: [0, 64, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream.submit(1, audio_event("first")).unwrap();
    stream.submit(2, audio_event("second")).unwrap();

    let mut forwarded = Vec::new();
    drain_committed_audio(&mut stream, |event| forwarded.push(event));
    assert_eq!(forwarded.len(), 2);
    assert_eq!((forwarded[0].sequence, forwarded[1].sequence), (1, 2));
    assert!(
        forwarded
            .iter()
            .all(|event| event.origin_stream_session_id == stream.authority().actor_session_id())
    );
    assert_eq!(stream.stats().committed_audio_events, 0);

    drain_committed_audio(&mut stream, |event| forwarded.push(event));
    assert_eq!(
        forwarded.len(),
        2,
        "drained audio must not accumulate in the app"
    );
}

/// Sounds start after every writer of this frame's events and every change of stream; an event
/// read earlier would play a frame late or in the wrong session.
#[test]
fn production_sounds_follow_their_event_writers_and_every_stream_change() {
    let mut app = App::new();
    configure_client_frame_schedule(&mut app);
    configure_client_production_frame_systems(&mut app);
    configure_finish_system(&mut app);
    let schedules = app.world().resource::<bevy::ecs::schedule::Schedules>();
    let graph = schedules
        .get(Update)
        .expect("production Update schedule")
        .graph();
    // Bevy stores a fn-to-fn `.after(target)` as an edge from the target's set-level node to the
    // dependent's system node, and `.before(target)` as the reverse.
    let set_node = |set: InternedSystemSet, label: &str| {
        NodeId::Set(
            graph
                .system_sets
                .get_key(set)
                .unwrap_or_else(|| panic!("missing {label}")),
        )
    };
    let ingest = system_node(graph, ingest_audio_events, "ingest_audio_events");
    let stream_changes = [
        (
            IntoSystemSet::into_system_set(reconcile_world_stream_before_physics).intern(),
            "world-stream reconciliation",
        ),
        (
            IntoSystemSet::into_system_set(drive_session).intern(),
            "menu disconnect",
        ),
        (
            IntoSystemSet::into_system_set(follow_server_transfer).intern(),
            "server transfer",
        ),
        (
            IntoSystemSet::into_system_set(recover_session_failure).intern(),
            "failure recovery",
        ),
    ];
    let sources = [
        (
            IntoSystemSet::into_system_set(drive_world_stream).intern(),
            "committed event writes",
        ),
        (
            IntoSystemSet::into_system_set(publish_local_player_frame).intern(),
            "the published player frame",
        ),
    ];
    for (set, label) in stream_changes.into_iter().chain(sources) {
        assert!(
            graph
                .dependency()
                .graph()
                .contains_edge(set_node(set, label), ingest),
            "sounds must run after {label}"
        );
    }
    assert!(
        graph.dependency().graph().contains_edge(
            system_node(graph, drain_actor_audio, "drain_actor_audio"),
            set_node(
                IntoSystemSet::into_system_set(ingest_audio_events).intern(),
                "ingest_audio_events",
            ),
        ),
        "sounds must run after actor-synchronized event writes"
    );
    #[cfg(feature = "acceptance")]
    {
        let recorder = system_node(
            graph,
            crate::acceptance::audio_wire::observe_audio_wire,
            "observe_audio_wire",
        );
        for (set, label) in stream_changes {
            assert!(
                graph
                    .dependency()
                    .graph()
                    .contains_edge(set_node(set, label), recorder),
                "the audio wire recorder must run after {label}"
            );
        }
    }
}

fn system_node<M>(
    graph: &bevy::ecs::schedule::ScheduleGraph,
    system: impl IntoSystemSet<M>,
    label: &str,
) -> NodeId {
    let key = graph
        .system_sets
        .get_key(system.into_system_set().intern())
        .unwrap_or_else(|| panic!("missing {label}"));
    let parent = NodeId::Set(key);
    graph
        .systems
        .iter()
        .find_map(|(key, _, _)| {
            let child = NodeId::System(key);
            graph
                .hierarchy()
                .graph()
                .contains_edge(parent, child)
                .then_some(child)
        })
        .unwrap_or_else(|| panic!("missing {label}"))
}
