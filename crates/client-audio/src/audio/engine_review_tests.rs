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
    let mut sources = engine.pump(None, 0.0, &settings);
    if selected {
        assert!(sources.is_empty());
    } else {
        assert!(!device.play_source(sources.pop().unwrap().amplify(0.5)));
    }
    assert!(!device.play_source(rodio::source::Zero::<f32>::new(
        CAPTURE_CHANNELS,
        crate::audio::OUTPUT_RATE,
    )));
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

#[test]
fn review_wrapped_sources_leave_the_next_capture_budget() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("cue", "ui")]);
    let (mut device, _hardware) = AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    let mut previous = device.start_capture();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("cue"));
    }
    for source in engine.pump(None, 0.0, &settings) {
        let source: Box<dyn Source<Item = f32> + Send> =
            Box::new(source.fade_in(std::time::Duration::from_millis(1)));
        assert!(device.play_source(source));
    }
    device.stop_capture();
    let mut current = device.start_capture();
    engine.enqueue(SoundRequest::new("cue"));
    let sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), 1);
    assert!(device.play_source(sources.into_iter().next().unwrap()));
    assert!(current.next().is_some_and(|s| s > 0.0));
    assert!(previous.by_ref().take(96).any(|s| s > 0.0));
}

#[test]
fn review_opaque_adapter_can_preserve_a_recorded_voice() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("cue", "ui")]);
    let mut device = AudioDevice::disabled();
    let mut previous = device.start_capture();
    let settings = AudioSettings::default();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("cue"));
    }
    for source in engine.pump(None, 0.0, &settings) {
        assert!(device.play_adapted_voice(source, |source| {
            rodio::source::UniformSourceIterator::<_, f32>::new(
                source,
                2,
                crate::audio::OUTPUT_RATE,
            )
        }));
    }
    let mut current = device.start_capture();
    engine.enqueue(SoundRequest::new("cue"));
    let mut sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), 1);
    assert!(device.play_source(sources.pop().unwrap()));
    assert!(current.next().is_some_and(|s| s > 0.0));
    assert!(previous.next().is_some_and(|s| s > 0.0));
}

#[test]
fn uniform_sources_release_stopped_recording_budget() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("cue", "ui")]);
    let (mut device, mut hardware) = AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("cue"));
    }
    for source in engine.pump(None, 0.0, &settings) {
        assert!(device.play_source(uniform(source)));
    }

    let mut previous = device.start_capture();
    engine.enqueue(SoundRequest::new("cue"));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    engine.stop_all();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("cue"));
    }
    let sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), MAX_VOICES);
    for source in sources {
        assert!(device.play_source(uniform(source)));
    }

    device.stop_capture();
    let mut current = device.start_capture();
    engine.enqueue(SoundRequest::new("cue"));
    let mut sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), 1);
    assert!(device.play_source(uniform(sources.pop().unwrap())));
    assert!(current.next().is_some_and(|sample| sample > 0.0));
    assert!(previous.next().is_some_and(|sample| sample > 0.0));

    device.stop_capture();
    assert!(!device.play_source(rodio::source::Zero::<f32>::new(
        crate::named_audio::CAPTURE_CHANNELS,
        crate::audio::OUTPUT_RATE,
    )));
    assert_eq!(hardware.next(), None);
}

#[test]
fn uniform_sources_obey_capture_priority_and_stop_while_unread() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
    let mut device = AudioDevice::disabled();
    let mut recording = device.start_capture();
    let settings = AudioSettings::default();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("low"));
    }
    let sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), MAX_VOICES);
    let mut controls = Vec::new();
    for source in sources {
        controls.push(Arc::downgrade(source.shared()));
        let adapted: Box<dyn Source<Item = f32> + Send> = Box::new(uniform(source));
        assert!(device.play_source(adapted));
    }

    engine.enqueue(SoundRequest::new("low"));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    engine.enqueue(SoundRequest::new("high"));
    let mut sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), 1);
    let winner = sources.pop().unwrap();
    let winner_control = Arc::downgrade(winner.shared());
    assert!(device.play_source(uniform(winner)));
    assert_eq!(
        controls
            .iter()
            .filter(|voice| voice.strong_count() > 0)
            .count(),
        MAX_VOICES - 1
    );

    engine.stop_all();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("low"));
    }
    let sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), MAX_VOICES);
    for source in sources {
        assert!(device.play_source(uniform(source)));
    }
    assert!(controls.iter().all(|voice| voice.strong_count() == 0));
    assert_eq!(winner_control.strong_count(), 0);
    assert!(recording.next().is_some_and(|sample| sample > 0.0));
}

fn uniform(source: VoiceSource) -> impl Source<Item = f32> + Send + 'static {
    rodio::source::UniformSourceIterator::new(
        source,
        crate::named_audio::CAPTURE_CHANNELS,
        crate::audio::OUTPUT_RATE,
    )
}

#[test]
fn review_stalled_capture_releases_cancelled_pcm() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("cue", "ui")]);
    let mut device = AudioDevice::disabled();
    let mut recording = device.start_capture();
    let settings = AudioSettings::default();
    let mut controls = Vec::new();
    for _ in 0..3 {
        engine.stop_all();
        for _ in 0..MAX_VOICES {
            engine.enqueue(SoundRequest::new("cue"));
        }
        for source in engine.pump(None, 0.0, &settings) {
            controls.push(Arc::downgrade(source.shared()));
            assert!(device.play_source(source));
        }
    }
    assert_eq!(
        controls
            .iter()
            .filter(|voice| voice.strong_count() != 0)
            .count(),
        MAX_VOICES
    );
    assert!(recording.next().is_some_and(|s| s > 0.0));
}

#[test]
fn review_full_hardware_keeps_direct_priority_winners() {
    use crate::named_audio::AudioDevice;

    let settings = AudioSettings::default();
    let mut reference = engine(&[("high", "ui")]);
    reference.enqueue(SoundRequest::new("high"));
    let sample = reference.pump(None, 0.0, &settings)[0].next().unwrap();
    let replacement_mix: f32 = (0..MAX_VOICES).map(|_| sample).sum();
    for already_playing in [false, true] {
        let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
        let (mut device, mut hardware) = AudioDevice::memory_mixer();
        for _ in 0..MAX_VOICES {
            let mut request = SoundRequest::new("low");
            request.looping = true;
            engine.enqueue(request);
        }
        for source in engine.pump(None, 0.0, &settings) {
            assert!(device.play_source(source));
        }
        if already_playing {
            assert_eq!(hardware.by_ref().take(2).count(), 2);
        }
        let _recording = device.start_capture();
        device.stop_capture();
        for _ in 0..MAX_VOICES {
            engine.enqueue(SoundRequest::new("high"));
        }
        let replacements = engine.pump(None, 0.0, &settings);
        assert_eq!(replacements.len(), MAX_VOICES);
        for source in replacements {
            assert!(device.play_source(source));
        }
        assert!(!device.play_source(rodio::source::Zero::<f32>::new(
            2,
            crate::audio::OUTPUT_RATE
        )));
        engine.stop_named("low");
        assert_eq!(hardware.next(), Some(replacement_mix));
    }
}

#[test]
fn review_managed_loops_finish_fading_in_stopped_recordings() {
    use crate::named_audio::AudioDevice;

    for clear_before_stop in [false, true] {
        let mut engine = engine(&[("wind", "ui")]);
        let mut device = AudioDevice::disabled();
        let mut recording = device.start_capture();
        let settings = AudioSettings::default();
        engine.set_loop(
            "wind",
            Some(LoopSpec {
                name: "wind".into(),
                volume: 1.0,
            }),
        );
        let sources = engine.pump(None, 1.0, &settings);
        engine.submit_sources(sources, Some(&mut device));
        if clear_before_stop {
            engine.set_loop("wind", None);
            assert!(engine.pump(None, 0.1, &settings).is_empty());
        }
        device.stop_capture();
        if !clear_before_stop {
            engine.set_loop("wind", None);
        }
        assert!(engine.pump(None, 0.1, &settings).is_empty());
        for _ in 0..crate::named_audio::CAPTURE_CHANNELS {
            assert!(recording.next().is_some_and(|sample| sample > 0.0));
        }
        assert!(engine.pump(None, 2.0, &settings).is_empty());
        assert_eq!(recording.next(), None);
    }
}

#[test]
fn mixed_audio_survives_unrelated_stop() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
    let mut device = AudioDevice::disabled();
    let mut capture = device.start_capture();
    let settings = AudioSettings::default();
    engine.enqueue(SoundRequest::new("low"));
    let source = engine.pump(None, 0.0, &settings).pop().unwrap();
    let independent =
        rodio::buffer::SamplesBuffer::new(2, crate::audio::OUTPUT_RATE, vec![0.5f32; 32]);
    assert!(device.play_source(source.mix(independent)));
    engine.stop_named("low");
    engine.enqueue(SoundRequest::new("high"));
    let replacement = engine.pump(None, 0.0, &settings).pop().unwrap();
    assert!(device.play_source(replacement));
    engine.stop_named("high");
    assert_eq!(capture.next(), Some(0.5));
}

#[test]
fn buffered_loops_release_capture_budget() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("cue", "ui")]);
    let mut device = AudioDevice::disabled();
    let mut previous = device.start_capture();
    let settings = AudioSettings::default();
    for _ in 0..MAX_VOICES {
        let mut sound = SoundRequest::new("cue");
        sound.looping = true;
        engine.enqueue(sound);
    }
    let sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), MAX_VOICES);
    for (i, source) in sources.into_iter().enumerate() {
        match i % 3 {
            0 => assert!(device.play_source(source.buffered())),
            1 => assert!(device.play_adapted_voice(source, |voice| voice.buffered())),
            _ => {
                let cursor = source.buffered();
                assert!(device.play_source(cursor.clone().mix(cursor)));
            }
        }
    }
    device.stop_capture();
    let _current = device.start_capture();
    engine.enqueue(SoundRequest::new("cue"));
    assert!(previous.next().is_some_and(|v| v > 0.0));
    for _ in 1..MAX_VOICES {
        engine.enqueue(SoundRequest::new("cue"));
    }
    assert_eq!(engine.pump(None, 0.0, &settings).len(), MAX_VOICES);
}

#[test]
fn a_full_mixer_preserves_every_independent_sample_of_a_cancelled_mix() {
    use crate::named_audio::AudioDevice;

    for already_playing in [false, true] {
        let mut engine = engine(&[("cue", "ui")]);
        let mut device = AudioDevice::disabled();
        let mut capture = device.start_capture();
        engine.enqueue(SoundRequest::new("cue"));
        let source = engine
            .pump(None, 0.0, &AudioSettings::default())
            .pop()
            .unwrap();
        let samples = [0.125, 0.25, 0.375, 0.5, 0.625, 0.75];
        let independent =
            rodio::buffer::SamplesBuffer::new(2, crate::audio::OUTPUT_RATE, samples.to_vec());
        assert!(device.play_source(source.mix(independent)));
        let silent = || rodio::source::Zero::<f32>::new(2, crate::audio::OUTPUT_RATE);
        for _ in 1..MAX_VOICES {
            assert!(device.play_source(silent()));
        }
        let first = if already_playing {
            assert_eq!(capture.by_ref().take(2).count(), 2);
            2
        } else {
            0
        };
        engine.stop_named("cue");
        assert!(!device.play_source(silent()));
        for sample in &samples[first..] {
            assert_eq!(capture.next(), Some(*sample));
        }
        assert_eq!(capture.next(), Some(0.0));
        assert!(device.play_source(silent()));
    }
}

#[test]
fn active_adapters_admit_replacements_after_stop() {
    use crate::named_audio::AudioDevice;

    for converted in [false, true] {
        let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
        let mut device = AudioDevice::disabled();
        let mut capture = device.start_capture();
        let settings = AudioSettings::default();
        for _ in 0..MAX_VOICES {
            engine.enqueue(SoundRequest::new("low"));
        }
        for source in engine.pump(None, 0.0, &settings) {
            if converted {
                assert!(device.play_source(uniform(source)));
            } else {
                assert!(device.play_source(source.amplify(0.5)));
            }
        }
        assert_eq!(capture.by_ref().take(2).count(), 2);
        engine.stop_named("low");
        for _ in 0..MAX_VOICES {
            engine.enqueue(SoundRequest::new("high"));
        }
        let sources = engine.pump(None, 0.0, &settings);
        assert_eq!(sources.len(), MAX_VOICES);
        for source in sources {
            assert!(device.play_source(source));
        }
        assert!(capture.next().is_some_and(|sample| sample > 0.0));
    }
}

#[test]
fn manually_pulled_voices_keep_live_controls_and_admission() {
    let mut engine = engine(&[("cue", "ui")]);
    let settings = AudioSettings::default();
    for _ in 0..MAX_VOICES {
        let mut request = SoundRequest::new("cue");
        request.looping = true;
        engine.enqueue(request);
    }
    let mut sources = engine.pump(None, 0.0, &settings);
    for source in &mut sources {
        assert!(source.next().is_some());
    }
    engine.enqueue(SoundRequest::new("cue"));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    assert!(engine.is_playing_category(AudioCategory::Ui));
    engine.stop_named("cue");
    for source in &mut sources {
        assert!(source.next().is_some());
        assert_eq!(source.next(), None);
    }
}

#[test]
fn buffered_hardware_loops_stay_in_the_live_budget_during_capture() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
    let (mut device, mut hardware) = AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    for _ in 0..MAX_VOICES {
        let mut request = SoundRequest::new("high");
        request.looping = true;
        engine.enqueue(request);
    }
    for source in engine.pump(None, 0.0, &settings) {
        assert!(device.play_source(source.buffered()));
    }
    assert!(hardware.next().is_some_and(|v| v > 0.0));
    let _capture = device.start_capture();
    engine.enqueue(SoundRequest::new("low"));
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    assert!(engine.is_playing_category(AudioCategory::Ui));
}

#[test]
fn delayed_capture_voices_yield_to_immediate_priority_winners() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
    let mut device = AudioDevice::disabled();
    let mut capture = device.start_capture();
    let settings = AudioSettings::default();
    for _ in 0..MAX_VOICES {
        engine.enqueue(SoundRequest::new("low"));
    }
    for source in engine.pump(None, 0.0, &settings) {
        assert!(device.play_source(source.delay(std::time::Duration::from_secs(1))));
    }
    engine.enqueue(SoundRequest::new("high"));
    let winner = engine.pump(None, 0.0, &settings).pop().unwrap();
    assert!(device.play_source(winner));
    assert!(capture.next().is_some_and(|v| v > 0.0));
}

#[test]
fn finished_music_releases_its_category_while_the_mix_continues() {
    use crate::named_audio::AudioDevice;

    let mut engine = engine(&[("track", "music")]);
    let (mut device, mut hardware) = AudioDevice::memory_mixer();
    engine.enqueue(SoundRequest::new("track"));
    let source = engine
        .pump(None, 0.0, &AudioSettings::default())
        .pop()
        .unwrap();
    let independent = rodio::source::Zero::<f32>::new(2, crate::audio::OUTPUT_RATE);
    assert!(device.play_source(source.mix(independent)));
    assert!(engine.is_playing_category(AudioCategory::Music));
    assert_eq!(hardware.by_ref().take(20_000).count(), 20_000);
    assert!(!engine.is_playing_category(AudioCategory::Music));
    assert_eq!(hardware.next(), Some(0.0));
}

#[test]
fn a_buffered_clone_stays_live_when_switching_to_hardware() {
    for mixed in [false, true] {
        use crate::named_audio::AudioDevice;

        let mut engine = engine(&[("low", "ambient"), ("high", "ui")]);
        let (mut device, mut hardware) = AudioDevice::memory_mixer();
        let settings = AudioSettings::default();
        let mut previous = device.start_capture();
        let mut request = SoundRequest::new("high");
        request.looping = !mixed;
        engine.enqueue(request);
        let cursor = engine.pump(None, 0.0, &settings).pop().unwrap().buffered();
        if mixed {
            let longer = rodio::source::Zero::<f32>::new(2, crate::audio::OUTPUT_RATE);
            assert!(device.play_source(cursor.clone().mix(longer)));
            assert_eq!(previous.by_ref().take(10_000).count(), 10_000);
        } else {
            assert!(device.play_source(cursor.clone()));
        }
        device.stop_capture();
        engine.pump(None, 0.0, &settings);
        assert!(device.play_source(cursor));
        assert!(hardware.next().is_some_and(|v| v > 0.0));
        for _ in 1..MAX_VOICES {
            engine.enqueue(SoundRequest::new("high"));
        }
        for source in engine.pump(None, 0.0, &settings) {
            assert!(device.play_source(source));
        }
        let _current = device.start_capture();
        engine.enqueue(SoundRequest::new("low"));
        assert!(engine.pump(None, 0.0, &settings).is_empty());
    }
}

#[test]
fn two_delayed_victims_do_not_block_the_last_winner() {
    for wrapped in [false, true] {
        use crate::named_audio::AudioDevice;

        let mut engine = engine(&[("low", "ambient"), ("mid", "player"), ("high", "ui")]);
        let mut device = AudioDevice::disabled();
        let mut capture = device.start_capture();
        let settings = AudioSettings::default();
        for _ in 1..MAX_VOICES {
            engine.enqueue(SoundRequest::new("high"));
        }
        for source in engine.pump(None, 0.0, &settings) {
            assert!(device.play_source(source));
        }
        for name in ["low", "mid"] {
            engine.enqueue(SoundRequest::new(name));
            let source = engine.pump(None, 0.0, &settings).pop().unwrap();
            let delay = std::time::Duration::from_secs(1);
            if wrapped {
                assert!(device.play_source(source.amplify(0.5).delay(delay)));
            } else {
                assert!(device.play_source(source.delay(delay)));
            }
        }
        engine.enqueue(SoundRequest::new("high"));
        let winner = engine.pump(None, 0.0, &settings).pop().unwrap();
        assert!(device.play_source(winner));
        assert!(capture.next().is_some_and(|v| v > 0.0));
    }
}

#[test]
fn repeating_adapters_obey_stop_after_the_short_input_ends() {
    for explicit in [false, true] {
        use crate::named_audio::AudioDevice;

        let mut engine = engine(&[("cue", "ui")]);
        let mut device = AudioDevice::disabled();
        let mut capture = device.start_capture();
        let settings = AudioSettings::default();
        engine.enqueue(SoundRequest::new("cue"));
        let source = engine.pump(None, 0.0, &settings).pop().unwrap();
        if explicit {
            assert!(device.play_adapted_voice(source, Source::repeat_infinite));
        } else {
            assert!(device.play_source(source.repeat_infinite()));
        }
        assert!(capture.next().is_some_and(|v| v > 0.0));
        assert!(capture.next().is_some_and(|v| v > 0.0));
        engine.pump(None, 0.0, &settings);
        assert!(engine.is_playing_category(AudioCategory::Ui));
        engine.stop_all();
        assert_eq!(capture.next(), None);
    }
}
