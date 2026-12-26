use super::tests::engine;
use super::*;

use assets::audio_category::AudioCategory;
use rodio::Source;
#[test]
fn review_replacing_a_loop_discards_its_pending_start() {
    let mut engine = engine(&[("loop.a", "ambient"), ("loop.b", "ambient")]);
    engine.set_loop(
        "water",
        Some(LoopSpec {
            name: "loop.a".into(),
            volume: 1.0,
        }),
    );
    engine.pending.push(PendingStart {
        request: SoundRequest::new("loop.a"),
        managed: Some("water"),
        roll: [0.0; START_ROLLS],
        path: "sounds/loop.a".into(),
        category: AudioCategory::Ambient,
        patient: true,
        queued_at: 0.0,
    });
    engine.set_loop(
        "water",
        Some(LoopSpec {
            name: "loop.b".into(),
            volume: 1.0,
        }),
    );
    assert!(engine.pending.is_empty());
    let sources = engine.pump(None, 0.0, &AudioSettings::default());
    assert_eq!(sources.len(), 1);
    assert_eq!(&*engine.voices[0].name, "loop.b");
}

#[test]
fn review_completed_decode_does_not_start_an_expired_one_shot() {
    let mut engine = engine(&[("late", "player")]);
    engine.pending.push(PendingStart {
        request: SoundRequest::new("late"),
        managed: None,
        roll: [0.0; START_ROLLS],
        path: "sounds/late".into(),
        category: AudioCategory::Players,
        patient: false,
        queued_at: 0.0,
    });
    assert!(
        engine
            .pump(
                None,
                (MAX_DECODE_WAIT_SECONDS + 0.1) as f32,
                &AudioSettings::default()
            )
            .is_empty()
    );
    assert!(engine.pending.is_empty());
}

#[test]
fn cancelled_voices_do_not_mask_new_pending_playback() {
    let cell = [1, 2, 3];
    let mut engine = engine(&[("disc", "record")]);
    let mut request = SoundRequest::new("disc");
    request.jukebox = Some(cell);
    engine.enqueue(request.clone());
    assert!(engine.is_jukebox_active(cell));
    let sources = engine.pump(None, 0.0, &AudioSettings::default());
    assert_eq!(sources.len(), 1);
    assert!(engine.is_jukebox_active(cell));
    assert!(engine.is_playing_category(AudioCategory::Records));
    engine.stop_jukebox(cell);
    assert!(!engine.is_jukebox_active(cell));
    assert!(!engine.is_playing_category(AudioCategory::Records));

    engine.pending.push(PendingStart {
        request,
        managed: None,
        roll: [0.0; START_ROLLS],
        path: "sounds/disc".into(),
        category: AudioCategory::Records,
        patient: true,
        queued_at: 0.0,
    });
    assert!(engine.is_jukebox_active(cell));
    assert!(engine.is_playing_category(AudioCategory::Records));
    engine.stop_category(AudioCategory::Records);
    assert!(!engine.is_jukebox_active(cell));
    assert!(!engine.is_playing_category(AudioCategory::Records));
}

#[test]
fn stopped_or_dropped_recordings_release_their_controls() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("loop", "ui")]);
    let (mut device, _hardware) = AudioDevice::memory_mixer();
    let mut retained = Vec::new();
    let settings = AudioSettings::default();
    for _ in 0..2 * MAX_VOICES {
        retained.push(device.start_capture());
        engine.prepare_output(Some(&device));
        let mut sound = SoundRequest::new("loop");
        sound.looping = true;
        engine.enqueue(sound);
        let sources = engine.pump(None, 0.0, &settings);
        engine.submit_sources(sources, Some(&mut device));
        device.stop_capture();
        engine.stop_named("loop");
    }
    engine.prepare_output(Some(&device));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    assert!(engine.voices.is_empty());
    assert!(retained.iter_mut().all(|mixer| mixer.next().is_none()));

    let mixer = device.start_capture();
    engine.prepare_output(Some(&device));
    engine.enqueue(SoundRequest::new("loop"));
    let sources = engine.pump(None, 0.0, &settings);
    engine.submit_sources(sources, Some(&mut device));
    device.stop_capture();
    drop(mixer);
    engine.prepare_output(Some(&device));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    assert!(engine.voices.is_empty());
}

#[test]
fn retained_recordings_keep_unread_audio_and_remain_stoppable() {
    use crate::named_audio::{AudioDevice, CAPTURE_CHANNELS};

    let mut engine = engine(&[("loop", "ui"), ("current", "ui")]);
    let (mut device, _hardware) = AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    let mut retained = Vec::new();
    for _ in 0..2 * MAX_VOICES {
        retained.push(device.start_capture());
        engine.prepare_output(Some(&device));
        let mut sound = SoundRequest::new("loop");
        sound.looping = true;
        engine.enqueue(sound);
        let sources = engine.pump(None, 0.0, &settings);
        engine.submit_sources(sources, Some(&mut device));
        device.stop_capture();
    }

    let mut current = device.start_capture();
    engine.prepare_output(Some(&device));
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("current"));
    }
    let sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), MAX_VOICES);
    engine.submit_sources(sources, Some(&mut device));
    assert_eq!(engine.voices.len(), MAX_VOICES);
    for mixer in &mut retained {
        for _ in 0..CAPTURE_CHANNELS {
            assert!(mixer.next().is_some_and(|sample| sample > 0.0));
        }
    }
    engine.stop_named("loop");
    assert!(retained.iter_mut().all(|mixer| mixer.next().is_none()));
    assert!(current.next().is_some_and(|sample| sample > 0.0));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    assert_eq!(engine.voices.len(), MAX_VOICES);
}

#[test]
fn stopping_a_recording_does_not_cancel_other_cells_or_later_captures() {
    use crate::named_audio::{AudioDevice, CAPTURE_CHANNELS};

    let mut engine = engine(&[("disc", "record")]);
    let (mut device, _hardware) = AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    let mut capture = |engine: &mut AudioEngine, cell| {
        let mixer = device.start_capture();
        engine.prepare_output(Some(&device));
        let mut sound = SoundRequest::new("disc");
        sound.looping = true;
        sound.jukebox = Some(cell);
        engine.enqueue(sound);
        let sources = engine.pump(None, 0.0, &settings);
        assert_eq!(sources.len(), 1);
        engine.submit_sources(sources, Some(&mut device));
        device.stop_capture();
        assert!(engine.pump(None, 0.0, &settings).is_empty());
        assert!(engine.voices.is_empty());
        mixer
    };
    let mut first = capture(&mut engine, [1, 2, 3]);
    let mut other = capture(&mut engine, [2, 2, 3]);
    engine.stop_jukebox([1, 2, 3]);
    let mut replacement = capture(&mut engine, [1, 2, 3]);
    assert!(first.next().is_none());
    for _ in 0..CAPTURE_CHANNELS {
        assert!(replacement.next().is_some_and(|s| s > 0.0));
        assert!(other.next().is_some_and(|s| s > 0.0));
    }
    engine.stop_category(AudioCategory::Records);
    assert!(replacement.next().is_none());
    assert!(other.next().is_none());
}

#[test]
fn fresh_capture_after_stopping_unbound_hardware_voices() {
    fresh_capture_after_stopping_hardware_voices(false, false);
}

#[test]
fn fresh_capture_after_stopping_adapted_hardware_voices() {
    for selected in [false, true] {
        fresh_capture_after_stopping_hardware_voices(selected, true);
    }
}

fn fresh_capture_after_stopping_hardware_voices(selected: bool, adapted: bool) {
    use crate::named_audio::{AudioDevice, CAPTURE_CHANNELS};

    let mut engine = engine(&[("cue", "ui")]);
    let (mut device, mut hardware) = AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    if selected {
        engine.prepare_output(Some(&device));
    }
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("cue"));
    }
    let sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), MAX_VOICES);
    for source in sources {
        let submitted = if adapted {
            device.play_source(source.amplify(0.5))
        } else {
            device.play_source(source)
        };
        assert!(submitted);
    }

    let mut recording = device.start_capture();
    engine.enqueue(SoundRequest::new("cue"));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    engine.stop_named("cue");

    engine.enqueue(SoundRequest::new("cue"));
    let mut sources = engine.pump_filtered(None, 0.0, &settings, |_| Some(vec![true]));
    assert_eq!(sources.len(), 1);
    assert!(device.play_source(sources.pop().unwrap().amplify(0.5)));
    for _ in 0..CAPTURE_CHANNELS {
        assert!(recording.next().is_some_and(|sample| sample > 0.0));
    }
    device.stop_capture();

    engine.enqueue(SoundRequest::new("cue").scaled(0.5, 1.0));
    let source = engine.pump(None, 0.0, &settings).pop().unwrap();
    assert!(!device.play_source(source.amplify(0.5)));
    for _ in 0..CAPTURE_CHANNELS {
        assert_eq!(hardware.next(), None);
    }
    engine.enqueue(SoundRequest::new("cue"));
    let source = engine.pump(None, 0.0, &settings).pop().unwrap();
    assert!(device.play_source(source.amplify(0.5)));
    assert!(hardware.next().is_some_and(|sample| sample > 0.0));
    assert!(recording.next().is_some_and(|sample| sample > 0.0));
}

#[test]
fn direct_batch_preserves_priority_winner() {
    use crate::named_audio::AudioDevice;
    let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
    let (mut device, mut hardware) = AudioDevice::memory_mixer();
    let _recording = device.start_capture();
    device.stop_capture();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("low"));
    }
    engine.enqueue(SoundRequest::new("high"));
    for source in engine.pump(None, 0.0, &AudioSettings::default()) {
        assert!(device.play_source(source));
    }
    engine.stop_named("low");
    assert!(hardware.next().is_some_and(|v| v > 0.0));
}

#[test]
fn adapted_recording_retains_unread_audio() {
    use crate::named_audio::AudioDevice;
    let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
    let (mut device, _hardware) = AudioDevice::memory_mixer();
    let mut previous = device.start_capture();
    engine.enqueue(SoundRequest::new("low"));
    let settings = AudioSettings::default();
    let source = engine.pump(None, 0.0, &settings).pop().unwrap();
    assert!(device.play_source(source.amplify(0.5)));
    device.stop_capture();
    let mut current = device.start_capture();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("high"));
    }
    for source in engine.pump(None, 0.0, &settings) {
        assert!(device.play_source(source));
    }
    assert!(current.next().is_some_and(|s| s > 0.0));
    assert!(previous.next().is_some_and(|v| v > 0.0));
    engine.stop_named("low");
    assert!(previous.by_ref().take(3).count() < 3);
}

#[test]
fn world_exit_stops_only_managed_recordings_of_the_same_ui_sound() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("wind", "ui")]);
    let (mut device, _hardware) = AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    let mut click = device.start_capture();
    engine.enqueue(SoundRequest::new("wind"));
    let sources = engine.pump(None, 0.0, &settings);
    engine.submit_sources(sources, Some(&mut device));
    let mut world = device.start_capture();
    engine.set_loop(
        "wind",
        Some(LoopSpec {
            name: "wind".into(),
            volume: 1.0,
        }),
    );
    let sources = engine.pump(None, 0.1, &settings);
    assert_eq!(sources.len(), 1);
    engine.submit_sources(sources, Some(&mut device));
    device.stop_capture();
    engine.set_loop("wind", None);
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    assert!(engine.voices.is_empty());
    engine.stop_world_sounds();
    assert!(world.next().is_none());
    assert!(click.next().is_some_and(|sample| sample > 0.0));
}
