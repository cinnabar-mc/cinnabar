use super::*;
use crate::audio::voice::{OUTPUT_RATE, Pcm};
use rodio::{buffer::SamplesBuffer, source::Zero};

#[test]
fn exact_lengths_can_include_independent_audio_or_a_pending_right_sample() {
    let independent = SamplesBuffer::new(2, OUTPUT_RATE, vec![0.0, 0.5]);
    let mut source = MixerSource::Original(Box::new(independent));
    assert!(!source.stopped());
    assert_eq!(source.next(), Some(0.0));
    assert_eq!(source.next(), Some(0.5));

    let control = VoiceShared::new(1.0, 0.0, 1.0);
    let pcm = Arc::new(Pcm {
        channels: 1,
        rate: OUTPUT_RATE,
        samples: Arc::new([8192]),
    });
    let voice = VoiceSource::new(pcm, Arc::clone(&control), false);
    let mut source = MixerSource::Original(Box::new(voice.amplify(0.5)));
    assert_eq!(source.next(), Some(0.125));
    control.cancel();
    assert!(!source.stopped());
    assert_eq!(source.next(), Some(0.125));
    assert!(source.stopped());
}

#[test]
fn repeated_replacements_keep_one_mixed_tail_and_the_latest_winner() {
    let (input, mut output) = mixer(2, OUTPUT_RATE);
    let owner = Arc::new(());
    let route = || Route::Capture(&owner);
    let pcm = Arc::new(Pcm {
        channels: 1,
        rate: OUTPUT_RATE,
        samples: Arc::new([8192]),
    });
    let voice =
        |shared: &Arc<VoiceShared>| VoiceSource::new(Arc::clone(&pcm), Arc::clone(shared), false);
    let mut current = VoiceShared::new(1.0, 0.0, 1.0);
    let independent = SamplesBuffer::new(2, OUTPUT_RATE, vec![0.0, 0.125, 0.5, -0.25]);
    assert!(input.submit(
        voice(&current).mix(independent),
        std::slice::from_ref(&current),
        route()
    ));
    for _ in 1..MAX_VOICES {
        assert!(input.submit(Zero::<f32>::new(2, OUTPUT_RATE), &[], route()));
    }

    for index in 0..3 * MAX_VOICES {
        current.cancel();
        current = VoiceShared::new(1.0, 0.0, 1.0);
        let controls = std::slice::from_ref(&current);
        let source = voice(&current);
        let delay = Duration::from_secs(1);
        let submitted = match index % 8 {
            0 => input.submit(source.delay(delay), controls, route()),
            1 => input.submit(source.buffered().delay(delay), controls, route()),
            2 => input.submit(source.amplify(1.0), controls, route()),
            3 => input.submit(source.buffered(), controls, route()),
            4 => input.submit(source.amplify(0.5).delay(delay), controls, route()),
            5 => input.submit(
                source.buffered().delay(delay).amplify(0.5).delay(delay),
                controls,
                route(),
            ),
            _ => input.submit(source, controls, route()),
        };
        assert!(submitted);
        assert_eq!(input.pending.lock().unwrap().queued.len(), MAX_VOICES + 1);
    }
    assert_eq!(
        output.by_ref().take(4).collect::<Vec<_>>(),
        [0.25, 0.375, 0.5, -0.25]
    );
}

#[test]
fn cancelled_active_delays_do_not_occupy_the_slot_after_replacement() {
    let (input, mut output) = mixer(2, OUTPUT_RATE);
    let owner = Arc::new(());
    let pcm = Arc::new(Pcm {
        channels: 1,
        rate: OUTPUT_RATE,
        samples: Arc::new([8192]),
    });
    for _ in 1..MAX_VOICES {
        assert!(input.submit(
            Zero::<f32>::new(2, OUTPUT_RATE),
            &[],
            Route::Capture(&owner)
        ));
    }
    for index in 0..4 {
        let control = VoiceShared::new(1.0, 0.0, 1.0);
        let source = VoiceSource::new(Arc::clone(&pcm), Arc::clone(&control), false);
        let controls = std::slice::from_ref(&control);
        let route = Route::Capture(&owner);
        let delay = Duration::from_secs(1);
        if index % 2 == 0 {
            assert!(input.submit(
                source.amplify(0.5).delay(delay).amplify(0.5),
                controls,
                route
            ));
        } else {
            assert!(input.submit(source.buffered().amplify(0.5).delay(delay), controls, route));
        }
        assert_eq!(output.next(), Some(0.0));
        assert_eq!(output.next(), Some(0.0));
        assert_eq!(output.active.len(), MAX_VOICES);
        control.cancel();
    }
}
