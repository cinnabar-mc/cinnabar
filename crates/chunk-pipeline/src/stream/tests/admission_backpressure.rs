use super::*;

#[test]
fn undrained_ui_commits_apply_bounded_backpressure_without_panicking() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    for sequence in 1..=COMMITTED_UI_CAPACITY as u64 {
        stream
            .submit(
                sequence,
                WorldEvent::Ui(UiEvent::Hud(HudEvent::Health { health: 20 })),
            )
            .unwrap();
    }

    assert_eq!(stream.remaining_admission_capacity(), 0);
    assert!(stream.can_admit(&WorldEvent::NetworkStackLatency(1)));
    assert!(matches!(
        stream.submit(
            COMMITTED_UI_CAPACITY as u64 + 1,
            WorldEvent::Ui(UiEvent::Hud(HudEvent::Health { health: 19 })),
        ),
        Err(WorldStreamError::AdmissionFull { .. })
    ));
    assert_eq!(stream.take_committed_ui().len(), COMMITTED_UI_CAPACITY);
}

/// A blocked dimension change needs the room of a whole control batch before it can change
/// admission context.
#[test]
fn dimension_change_reserves_its_entire_control_batch() {
    let mut stream = block_entity_visual_stream();
    let count = client_world::COMMITTED_CONTROL_CAPACITY as u64 - 2;
    for sequence in 1..=count {
        stream
            .submit(sequence, WorldEvent::NetworkStackLatency(sequence))
            .unwrap();
    }
    let change = WorldEvent::ChangeDimension(ChangeDimensionEvent {
        dimension: 1,
        ..Default::default()
    });
    assert!(!stream.can_admit(&change));
    assert!(matches!(
        stream.submit(count + 1, change.clone()),
        Err(WorldStreamError::AdmissionFull { .. })
    ));
    assert_eq!(stream.lane_context().dimension, 0);
    assert_eq!(stream.take_committed_controls().len() as u64, count);
    stream.submit(count + 1, change).unwrap();
    assert_eq!(stream.lane_context().dimension, 1);
    assert_eq!(stream.take_committed_controls().len(), 1);
}

/// A held audio event reserves the last sound slot without taking a control slot.
#[test]
fn unfinished_sound_reserves_capacity_until_publication() {
    let mut stream = block_entity_visual_stream();
    let sound = WorldEvent::Audio(protocol::AudioEvent::Stop(protocol::StopAudioEvent {
        name: "burst".into(),
        stop_all_sounds: true,
        stop_music_legacy: false,
    }));
    let last = client_world::COMMITTED_AUDIO_CAPACITY as u64;
    for sequence in 1..last {
        stream.submit(sequence, sound.clone()).unwrap();
    }
    stream.submit(last + 1, sound.clone()).unwrap();
    assert!(!stream.can_admit(&sound));
    assert!(matches!(
        stream.submit(last + 2, sound.clone()),
        Err(WorldStreamError::AdmissionFull { .. })
    ));
    stream
        .submit(last, WorldEvent::NetworkStackLatency(1))
        .unwrap();
    assert_eq!(stream.committed_sequence(), last + 1);
    let audio = stream.take_committed_audio();
    assert_eq!(audio.len() as u64, last);
    assert_eq!(audio.last().unwrap().sequence, last + 1);
    assert!(stream.can_admit(&sound));
}

/// A stationary dirty storm must not grow the mesh scan history without bound.
#[test]
fn stationary_dirty_storm_keeps_the_mesh_scan_bounded_by_live_work() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream.dispatch_mesh_jobs([0.0; 3], 1);
    let keys = (0..4)
        .map(|x| SubChunkKey::new(0, x, 0, 0))
        .collect::<Vec<_>>();
    let now = Instant::now();
    for _ in 0..5_000 {
        for key in &keys {
            stream.mark_dirty_exact(*key, now);
        }
    }
    stream.dispatch_mesh_jobs([0.0; 3], 1);
    assert!(
        stream.mesh.mesh_jobs.scan.len() <= keys.len(),
        "scan retained {} entries for {} live keys",
        stream.mesh.mesh_jobs.scan.len(),
        keys.len()
    );
}

/// Evicted-but-running solves still occupy light worker slots.
#[test]
fn still_running_light_solves_hold_their_worker_slots() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let key = SubChunkKey::new(0, 0, -4, 0);
    stream
        .authority
        .update_block(
            key,
            BlockUpdate::new(0, 0, 0, 0, 99),
            protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        )
        .unwrap();
    stream.residency.resident.insert(key);
    stream.mark_light_changed_sources([key]);
    assert!(stream.lighting.in_flight_batches.is_empty());

    stream
        .lighting
        .running_jobs
        .store(MAX_IN_FLIGHT_LIGHT_JOBS, Ordering::Release);
    assert_eq!(
        stream.dispatch_light_jobs([0.0; 3], LIGHT_DISPATCH_BUDGET_PER_POLL),
        0
    );
    stream.lighting.running_jobs.store(0, Ordering::Release);
    assert!(stream.dispatch_light_jobs([0.0; 3], LIGHT_DISPATCH_BUDGET_PER_POLL) > 0);
}
