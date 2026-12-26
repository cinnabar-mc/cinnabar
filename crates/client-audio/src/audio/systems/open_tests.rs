//! Controlled device readiness through the real frame pump.

use super::super::engine::MAX_VOICES;
use super::*;
use bevy::ecs::system::SystemState;
use bevy::prelude::World;

/// Runs the audio frame against the world's engine, settings and optional device.
fn frame(world: &mut World) {
    let mut state = SystemState::<(
        Res<Time>,
        Res<AudioSettings>,
        ResMut<AudioEngine>,
        Option<NonSendMut<AudioDevice>>,
    )>::new(world);
    let (time, settings, engine, device) = state.get_mut(world).expect("audio frame resources");
    pump_audio(
        time,
        super::super::engine::Listener {
            position: [0.0; 3],
            right: [1.0, 0.0, 0.0],
        },
        settings,
        engine,
        device,
    );
    state.apply(world);
}

/// Builds a frame fixture with decoded sounds and the supplied output.
fn audio_world(device: AudioDevice) -> World {
    let mut world = World::new();
    world.insert_resource(Time::<()>::default());
    world.insert_resource(AudioSettings::default());
    world.insert_resource(super::super::engine::tests::engine(&[
        ("first", "ui"),
        ("ambience", "ambient"),
        ("disc", "record"),
    ]));
    world.insert_non_send(device);
    world
}

#[test]
fn capture_restart_ignores_retained_recording_voices() {
    let (device, _idle_mixer) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    for _ in 0..MAX_VOICES {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first"));
    }
    frame(&mut world);
    world.resource_mut::<AudioEngine>().stop_all();
    let mut previous = world.non_send_mut::<AudioDevice>().start_capture();
    for _ in 0..MAX_VOICES {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first"));
    }
    frame(&mut world);
    assert_eq!(
        world.resource::<AudioEngine>().stats.started,
        (2 * MAX_VOICES) as u64
    );
    {
        let mut engine = world.resource_mut::<AudioEngine>();
        engine.stop_all();
        engine.enqueue(SoundRequest::new("first"));
    }
    world.non_send_mut::<AudioDevice>().stop_capture();
    let mut current = world.non_send_mut::<AudioDevice>().start_capture();
    frame(&mut world);
    assert!(current.by_ref().take(64).any(|sample| sample > 0.0));
    assert_eq!(previous.next(), None);
}

#[test]
fn retained_capture_can_drain_and_then_stop_after_the_next_pump() {
    for restart in [false, true] {
        let (device, _idle_mixer) = AudioDevice::memory_mixer();
        let mut world = audio_world(device);
        let mut previous = world.non_send_mut::<AudioDevice>().start_capture();
        let mut request = SoundRequest::new("first");
        request.looping = true;
        world.resource_mut::<AudioEngine>().enqueue(request);
        frame(&mut world);

        let mut current = if restart {
            Some(world.non_send_mut::<AudioDevice>().start_capture())
        } else {
            world.non_send_mut::<AudioDevice>().stop_capture();
            None
        };
        for _ in 0..MAX_VOICES {
            world
                .resource_mut::<AudioEngine>()
                .enqueue(SoundRequest::new("first"));
        }
        frame(&mut world);
        assert_eq!(world.resource::<AudioEngine>().stats.voice_limit, 0);
        if let Some(mixer) = &mut current {
            assert!(mixer.next().is_some_and(|sample| sample > 0.0));
        }
        for _ in 0..crate::named_audio::CAPTURE_CHANNELS {
            assert!(previous.next().is_some_and(|sample| sample > 0.0));
        }

        world.resource_mut::<AudioEngine>().stop_all();
        assert_eq!(previous.next(), None);
    }
}

#[test]
fn capture_restarts_a_managed_loop_evicted_from_idle_hardware() {
    use super::super::engine::LoopSpec;

    let (device, _idle_mixer) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    world
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::from_secs(1));
    {
        let mut engine = world.resource_mut::<AudioEngine>();
        engine.set_loop(
            "weather",
            Some(LoopSpec {
                name: "ambience".into(),
                volume: 1.0,
            }),
        );
        for _ in 1..MAX_VOICES {
            engine.enqueue(SoundRequest::new("first"));
        }
    }
    frame(&mut world);
    assert_eq!(
        world.resource::<AudioEngine>().stats.started,
        MAX_VOICES as u64
    );

    let mut mixer = world.non_send_mut::<AudioDevice>().start_capture();
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first"));
    frame(&mut world);
    let sample_limit = super::super::OUTPUT_RATE as usize;
    assert!((1..sample_limit).contains(&mixer.by_ref().take(sample_limit).count()));
    frame(&mut world);
    assert!((0..64).any(|_| mixer.next().is_some_and(|sample| sample > 0.0)));
}

#[test]
fn capture_eviction_releases_the_record_and_category_before_the_hardware_pulls() {
    use assets::audio_category::AudioCategory;

    let (device, _idle_mixer) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    let cell = [1, 2, 3];
    {
        let mut engine = world.resource_mut::<AudioEngine>();
        let mut record = SoundRequest::new("disc");
        record.jukebox = Some(cell);
        engine.enqueue(record);
        for _ in 1..MAX_VOICES {
            engine.enqueue(SoundRequest::new("first"));
        }
    }
    frame(&mut world);
    let engine = world.resource::<AudioEngine>();
    assert!(engine.is_jukebox_active(cell));
    assert!(engine.is_playing_category(AudioCategory::Records));

    let mut mixer = world.non_send_mut::<AudioDevice>().start_capture();
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first"));
    frame(&mut world);
    assert!(mixer.next().is_some_and(|sample| sample > 0.0));
    let engine = world.resource::<AudioEngine>();
    assert!(!engine.is_jukebox_active(cell));
    assert!(!engine.is_playing_category(AudioCategory::Records));
}

#[test]
fn capture_keeps_waiting_hardware_voices_on_hardware() {
    let (device, mut hardware) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    for _ in 0..MAX_VOICES {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("ambience"));
    }
    frame(&mut world);
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first"));
    frame(&mut world);
    assert_eq!(
        world.resource::<AudioEngine>().stats.started,
        (MAX_VOICES + 1) as u64
    );

    let mut capture = world.non_send_mut::<AudioDevice>().start_capture();
    frame(&mut world);
    assert_eq!(capture.next(), None);

    world.resource_mut::<AudioEngine>().stop_named("ambience");
    for _ in 0..crate::named_audio::CAPTURE_CHANNELS {
        assert_eq!(hardware.next(), None);
    }
    frame(&mut world);
    assert!(hardware.next().is_some_and(|sample| sample > 0.0));
    assert_eq!(capture.next(), None);
}

#[test]
fn capture_stop_keeps_priority_replacements_out_of_a_full_hardware_queue() {
    let (device, mut hardware) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    for _ in 0..MAX_VOICES {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first").scaled(0.25, 1.0));
    }
    frame(&mut world);
    world.resource_mut::<AudioEngine>().stop_all();
    let mut capture = world.non_send_mut::<AudioDevice>().start_capture();
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first"));
    frame(&mut world);
    let full_gain_sample = capture.next().expect("a recorded sample");
    assert!(full_gain_sample > 0.0);
    world.non_send_mut::<AudioDevice>().stop_capture();

    for gain in [0.5, 0.75, 1.0] {
        for _ in 0..MAX_VOICES {
            world
                .resource_mut::<AudioEngine>()
                .enqueue(SoundRequest::new("first").scaled(gain, 1.0));
        }
        frame(&mut world);
    }
    for _ in 0..crate::named_audio::CAPTURE_CHANNELS {
        assert_eq!(hardware.next(), None);
    }
    frame(&mut world);
    assert_eq!(hardware.next(), Some(MAX_VOICES as f32 * full_gain_sample));
}

#[test]
fn direct_pumps_after_capture_stop_use_the_hardware_budget() {
    let (device, mut hardware) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    {
        let mut engine = world.resource_mut::<AudioEngine>();
        for _ in 0..MAX_VOICES {
            engine.enqueue(SoundRequest::new("first"));
        }
    }
    frame(&mut world);
    world.resource_mut::<AudioEngine>().stop_all();
    let mut capture = world.non_send_mut::<AudioDevice>().start_capture();
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first"));
    frame(&mut world);
    assert!(capture.next().is_some_and(|sample| sample > 0.0));
    world.non_send_mut::<AudioDevice>().stop_capture();

    let settings = AudioSettings::default();
    let mut engine = world.resource_mut::<AudioEngine>();
    engine.enqueue(SoundRequest::new("first"));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    engine.enqueue(SoundRequest::new("first"));
    assert!(
        engine
            .pump_filtered(None, 0.0, &settings, |_| Some(vec![true]))
            .is_empty()
    );
    assert_eq!(engine.stats.voice_limit, 2);

    let mut retained = Vec::new();
    for _ in 0..2 {
        let mut capture = world.non_send_mut::<AudioDevice>().start_capture();
        let mut engine = world.resource_mut::<AudioEngine>();
        for _ in 0..MAX_VOICES {
            engine.enqueue(SoundRequest::new("first"));
        }
        let sources = engine.pump(None, 0.0, &settings);
        assert_eq!(sources.len(), MAX_VOICES);
        let mut device = world.non_send_mut::<AudioDevice>();
        for source in sources {
            assert!(device.play_source(source));
        }
        assert!(capture.next().is_some_and(|sample| sample > 0.0));
        device.stop_capture();
        retained.push(capture);
    }
    assert!(retained.iter_mut().all(|mixer| mixer.next().is_some()));
    assert_eq!(hardware.next(), None);
}

#[test]
fn direct_playback_after_capture_stop_cannot_overfill_hardware() {
    let (device, mut hardware) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    {
        let mut engine = world.resource_mut::<AudioEngine>();
        for _ in 0..MAX_VOICES {
            engine.enqueue(SoundRequest::new("ambience"));
        }
    }
    frame(&mut world);
    let _capture = world.non_send_mut::<AudioDevice>().start_capture();
    frame(&mut world);
    world.non_send_mut::<AudioDevice>().stop_capture();

    let settings = AudioSettings::default();
    let mut engine = world.resource_mut::<AudioEngine>();
    engine.enqueue(SoundRequest::new("first"));
    let source = engine.pump(None, 0.0, &settings).pop().unwrap();
    assert!(world.non_send_mut::<AudioDevice>().play_source(source));
    let raw = rodio::source::Zero::<f32>::new(
        crate::named_audio::CAPTURE_CHANNELS,
        super::super::OUTPUT_RATE,
    );
    assert!(!world.non_send_mut::<AudioDevice>().play_source(raw));
    world.resource_mut::<AudioEngine>().stop_named("ambience");
    assert!(hardware.next().is_some_and(|sample| sample > 0.0));

    world.resource_mut::<AudioEngine>().stop_all();
    assert!(hardware.by_ref().take(64).count() < 64);
    let mut engine = world.resource_mut::<AudioEngine>();
    engine.enqueue(SoundRequest::new("first"));
    let source = engine.pump(None, 0.0, &settings).pop().unwrap();
    assert!(world.non_send_mut::<AudioDevice>().play_source(source));
    assert!(
        (0..crate::named_audio::CAPTURE_CHANNELS)
            .any(|_| hardware.next().is_some_and(|sample| sample > 0.0))
    );
}

#[test]
fn repeated_headless_captures_receive_new_plays_of_the_same_sound() {
    let (device, _idle_mixer) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    for _ in 0..MAX_VOICES {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first"));
    }
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.voice_limit, 0);
    for _ in 0..2 {
        world.resource_mut::<AudioEngine>().stop_all();
        let mut mixer = world.non_send_mut::<AudioDevice>().start_capture();
        for _ in 0..crate::named_audio::CAPTURE_CHANNELS {
            assert_eq!(mixer.next(), None);
        }
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first"));
        frame(&mut world);
        assert_eq!(world.resource::<AudioEngine>().stats.voice_limit, 0);
        assert!(mixer.by_ref().take(64).any(|sample| sample > 0.0));
        world.non_send_mut::<AudioDevice>().stop_capture();
    }
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first"));
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.voice_limit, 1);
}

#[test]
fn capture_respects_live_hardware_slots_and_voice_priority() {
    let (device, _idle_mixer) = AudioDevice::memory_mixer();
    let mut world = audio_world(device);
    for _ in 0..MAX_VOICES {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first").scaled(0.5, 1.0));
    }
    frame(&mut world);
    let mut mixer = world.non_send_mut::<AudioDevice>().start_capture();
    for gain in [0.5, 1.0, 0.5] {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first").scaled(gain, 1.0));
    }
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.voice_limit, 2);
    let mut reference = super::super::engine::tests::engine(&[("first", "ui")]);
    reference.enqueue(SoundRequest::new("first"));
    let expected = reference.pump(None, 0.0, &AudioSettings::default())[0]
        .next()
        .unwrap();
    assert!(expected > 0.0);
    assert_eq!(mixer.next(), Some(expected));
    world.non_send_mut::<AudioDevice>().stop_capture();
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first").scaled(0.5, 1.0));
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.voice_limit, 3);
}

#[test]
fn opening_frames_retain_sources_until_a_transport_is_ready() {
    let (device, release, owner) = AudioDevice::delayed_open();
    let mut world = audio_world(device);
    let (ready, mut reference_mixer) = AudioDevice::memory_mixer();
    let mut reference = audio_world(ready);
    for count in 1..=4 {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first"));
        frame(&mut world);
        reference
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first"));
        frame(&mut reference);
        assert_eq!(world.resource::<AudioEngine>().stats.started, count);
        assert_eq!(world.resource::<AudioEngine>().stats.backend_failed, 0);
    }
    let mut mixer = world.non_send_mut::<AudioDevice>().start_capture();
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.started, 4);
    let expected: Vec<_> = reference_mixer.by_ref().take(64).collect();
    let actual: Vec<_> = mixer.by_ref().take(expected.len()).collect();
    assert!(actual.iter().any(|sample| *sample > 0.0));
    assert_eq!(actual, expected, "opening must not consume or drop samples");
    frame(&mut world);
    assert_eq!(
        world.resource::<AudioEngine>().stats.started,
        4,
        "submit once"
    );
    assert_eq!(
        mixer.take(64).collect::<Vec<_>>(),
        reference_mixer.take(64).collect::<Vec<_>>(),
        "pending sources must be submitted once"
    );
    drop(release);
    owner.join().unwrap();
}

#[test]
fn stops_and_session_resets_cancel_staged_sources() {
    let (device, release, owner) = AudioDevice::delayed_open();
    let mut world = audio_world(device);
    for reset in [false, true] {
        world
            .resource_mut::<AudioEngine>()
            .enqueue(SoundRequest::new("first"));
        frame(&mut world);
        let mut engine = world.resource_mut::<AudioEngine>();
        if reset {
            engine.stop_all();
        } else {
            engine.stop_named("first");
        }
    }
    let mut mixer = world.non_send_mut::<AudioDevice>().start_capture();
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.started, 2);
    assert_eq!(mixer.next(), None);
    drop(release);
    owner.join().unwrap();
}

#[test]
fn a_failed_open_retires_staged_sources_without_retrying_them() {
    let (device, release, owner) = AudioDevice::delayed_open();
    let mut world = audio_world(device);
    world
        .resource_mut::<AudioEngine>()
        .enqueue(SoundRequest::new("first"));
    frame(&mut world);
    drop(release);
    owner.join().unwrap();
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.started, 1);
    assert_eq!(world.resource::<AudioEngine>().stats.backend_failed, 1);
    frame(&mut world);
    assert_eq!(world.resource::<AudioEngine>().stats.backend_failed, 1);
}
