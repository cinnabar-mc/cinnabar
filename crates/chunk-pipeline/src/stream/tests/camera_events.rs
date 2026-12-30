use super::*;

fn camera_stream() -> WorldStream {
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

fn shake(intensity: f32) -> WorldEvent {
    WorldEvent::Camera(protocol::CameraEvent::Shake(protocol::CameraShakeEvent {
        intensity,
        duration_seconds: 2.0,
        shake_type: protocol::CameraShakeType::Positional,
        action: protocol::CameraShakeAction::Add,
    }))
}

#[test]
fn committed_camera_events_preserve_packet_fifo_across_interleaved_families() {
    let mut stream = camera_stream();
    stream.submit(1, shake(0.25)).expect("admit camera shake");
    stream
        .submit(2, WorldEvent::SetTime(SetTimeEvent { time: 7 }))
        .expect("admit set time");
    stream
        .submit(
            3,
            WorldEvent::Camera(protocol::CameraEvent::Switch(protocol::CameraSwitchEvent {
                camera_unique_id: -3,
                target_player_unique_id: -4,
            })),
        )
        .expect("admit legacy switch");

    let audio = stream.take_committed_audio();
    let camera = stream.take_committed_camera();
    assert_eq!(camera.len(), 2);
    assert_eq!(camera[0].sequence, 1);
    assert_eq!(
        camera[0].event,
        protocol::CameraEvent::Shake(protocol::CameraShakeEvent {
            intensity: 0.25,
            duration_seconds: 2.0,
            shake_type: protocol::CameraShakeType::Positional,
            action: protocol::CameraShakeAction::Add,
        })
    );
    assert_eq!(camera[1].sequence, 3);
    assert_eq!(
        camera[1].event,
        protocol::CameraEvent::Switch(protocol::CameraSwitchEvent {
            camera_unique_id: -3,
            target_player_unique_id: -4,
        })
    );
    // The interleaved SetTime committed through its own channel untouched.
    assert_eq!(stream.take_committed_controls().len(), 1);
    drop(audio);
}

#[test]
fn take_committed_camera_drains_so_a_second_call_is_empty() {
    let mut stream = camera_stream();
    stream.submit(1, shake(0.5)).expect("admit camera shake");
    assert_eq!(stream.take_committed_camera().len(), 1);
    assert!(stream.take_committed_camera().is_empty());
}

#[test]
fn committed_camera_events_count_toward_retained_commit_accounting() {
    let mut stream = camera_stream();
    for sequence in 1..=4 {
        stream.submit(sequence, shake(0.5)).expect("admit camera");
    }
    let stats = stream.stats();
    assert_eq!(stats.committed_camera_events, 4);
}

/// Camera and cooldown queues apply independent backpressure despite sharing ordering lanes.
#[test]
fn full_camera_and_cooldown_queues_leave_controls_and_audio_available() {
    let mut stream = camera_stream();
    let cooldown = WorldEvent::ItemCooldown(protocol::ItemCooldownEvent {
        category: "test".into(),
        ticks: 1,
    });
    let capacity = protocol::WORLD_EVENT_CAPACITY as u64;
    for sequence in 1..=capacity {
        stream.submit(sequence, shake(0.5)).unwrap();
    }
    assert!(!stream.can_admit(&shake(0.5)));
    for sequence in capacity + 1..=capacity * 2 {
        stream.submit(sequence, cooldown.clone()).unwrap();
    }
    assert!(!stream.can_admit(&cooldown));
    stream
        .submit(capacity * 2 + 1, WorldEvent::NetworkStackLatency(9))
        .unwrap();
    let audio = WorldEvent::Audio(protocol::AudioEvent::Stop(protocol::StopAudioEvent {
        name: "test".into(),
        stop_all_sounds: true,
        stop_music_legacy: false,
    }));
    stream.submit(capacity * 2 + 2, audio).unwrap();
    assert_eq!(stream.take_committed_controls().len(), 1);
    assert_eq!(stream.take_committed_audio().len(), 1);
    assert_eq!(stream.take_committed_camera().len() as u64, capacity);
    assert!(stream.can_admit(&shake(0.5)));
    assert!(!stream.can_admit(&cooldown));
    assert!(stream.pop_item_cooldown(u64::MAX).is_some());
    assert!(stream.can_admit(&cooldown));
}
