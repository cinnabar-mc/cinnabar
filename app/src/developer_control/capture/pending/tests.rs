use bevy::camera::{Camera, ComputedCameraValues, RenderTargetInfo};
use serde_json::Value;

use super::*;

const WINDOW: UVec2 = UVec2::new(1280, 720);
const PORTRAIT: UVec2 = UVec2::new(1080, 1920);

type Outcome = crossbeam_channel::Receiver<Result<Value, String>>;

/// A probe whose encoder was already handed over, so it never chooses another.
fn spent_probe() -> EncoderProbe {
    let mut probe = EncoderProbe::start(
        "no-such-ffmpeg".into(),
        EncoderChoice::Libx264,
        video_encode::Codec::H264,
        60,
        PORTRAIT.to_array(),
    );
    test_time::eventually("the probe ends", || probe.poll().is_some());
    probe
}

/// A window and gameplay camera with a recording pending at [`PORTRAIT`].
fn pending(chosen: Option<Encoder>, since: Instant) -> (World, Outcome) {
    let mut world = World::new();
    world.spawn((
        PrimaryWindow,
        Window {
            resolution: PORTRAIT.into(),
            ..default()
        },
    ));
    world.spawn((FlyCamera::default(), Camera::default()));
    let (reply, outcome) = Reply::channel();
    world.insert_resource(PendingRecording {
        settings: serde_json::from_value(serde_json::json!({ "path": "never-written.mp4" }))
            .unwrap(),
        reply,
        probe: spent_probe(),
        chosen,
        size: Some(PORTRAIT),
        settled: 0,
        restore_size: Some(WINDOW),
        since,
    });
    (world, outcome)
}

fn render_at(world: &mut World, size: UVec2) {
    let mut cameras = world.query::<&mut Camera>();
    cameras.single_mut(world).unwrap().computed = ComputedCameraValues {
        target_info: Some(RenderTargetInfo {
            physical_size: size,
            scale_factor: 1.0,
        }),
        ..default()
    };
}

fn settled(world: &World) -> u32 {
    world.resource::<PendingRecording>().settled
}

/// Capturing sooner would fix the encoder to the old size or record a half-laid-out frame.
#[test]
fn a_resize_counts_only_consecutive_updates_at_the_new_size() {
    let (mut world, outcome) = pending(None, Instant::now());
    render_at(&mut world, WINDOW);
    advance(&mut world);
    assert_eq!(settled(&world), 0);
    render_at(&mut world, PORTRAIT);
    advance(&mut world);
    advance(&mut world);
    assert_eq!(settled(&world), 2);
    render_at(&mut world, WINDOW);
    advance(&mut world);
    assert_eq!(settled(&world), 0);
    render_at(&mut world, PORTRAIT);
    for _ in 0..SETTLED_UPDATES + 2 {
        advance(&mut world);
    }
    assert_eq!(settled(&world), SETTLED_UPDATES);
    assert!(outcome.is_empty(), "the encoder is not chosen yet");
    // Another resize while the probe still runs starts the wait over.
    render_at(&mut world, WINDOW);
    advance(&mut world);
    assert_eq!(settled(&world), 0);
}

#[test]
fn a_window_that_never_resizes_fails_the_request_and_gets_its_size_back() {
    let long_ago = Instant::now().checked_sub(TIMEOUT).unwrap();
    let (mut world, outcome) = pending(Some(Encoder::Software), long_ago);
    render_at(&mut world, WINDOW);
    advance(&mut world);
    let error = outcome.try_recv().unwrap().unwrap_err();
    assert!(error.contains("[1080, 1920]"), "{error}");
    assert!(!world.contains_resource::<PendingRecording>());
    assert_eq!(window_size(&mut world), Some(WINDOW));
}

/// Refusing a path must come before anything at it is cleared away.
#[test]
fn a_refused_destination_keeps_an_earlier_recordings_files() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("clip.mp4");
    let manifest = directory.path().join("clip.capture.json");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(&manifest, "earlier").unwrap();
    let mut world = World::new();
    world.spawn((PrimaryWindow, Window::default()));
    let settings =
        serde_json::from_value(serde_json::json!({ "path": folder, "audio": false })).unwrap();
    let (reply, outcome) = Reply::channel();
    request(&mut world, settings, reply);
    assert!(outcome.try_recv().unwrap().is_err());
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), "earlier");
}

/// A start that fails after diverting game audio would leave the player in silence with no
/// recording to stop. The late case is a folder that appears while the encoder is probed.
#[test]
fn a_failed_start_keeps_the_earlier_video_and_leaves_audio_playing() {
    for late in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let video = directory.path().join("clip.mp4");
        std::fs::write(&video, "earlier").unwrap();
        std::fs::create_dir(video.with_extension("capture.json")).unwrap();
        let mut world = World::new();
        world.spawn((PrimaryWindow, Window::default()));
        world.insert_non_send(client_audio::named_audio::AudioDevice::disabled());
        let settings: RecordSettings =
            serde_json::from_value(serde_json::json!({ "path": video })).unwrap();
        let error = if late {
            begin(&mut world, &settings, Encoder::Software, WINDOW, None).unwrap_err()
        } else {
            let (reply, outcome) = Reply::channel();
            request(&mut world, settings, reply);
            outcome.try_recv().unwrap().unwrap_err()
        };
        let device = world.non_send::<client_audio::named_audio::AudioDevice>();
        assert!(
            !device.is_capturing(),
            "audio stayed diverted (late: {late})"
        );
        assert_eq!(std::fs::read_to_string(&video).unwrap(), "earlier");
        assert!(error.contains("capture.json"), "{error}");
    }
}

/// Right after a recording at another size, the window has its size back before the camera does.
#[test]
fn a_requested_size_waits_for_the_camera_even_when_the_window_has_it() {
    if video_encode::find_ffmpeg().is_err() {
        eprintln!("missing tool: ffmpeg");
        return;
    }
    let mut world = World::new();
    world.spawn((
        PrimaryWindow,
        Window {
            resolution: WINDOW.into(),
            ..default()
        },
    ));
    world.spawn((FlyCamera::default(), Camera::default()));
    render_at(&mut world, PORTRAIT);
    let (reply, outcome) = Reply::channel();
    let settings = serde_json::json!({
        "path": "never-written.mp4", "size": WINDOW.to_array(), "audio": false
    });
    request(&mut world, serde_json::from_value(settings).unwrap(), reply);
    advance(&mut world);
    assert!(outcome.is_empty(), "started before the camera had the size");
    assert_eq!(settled(&world), 0);
}

/// Starting then would record for a controller that was already told, or decided, it failed.
#[test]
fn a_start_that_becomes_ready_after_its_deadline_still_fails() {
    let long_ago = Instant::now().checked_sub(TIMEOUT).unwrap();
    let (mut world, outcome) = pending(Some(Encoder::Software), long_ago);
    render_at(&mut world, PORTRAIT);
    world.resource_mut::<PendingRecording>().settled = SETTLED_UPDATES - 1;
    advance(&mut world);
    let error = outcome.try_recv().unwrap().unwrap_err();
    assert!(error.contains("in time"), "{error}");
    assert!(!world.contains_resource::<Recording>());
    assert_eq!(window_size(&mut world), Some(WINDOW));
}

/// A folder that refuses deletions still lets its files be overwritten.
#[cfg(unix)]
#[test]
fn a_failed_start_keeps_the_earlier_audio() {
    use std::os::unix::fs::PermissionsExt;
    if video_encode::find_ffmpeg().is_err() {
        eprintln!("missing tool: ffmpeg");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let video = directory.path().join("clip.mp4");
    let wav = video.with_extension("wav");
    std::fs::write(&video, "earlier").unwrap();
    std::fs::write(&wav, "earlier audio").unwrap();
    let restrict = |mode| {
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    restrict(0o555);
    if std::fs::write(directory.path().join("probe"), "").is_ok() {
        restrict(0o755);
        eprintln!("missing fixture: a user that folder permissions apply to");
        return;
    }
    let mut world = World::new();
    world.insert_non_send(client_audio::named_audio::AudioDevice::disabled());
    let settings: RecordSettings =
        serde_json::from_value(serde_json::json!({ "path": video })).unwrap();
    let outcome = begin(&mut world, &settings, Encoder::Software, WINDOW, None);
    restrict(0o755);
    let error = outcome.unwrap_err();
    assert_eq!(std::fs::read_to_string(&wav).unwrap(), "earlier audio");
    assert_eq!(std::fs::read_to_string(&video).unwrap(), "earlier");
    let device = world.non_send::<client_audio::named_audio::AudioDevice>();
    assert!(!device.is_capturing());
    assert!(error.contains("earlier recording"), "{error}");
}
