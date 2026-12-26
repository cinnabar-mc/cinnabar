use super::*;
use crate::audio::voice::{OUTPUT_RATE, Pcm};
use rodio::{buffer::SamplesBuffer, source::Zero};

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
        let submitted = match index % 6 {
            0 => input.submit(source.delay(delay), controls, route()),
            1 => input.submit(source.buffered().delay(delay), controls, route()),
            2 => input.submit(source.amplify(1.0), controls, route()),
            3 => input.submit(source.buffered(), controls, route()),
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
    for _ in 0..3 {
        let control = VoiceShared::new(1.0, 0.0, 1.0);
        let source = VoiceSource::new(Arc::clone(&pcm), Arc::clone(&control), false);
        assert!(input.submit(
            source.delay(Duration::from_secs(1)),
            std::slice::from_ref(&control),
            Route::Capture(&owner),
        ));
        assert_eq!(output.next(), Some(0.0));
        assert_eq!(output.next(), Some(0.0));
        assert_eq!(output.active.len(), MAX_VOICES);
        control.cancel();
    }
}
