use super::*;

/// A synthetic chord uses one instrument sample at several independent pitches.
fn chord(name: &str) -> impl Iterator<Item = SoundRequest> + '_ {
    (0..14).map(move |semitone| {
        SoundRequest::new(name).scaled(0.8, 2.0_f32.powf((semitone as f32 - 7.0) / 12.0))
    })
}

/// Cached starts retain each requested pitch and its independent playback length.
#[test]
fn polyphonic_notes_keep_each_pitch_when_the_sample_is_warm() {
    let name = "note.flute";
    let mut engine = engine(&[(name, "record")]);
    let settings = AudioSettings::default();
    for request in chord(name) {
        engine.enqueue(request);
    }
    let mut sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len(), 14);
    assert_eq!(engine.stats.voice_limit, 0);
    // Keep and consume the sources independently; a new note must not cancel an older one.
    let expected_lengths: Vec<_> = chord(name)
        .map(|request| {
            let pitch = request.pitch.min;
            (4800.0_f64 / f64::from(pitch)).ceil() as usize * 2
        })
        .collect();
    for (source, expected) in sources.iter_mut().zip(expected_lengths) {
        let length = source.count();
        assert!(length.abs_diff(expected) <= 2, "{length} versus {expected}");
    }
}

/// Sharing one decode preserves every deferred start and its requested pitch.
#[test]
fn polyphonic_notes_survive_a_shared_cold_decode_without_losing_starts() {
    let name = "note.polyphonic_cold";
    let (mut engine, path) = engine_with_encoded(name, "record");
    let settings = AudioSettings::default();
    for request in chord(name) {
        engine.enqueue(request);
    }
    let mut sources = engine.pump(None, 0.0, &settings);
    assert_eq!(sources.len() + engine.pending.len(), 14);
    test_time::eventually(
        "all independently pitched notes to finish the shared decode",
        || {
            sources.extend(engine.pump(None, 0.0, &settings));
            engine.pending.is_empty()
        },
    );
    assert_eq!(sources.len(), 14);
    for (source, request) in sources.iter().zip(chord(name)) {
        assert_eq!(source.pitch(), request.pitch.min);
    }
    assert_eq!(engine.stats.voice_limit, 0);
    assert_eq!(engine.stats.queue_overflow, 0);
    let _ = std::fs::remove_file(path);
}

/// Removing the per-sound cap does not bypass the engine's overall voice budget.
#[test]
fn polyphonic_notes_still_obey_the_overall_voice_budget() {
    let name = "note.flute";
    let mut engine = engine(&[(name, "record")]);
    let excess = 7;
    for _ in 0..MAX_VOICES + excess {
        engine.enqueue(SoundRequest::new(name));
    }
    let sources = engine.pump(None, 0.0, &AudioSettings::default());
    assert_eq!(sources.len(), MAX_VOICES);
    assert_eq!(engine.voices.len(), MAX_VOICES);
    assert_eq!(engine.stats.voice_limit, excess as u64);
}

#[test]
fn custom_explicit_spatial_mode_overrides_the_category_default() {
    let mut music = definition("nearby", "music");
    music.alternatives[0].is_3d = Some(true);
    let mut engine = engine_with_definitions(vec![music]);
    engine.enqueue(SoundRequest::new("nearby").at([4.0, 0.0, 0.0]));
    let sources = engine.pump(Some(LISTENER), 0.0, &AudioSettings::default());
    assert_eq!(sources.len(), 1);
    assert_eq!(engine.voices[0].position, Some([4.0, 0.0, 0.0]));
    assert_eq!(engine.voices[0].gain, 0.25);
}

#[test]
fn named_stops_are_exact_and_stop_all_cancels_the_rest() {
    let mut engine = engine(&[("shot", "neutral"), ("shot.tail", "neutral")]);
    for name in ["shot", "shot.tail"] {
        engine.enqueue(SoundRequest::new(name));
    }
    let settings = AudioSettings::default();
    let sources = engine.pump(None, 0.0, &settings);
    for name in ["shot", "shot.tail"] {
        engine.enqueue(SoundRequest::new(name));
    }
    engine.stop_named("shot");
    assert!(sources[0].cancelled());
    assert!(!sources[1].cancelled());
    let later = engine.pump(None, 0.0, &settings);
    assert_eq!(later.len(), 1);
    engine.stop_all();
    assert!(sources[1].cancelled() && later[0].cancelled());
}

#[test]
fn play_sound_repeats_the_selected_waveform_on_one_voice() {
    for (loops, plays) in [(-1, 1), (0, 1), (2, 3)] {
        let mut engine = engine(&[("burst", "neutral")]);
        let play = protocol::PlayAudioEvent {
            name: "burst".into(),
            position: [0; 3],
            volume: 1.0,
            pitch: 2.0,
            loop_count: loops,
            server_sound_handle: None,
        };
        engine.enqueue(crate::audio::route::play_request(&play));
        let sources = engine.pump(Some(LISTENER), 0.0, &AudioSettings::default());
        assert_eq!(sources.len(), 1);
        assert_eq!(sources.into_iter().next().unwrap().count(), 4800 * plays);
    }
}

#[test]
fn low_memory_filters_before_the_weighted_draw() {
    let mut cue = definition("effect", "hostile");
    let mut excluded = cue.alternatives[0].clone();
    excluded.load_on_low_memory = Some(false);
    excluded.weight = 3;
    excluded.pitch = Some(2.0);
    cue.alternatives = Box::new([excluded, cue.alternatives[0].clone()]);
    let mut player = engine(&[("effect", "hostile")]);
    let mut pack = crate::audio::ServerSoundPack::default();
    pack.definitions.insert("effect".into(), cue);
    player.install_server(Some(Arc::new(pack)));
    let request = SoundRequest::new("effect");
    let mut settings = AudioSettings::default();
    for (low_memory, draw, pitch) in [(false, 0.74, 2.0), (false, 0.75, 1.0), (true, 0.0, 1.0)] {
        settings.low_memory = low_memory;
        let mut roll = [0.0; START_ROLLS];
        roll[0] = draw;
        let source = player
            .start_rolled(&request, None, &settings, None, roll)
            .unwrap();
        assert_eq!(source.pitch(), pitch);
    }
}

#[test]
fn warm_triggers_allocate_only_their_independent_voice_controls() {
    let mut engine = engine(&[("burst", "neutral")]);
    engine.voices.reserve(32);
    let settings = AudioSettings::default();
    let request = SoundRequest::new("burst");
    let mut sources = Vec::with_capacity(32);
    let (_, allocations) = test_alloc::count(|| {
        for _ in 0..32 {
            sources.push(engine.start(&request, None, &settings, None).unwrap());
        }
    });
    assert_eq!(allocations, sources.len());
}
