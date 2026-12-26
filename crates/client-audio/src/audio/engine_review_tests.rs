use super::tests::engine;
use super::*;

use assets::audio_category::AudioCategory;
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
        managed: Some(("water", 1.0)),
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
fn unpulled_recordings_keep_only_the_newest_detached_voice_controls() {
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
    assert_eq!(engine.voices.len(), 2 * MAX_VOICES);

    let (oldest, recent) = retained.split_at_mut(MAX_VOICES);
    assert!(oldest.iter_mut().all(|mixer| mixer.next().is_none()));
    for mixer in recent.iter_mut() {
        for _ in 0..CAPTURE_CHANNELS {
            assert!(mixer.next().is_some_and(|sample| sample > 0.0));
        }
    }
    engine.stop_named("loop");
    assert!(recent.iter_mut().all(|mixer| mixer.next().is_none()));
    assert!(current.next().is_some_and(|sample| sample > 0.0));
}
