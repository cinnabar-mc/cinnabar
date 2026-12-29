//! Hardware that passed its probe and then fails during the recording.

use super::*;

/// Larger than a pipe's buffer, so a dead encoder is noticed on the next frame.
const SIZE: [u32; 2] = [256, 256];
const FRAME_BYTES: usize = frame_bytes(SIZE);
const FRAMES: u64 = 24;

const fn frame_bytes(size: [u32; 2]) -> usize {
    size[0] as usize * size[1] as usize * 4
}

fn encode_with_fake(
    settings: &VideoSettings,
    frames: &Receiver<Frame>,
    scheduled: &AtomicU64,
) -> Result<Summary, String> {
    let ffmpeg = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/recorder/tests/fake-ffmpeg.sh"
    );
    encode(Path::new(ffmpeg), settings, frames, scheduled)
}

/// Records [`FRAMES`] frames of `size` in hardware that fails once it has read `limit` bytes.
fn record(directory: &Path, size: [u32; 2], limit: usize) -> (PathBuf, Result<Summary, String>) {
    let path = directory.join(format!("clip-{limit}.mp4"));
    let settings = VideoSettings {
        path: path.clone(),
        encoder: Encoder::VideoToolbox,
        ..settings()
    };
    let recorder = Recorder::with_encoder(settings, encode_with_fake).unwrap();
    let sink = recorder.sink();
    for index in 0..FRAMES {
        let frame = Frame {
            size,
            data: Arc::from(vec![index as u8; frame_bytes(size)]),
            ..frame(index, 0)
        };
        // The writer closes the queue once the encoder is beyond recovery.
        if sink.push(frame).is_err() {
            break;
        }
    }
    (path, recorder.finish(FRAMES))
}

#[test]
fn an_early_failure_starts_over_in_software_without_losing_a_frame() {
    let directory = tempfile::tempdir().unwrap();
    // The pipe takes every small frame before the failure can show.
    let small = [16, 16];
    for (size, limit) in [(SIZE, 0), (SIZE, FRAME_BYTES), (small, frame_bytes(small))] {
        let (path, summary) = record(directory.path(), size, limit);
        let summary = summary.unwrap();
        assert_eq!(summary.encoder, Encoder::Software);
        assert_eq!((summary.frames, summary.filled), (FRAMES, 0));
        let expected: Vec<u8> = (0..FRAMES)
            .flat_map(|index| vec![index as u8; frame_bytes(size)])
            .collect();
        assert!(
            std::fs::read(path).unwrap() == expected,
            "frames were lost or reordered"
        );
    }
}

#[test]
fn a_late_failure_is_an_error_and_leaves_no_partial_video() {
    let directory = tempfile::tempdir().unwrap();
    let (path, summary) = record(directory.path(), SIZE, 12 * FRAME_BYTES);
    let error = summary.unwrap_err();
    assert!(error.contains("ffmpeg exited"), "{error}");
    assert!(!path.exists(), "a truncated video was left behind");
}

/// Resizing the window ends capture, but the frames before it are a playable video.
#[test]
fn an_interrupted_capture_keeps_the_measurements_of_its_video() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("clip.mp4");
    let settings = VideoSettings {
        path: path.clone(),
        ..settings()
    };
    let recorder = Recorder::with_encoder(settings, encode_with_fake).unwrap();
    let sink = recorder.sink();
    for index in [0, 2] {
        sink.push(frame(index, index as u8)).unwrap();
    }
    let resized = Frame {
        size: [2, 1],
        ..frame(3, 0)
    };
    sink.push(resized).unwrap();
    let summary = recorder.finish(4).unwrap();
    assert!(summary.interrupted.unwrap().contains("changed size"));
    assert_eq!((summary.frames, summary.size), (1, Some([1, 1])));
    assert_eq!(std::fs::read(path).unwrap().len(), 4);
}
