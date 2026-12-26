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
