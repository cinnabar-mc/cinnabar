use std::{cell::Cell, path::PathBuf};

use super::{Completion, Path, Summary, complete_recording};

fn summary() -> Summary {
    Summary {
        path: PathBuf::from("capture.mp4"),
        encoder: video_encode::Encoder::Software,
        frames: 3,
        size: Some([2, 2]),
        filled: 0,
        interrupted: None,
    }
}

fn no_mux(_: &Path, _: &Path) -> Result<(), String> {
    panic!("there is nothing to mux")
}

#[test]
fn failed_audio_still_finishes_video_and_reports_its_path_context() {
    let completion = complete_recording(
        None,
        Err("finish audio capture.wav: disk failure".into()),
        || Ok(summary()),
        no_mux,
    );
    assert_eq!(completion.summary, Some(summary()));
    assert_eq!(
        completion.errors,
        ["finish audio capture.wav: disk failure"]
    );
}

#[test]
fn capture_audio_and_encoder_errors_are_all_retained() {
    let completion = complete_recording(
        Some("capture failed".into()),
        Err("audio failed".into()),
        || Err("encoder failed".into()),
        no_mux,
    );
    assert_eq!(completion.summary, None);
    assert_eq!(
        completion.errors,
        ["capture failed", "audio failed", "encoder failed"]
    );
}

#[test]
fn successful_audio_is_muxed_even_when_capture_failed() {
    let wav = PathBuf::from("capture.wav");
    let muxed = Cell::new(false);
    let interrupted = Summary {
        interrupted: Some("the window changed size".into()),
        ..summary()
    };
    let completion = complete_recording(
        Some("readback failed".into()),
        Ok(Some(wav.clone())),
        || Ok(interrupted),
        |video, audio| {
            assert_eq!((video, audio), (Path::new("capture.mp4"), wav.as_path()));
            muxed.set(true);
            Ok(())
        },
    );
    assert!(muxed.get());
    assert_eq!(
        completion.errors,
        ["readback failed", "the window changed size"]
    );
}

#[test]
fn a_failed_mux_keeps_the_encoders_measurements() {
    let completion = complete_recording(
        None,
        Ok(Some(PathBuf::from("capture.wav"))),
        || Ok(summary()),
        |_, _| Err("muxing audio failed".into()),
    );
    assert_eq!(completion.summary, Some(summary()));
    assert_eq!(completion.errors, ["muxing audio failed"]);
}

#[test]
fn recording_without_audio_finishes_successfully() {
    let Completion {
        summary: finished,
        wav,
        errors,
    } = complete_recording(None, Ok(None), || Ok(summary()), no_mux);
    assert_eq!(finished, Some(summary()));
    assert_eq!((wav, errors.len()), (None, 0));
}
