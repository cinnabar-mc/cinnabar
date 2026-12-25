use client_world::COMMITTED_AUDIO_CAPACITY;
use {super::*, client_world::ingestion::WorldStreamError};

fn audio_stream() -> WorldStream {
    WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    })
}
fn play() -> WorldEvent {
    WorldEvent::Audio(protocol::AudioEvent::Play(protocol::PlayAudioEvent {
        name: Arc::from("ambient.underwater.loop"),
        position: [0; 3],
        volume: 1.0,
        pitch: 1.0,
        loop_count: -1,
        server_sound_handle: None,
    }))
}
fn dimension(value: i32) -> WorldEvent {
    WorldEvent::ChangeDimension(ChangeDimensionEvent {
        dimension: value,
        position: [0.0; 3],
        ..Default::default()
    })
}

#[test]
fn audio_origin_epochs_are_captured_at_commit_not_final_drain() {
    let mut stream = audio_stream();
    for (sequence, event) in [
        (1, play()),
        (2, dimension(1)),
        (3, play()),
        (4, dimension(0)),
        (5, play()),
    ] {
        stream.submit(sequence, event).unwrap();
    }
    let rows = stream.take_committed_audio();
    assert_eq!(
        rows.iter()
            .map(|row| (row.sequence, row.dimension, row.dimension_epoch))
            .collect::<Vec<_>>(),
        vec![(1, 0, 0), (3, 1, 2), (5, 0, 4)]
    );
    assert!(stream.take_committed_audio().is_empty());
}

#[test]
fn audio_admission_refusal_preserves_existing_order_and_named_stop() {
    let mut stream = audio_stream();
    for sequence in 1..COMMITTED_AUDIO_CAPACITY as u64 {
        stream.submit(sequence, play()).unwrap();
    }
    let stop = WorldEvent::Audio(protocol::AudioEvent::Stop(protocol::StopAudioEvent {
        name: Arc::from("ambient.underwater.loop"),
        stop_all_sounds: false,
        stop_music_legacy: false,
    }));
    stream
        .submit(COMMITTED_AUDIO_CAPACITY as u64, stop)
        .unwrap();
    assert!(matches!(
        stream.submit(COMMITTED_AUDIO_CAPACITY as u64 + 1, play()),
        Err(WorldStreamError::AdmissionFull { .. })
    ));
    let rows = stream.take_committed_audio();
    assert_eq!(rows.len(), COMMITTED_AUDIO_CAPACITY);
    assert!(matches!(
        &rows.last().unwrap().event,
        protocol::AudioEvent::Stop(_)
    ));
    assert_eq!(
        rows.last().unwrap().sequence,
        COMMITTED_AUDIO_CAPACITY as u64
    );
}
