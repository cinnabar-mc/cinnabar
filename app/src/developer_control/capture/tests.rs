use std::time::Duration;

use bevy::{
    diagnostic::FrameCount,
    prelude::*,
    render::{
        render_resource::TextureFormat,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    time::TimePlugin,
};
use client_interaction::movement::MovementTicker;
use developer_control::clock::FixedStepClock;

use super::{FixedClock, step_fixed_clock};

fn capture_app() -> App {
    let mut app = App::new();
    app.add_plugins((TimePlugin, bevy::diagnostic::FrameCountPlugin))
        .init_resource::<MovementTicker>();
    super::configure(&mut app);
    crate::hud_tools::configure_frame_capture(&mut app);
    app
}

/// Runs one frame whose movement has completed `tick`; returns the `frame_count` `state`
/// reports during it.
fn run_frame(app: &mut App, tick: u64) -> u32 {
    app.world_mut()
        .resource_mut::<MovementTicker>()
        .reset(1, tick, [0.0; 3]);
    let frame = app.world().resource::<FrameCount>().0;
    app.update();
    frame
}

/// Delivers the one pending readback as captured on `frame`.
fn deliver(app: &mut App, frame: u32) {
    let mut shots = app.world_mut().query_filtered::<Entity, With<Screenshot>>();
    let entities: Vec<Entity> = shots.iter(app.world()).collect();
    assert_eq!(entities.len(), 1, "one frame, one readback");
    deliver_image(app, entities[0], frame, red_image());
}

fn deliver_image(app: &mut App, entity: Entity, frame: u32, image: Image) {
    app.world_mut().trigger(ScreenshotCaptured {
        entity,
        frame_count: frame,
        image,
    });
    app.world_mut().entity_mut(entity).despawn();
}

fn request(app: &mut App, path: std::path::PathBuf) -> crossbeam_channel::Receiver<Outcome> {
    let (reply, outcome) = developer_control::server::Reply::channel();
    super::screenshot(app.world_mut(), path, reply);
    outcome
}

fn saved(outcome: &crossbeam_channel::Receiver<Outcome>) -> serde_json::Value {
    let saved = outcome
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(std::path::Path::new(saved["path"].as_str().unwrap()).is_file());
    saved
}

#[test]
fn concurrent_captures_share_one_readback() {
    let mut app = capture_app();
    let dir = std::env::temp_dir().join(format!("cinnabar-capture-{}", std::process::id()));
    let mut frames = Vec::new();
    for (tick, names) in [(40, ["a.png", "b.png"]), (41, ["c.png", "d.png"])] {
        let replies: Vec<_> = names
            .iter()
            .map(|name| request(&mut app, dir.join(name)))
            .collect();
        let frame = run_frame(&mut app, tick);
        deliver(&mut app, frame);
        for outcome in &replies {
            let saved = saved(outcome);
            assert_eq!(saved["frame_count"].as_u64(), Some(u64::from(frame)));
            assert_eq!(saved["client_tick"].as_u64(), Some(tick));
        }
        frames.push(frame);
    }
    assert!(frames[1] > frames[0], "later frames count up");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_deferred_capture_reports_the_frame_it_was_captured_on() {
    let mut app = capture_app();
    let dir = std::env::temp_dir().join(format!("cinnabar-deferred-{}", std::process::id()));
    let outcome = request(&mut app, dir.join("deferred.png"));
    let requested = run_frame(&mut app, 40);
    let captured = run_frame(&mut app, 41);
    assert_ne!(requested, captured);
    deliver(&mut app, captured);
    let saved = saved(&outcome);
    assert_eq!(saved["frame_count"].as_u64(), Some(u64::from(captured)));
    assert_eq!(saved["client_tick"].as_u64(), Some(41));
    let _ = std::fs::remove_dir_all(dir);
}

fn red_image() -> Image {
    Image::new_fill(
        bevy::render::render_resource::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
        bevy::render::render_resource::TextureDimension::D2,
        &[255, 0, 0, 255],
        TextureFormat::Rgba8UnormSrgb,
        default(),
    )
}

#[test]
fn a_long_real_time_stall_keeps_one_image() {
    let frame = super::frame(&red_image(), 7, 100_000).unwrap();
    assert_eq!((frame.index, frame.copies), (7, 100_000));
    assert_eq!(
        frame.data.len(),
        2 * 2 * 4,
        "the repeated slots share one image"
    );
}

type Outcome = Result<serde_json::Value, String>;

mod screen_samples;

/// Captures `rounds` frames while the encoder is stalled, requesting a screenshot into
/// `dir` with the last; yields the screenshot's outcome receiver once requested and, after
/// the encoder is released, the recording's final reply and parked count. Runs on its own
/// thread, so an observer blocked on the encoder fails the test's bounded waits instead of
/// hanging it.
fn screenshot_during_stalled_recording(
    fixed_clock: bool,
    rounds: u64,
    dir: std::path::PathBuf,
) -> (
    crossbeam_channel::Receiver<crossbeam_channel::Receiver<Outcome>>,
    crossbeam_channel::Receiver<(Outcome, usize)>,
) {
    let (shot_tx, shot_rx) = crossbeam_channel::bounded(1);
    let (done_tx, done_rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let (release, gate) = crossbeam_channel::bounded::<()>(0);
        let recorder = developer_control::recorder::Recorder::with_encoder(
            developer_control::recorder::VideoSettings {
                path: std::path::PathBuf::from("stalled.mp4"),
                fps: 10,
                codec: video_encode::Codec::H264,
                encoder: video_encode::Encoder::Software,
            },
            move |settings, frames, _| {
                let _ = gate.recv();
                Ok(developer_control::recorder::Summary {
                    path: settings.path.clone(),
                    encoder: settings.encoder,
                    frames: frames.iter().map(|frame| frame.copies).sum(),
                    size: None,
                    filled: 0,
                    interrupted: None,
                })
            },
        )
        .unwrap();
        let mut recording = super::Recording::new(recorder, 10, fixed_clock, None, Duration::ZERO);
        let mut app = capture_app();
        for round in 0..rounds {
            super::capture_frame(app.world_mut(), &mut recording, 1);
            if round + 1 == rounds {
                let _ = shot_tx.send(request(&mut app, dir.join("stalled.png")));
            }
            let frame = run_frame(&mut app, round);
            deliver(&mut app, frame);
        }
        let parked = recording.delivery.parked.lock().unwrap().len();
        drop(release);
        let reply = recording.finalize();
        let _ = done_tx.send((reply, parked));
    });
    (shot_rx, done_rx)
}

/// A per-test screenshot directory, so concurrent tests never remove each other's files.
fn stalled_capture_dir(mode: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "cinnabar-stalled-capture-{mode}-{}",
        std::process::id()
    ))
}

#[test]
fn fixed_clock_captures_never_overtake_a_parked_frame() {
    let (release, gate) = crossbeam_channel::bounded::<()>(0);
    let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let received = std::sync::Arc::clone(&order);
    let recorder = developer_control::recorder::Recorder::with_encoder(
        developer_control::recorder::VideoSettings {
            path: std::path::PathBuf::from("ordered.mp4"),
            fps: 10,
            codec: video_encode::Codec::H264,
            encoder: video_encode::Encoder::Software,
        },
        move |settings, frames, _| {
            let _ = gate.recv();
            let mut count = 0;
            for frame in frames {
                received.lock().unwrap().push(frame.index);
                count += frame.copies;
            }
            Ok(developer_control::recorder::Summary {
                path: settings.path.clone(),
                encoder: settings.encoder,
                frames: count,
                size: None,
                filled: 0,
                interrupted: None,
            })
        },
    )
    .unwrap();
    let mut recording = super::Recording::new(recorder, 10, true, None, Duration::ZERO);
    let capture = |index| super::frame(&red_image(), index, 1);
    // The stalled encoder's queue takes eight captures; the ninth is parked.
    for index in 0..=8 {
        recording.delivery.deliver(capture(index));
    }
    assert_eq!(recording.delivery.parked.lock().unwrap().len(), 1);
    // The encoder catches up before the next update flushes the parked capture.
    drop(release);
    test_time::eventually("the encoder drains its queue", || {
        order.lock().unwrap().len() == 8
    });
    for index in 9..=20 {
        recording.delivery.deliver(capture(index));
    }
    recording.next_index = 21;
    recording.finalize().unwrap();
    assert_eq!(*order.lock().unwrap(), (0..=20).collect::<Vec<_>>());
}

#[test]
fn a_screenshot_answers_while_a_real_time_recording_is_stalled() {
    let rounds = 40;
    let dir = stalled_capture_dir("real-time");
    let (shot, done) = screenshot_during_stalled_recording(false, rounds, dir.clone());
    // The reply arrives once the PNG is on disk, so the directory is only removed after it.
    shot.recv_timeout(test_time::DEFAULT_TIMEOUT)
        .expect("capture blocked before the screenshot was requested")
        .recv_timeout(test_time::DEFAULT_TIMEOUT)
        .expect("the screenshot waited behind the stalled encoder")
        .unwrap();
    let (reply, parked) = done.recv_timeout(test_time::DEFAULT_TIMEOUT).unwrap();
    let _ = std::fs::remove_dir_all(dir);
    let reply = reply.unwrap();
    assert_eq!(parked, 0);
    let dropped = reply["dropped_frames"].as_u64().unwrap();
    assert!(dropped > 0, "{reply}");
    assert_eq!(reply["frames"].as_u64().unwrap() + dropped, rounds);
}

#[test]
fn a_fixed_clock_recording_parks_frames_instead_of_blocking_the_observer() {
    let rounds = 40;
    let dir = stalled_capture_dir("fixed-clock");
    let (shot, done) = screenshot_during_stalled_recording(true, rounds, dir.clone());
    shot.recv_timeout(test_time::DEFAULT_TIMEOUT)
        .expect("capture blocked before the screenshot was requested")
        .recv_timeout(test_time::DEFAULT_TIMEOUT)
        .expect("the screenshot waited behind the stalled encoder")
        .unwrap();
    let (reply, parked) = done.recv_timeout(test_time::DEFAULT_TIMEOUT).unwrap();
    let _ = std::fs::remove_dir_all(dir);
    let reply = reply.unwrap();
    assert!(parked > 0, "the stalled encoder left no frame parked");
    assert_eq!(reply["dropped_frames"].as_u64(), Some(0));
    assert_eq!(
        reply["frames"].as_u64(),
        Some(rounds),
        "fixed clock keeps every frame"
    );
}

#[test]
fn low_fixed_rates_are_not_clamped_by_the_virtual_clock() {
    let mut app = App::new();
    app.add_plugins(TimePlugin)
        .insert_resource(FixedClock(FixedStepClock::new(2).unwrap()))
        .add_systems(Last, step_fixed_clock);
    app.update();
    app.update();
    assert_eq!(
        app.world().resource::<Time>().delta(),
        Duration::from_millis(500)
    );
}

#[test]
fn fixed_clock_advances_game_time_one_interval_per_update() {
    let mut app = App::new();
    app.add_plugins(TimePlugin)
        .insert_resource(FixedClock(FixedStepClock::new(60).unwrap()))
        .add_systems(Last, step_fixed_clock);
    app.update();
    let start = app.world().resource::<Time>().elapsed();
    let mut deltas = Vec::new();
    for _ in 0..60 {
        app.update();
        deltas.push(app.world().resource::<Time>().delta());
        assert_eq!(
            app.world().resource::<Time<Real>>().delta(),
            *deltas.last().unwrap()
        );
    }
    assert_eq!(
        app.world().resource::<Time>().elapsed() - start,
        Duration::from_secs(1)
    );
    assert!(
        deltas
            .iter()
            .all(|delta| delta.as_nanos().abs_diff(16_666_667) <= 1)
    );
}

/// A real-time recording of one captured frame. `encode` is given how many frames reached the
/// encoder and returns how many the video holds.
fn recorded_frame(
    video: &std::path::Path,
    encode: impl FnOnce(u64) -> Result<u64, String> + Send + 'static,
) -> (super::Recording, developer_control::sidecar::SidecarPaths) {
    let recorder = developer_control::recorder::Recorder::with_encoder(
        developer_control::recorder::VideoSettings {
            path: video.to_owned(),
            fps: 60,
            codec: video_encode::Codec::H264,
            encoder: video_encode::Encoder::Software,
        },
        move |settings, frames, _| {
            encode(frames.iter().count() as u64).map(|frames| {
                developer_control::recorder::Summary {
                    path: settings.path.clone(),
                    encoder: settings.encoder,
                    frames,
                    size: Some([1080, 1920]),
                    filled: 0,
                    interrupted: None,
                }
            })
        },
    )
    .unwrap();
    let mut world = World::new();
    world.init_resource::<session_world::ClientWorld>();
    let settings = serde_json::from_value(serde_json::json!({
        "path": video, "fixed_clock": false
    }))
    .unwrap();
    let mut recording =
        super::Recording::new(recorder, 60, false, None, Duration::from_millis(250));
    recording.evidence = Some(super::evidence::Evidence::new(
        &mut world,
        &settings,
        UVec2::new(1080, 1920),
    ));
    recording.delivery.deliver(super::frame(&red_image(), 0, 1));
    recording.next_index = 1;
    (
        recording,
        developer_control::sidecar::SidecarPaths::of(video),
    )
}

fn read_json(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn quitting_mid_recording_still_writes_both_sidecars() {
    let directory = tempfile::tempdir().unwrap();
    let (recording, paths) = recorded_frame(&directory.path().join("clip.mp4"), Ok);
    drop(recording);
    let manifest = read_json(&paths.manifest);
    assert_eq!(manifest["frames"], 1);
    assert_eq!(manifest["server_type"], "none");
    assert_eq!(manifest["verified_realtime"], true);
    assert_eq!(read_json(&paths.events)["events"], serde_json::json!([]));
}

#[test]
fn a_recording_without_a_finished_video_fails_and_is_never_verified() {
    type Encode = fn(u64) -> Result<u64, String>;
    let cases: [(Encode, &str); 2] = [
        (|_| Err("encoder failed".into()), "encoder failed"),
        // Every readback was lost, though the encoder itself saw no error.
        (|_| Ok(0), "no captured frame"),
    ];
    for (encode, expected) in cases {
        let directory = tempfile::tempdir().unwrap();
        let (mut recording, paths) = recorded_frame(&directory.path().join("clip.mp4"), encode);
        let error = recording.finalize().unwrap_err();
        assert!(error.contains(expected), "{error}");
        let manifest = read_json(&paths.manifest);
        assert_eq!(manifest["complete"], false);
        assert_eq!(manifest["verified_realtime"], false);
        assert_eq!(manifest["frames"], 0, "there is no video to hold any");
        assert!(paths.events.is_file());
    }
}

/// A lost readback fails the recording, but its manifest still describes the video there is.
#[test]
fn an_incomplete_manifest_keeps_what_the_encoder_measured() {
    let directory = tempfile::tempdir().unwrap();
    let recorder = developer_control::recorder::Recorder::with_encoder(
        developer_control::recorder::VideoSettings {
            path: directory.path().join("clip.mp4"),
            fps: 60,
            codec: video_encode::Codec::H264,
            encoder: video_encode::Encoder::VideoToolbox,
        },
        |settings, frames, _| {
            frames.iter().for_each(drop);
            Ok(developer_control::recorder::Summary {
                path: settings.path.clone(),
                encoder: video_encode::Encoder::Software,
                frames: 9,
                size: Some([640, 480]),
                filled: 2,
                interrupted: None,
            })
        },
    )
    .unwrap();
    let (mut recording, paths) = recorded_frame(&directory.path().join("clip.mp4"), Ok);
    recording.delivery.sink = recorder.sink();
    recording.recorder = Some(recorder);
    recording.next_index = 12;
    recording.delivery.fail("the readback failed".to_owned());
    assert_eq!(recording.finalize().unwrap_err(), "the readback failed");
    let manifest = read_json(&paths.manifest);
    assert_eq!(manifest["complete"], false);
    assert_eq!(manifest["verified_realtime"], false);
    assert_eq!(manifest["encoder"], "libx264");
    assert_eq!(manifest["frames"], 9);
    assert_eq!(manifest["filled_frames"], 2);
    assert_eq!(manifest["resolution"]["width"], 640);
}

/// A world finishing a stopped recording whose encoder waits for `gate`.
fn finalizing_world(
    video: &std::path::Path,
    gate: crossbeam_channel::Receiver<()>,
) -> (
    World,
    crossbeam_channel::Receiver<Outcome>,
    developer_control::sidecar::SidecarPaths,
) {
    let (mut recording, paths) = recorded_frame(video, move |frames| {
        // Bounded, so a failed assertion cannot leave the recording's drop waiting forever.
        let _ = gate.recv_timeout(test_time::DEFAULT_TIMEOUT);
        Ok(frames)
    });
    let (reply, outcome) = developer_control::server::Reply::channel();
    recording.stopping = Some((Some(reply), std::time::Instant::now()));
    let mut world = World::new();
    world.init_resource::<Time<Virtual>>();
    super::finish(&mut world, recording);
    (world, outcome, paths)
}

/// A second controller could otherwise reuse the path while its video is still being muxed.
#[test]
fn a_recording_cannot_start_until_the_last_one_is_written() {
    let directory = tempfile::tempdir().unwrap();
    let video = directory.path().join("clip.mp4");
    let (release, gate) = crossbeam_channel::bounded(1);
    let (mut world, stopped, _) = finalizing_world(&video, gate);
    assert!(super::unfinished(&world));
    let settings = serde_json::from_value(serde_json::json!({ "path": video })).unwrap();
    let (reply, refused) = developer_control::server::Reply::channel();
    super::pending::request(&mut world, settings, reply);
    let error = refused.try_recv().unwrap().unwrap_err();
    assert!(error.contains("still being written"), "{error}");
    release.send(()).unwrap();
    stopped
        .recv_timeout(test_time::DEFAULT_TIMEOUT)
        .unwrap()
        .unwrap();
    assert!(
        !super::unfinished(&world),
        "the reply means the path is free"
    );
}

/// Leaving the app drops the world, which must outlast the files being written.
#[test]
fn quitting_waits_for_a_stopped_recording_to_be_written() {
    let directory = tempfile::tempdir().unwrap();
    let (release, gate) = crossbeam_channel::bounded(1);
    let (world, _stopped, paths) = finalizing_world(&directory.path().join("clip.mp4"), gate);
    let (dropping, started) = crossbeam_channel::bounded(1);
    let quit = std::thread::spawn(move || {
        dropping.send(()).unwrap();
        drop(world);
        paths.manifest.is_file() && paths.events.is_file()
    });
    started.recv().unwrap();
    release.send(()).unwrap();
    assert!(quit.join().unwrap(), "the client left before the manifests");
}

/// An app that can quit, holding `world`'s recording state.
fn quitting_app(directory: &std::path::Path) -> App {
    let mut app = App::new();
    let server = developer_control::server::ControlServer::start(&directory.join("endpoint.json"));
    app.insert_resource(crate::developer_control::Control {
        server: server.unwrap(),
    })
    .init_resource::<Time<Virtual>>();
    app
}

fn send_quit(app: &mut App) -> serde_json::Value {
    let (reply, outcome) = developer_control::server::Reply::channel();
    let command = developer_control::protocol::Command::Quit;
    crate::developer_control::dispatch_pending(
        app.world_mut(),
        vec![developer_control::server::Pending { command, reply }],
    );
    outcome.try_recv().unwrap().unwrap()
}

/// Exiting arms a watchdog that ends the process within two seconds, so a quit must hold its
/// exit until the video and manifests are complete, whether or not it was already stopped.
#[test]
fn quitting_exits_only_after_an_unfinished_recording_is_written() {
    for already_stopping in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let (release, gate) = crossbeam_channel::bounded(1);
        let (mut recording, paths) =
            recorded_frame(&directory.path().join("clip.mp4"), move |frames| {
                let _ = gate.recv_timeout(test_time::DEFAULT_TIMEOUT);
                Ok(frames)
            });
        let mut app = quitting_app(directory.path());
        if already_stopping {
            let (reply, _stopped) = developer_control::server::Reply::channel();
            recording.stopping = Some((Some(reply), std::time::Instant::now()));
            super::finish(app.world_mut(), recording);
        } else {
            app.insert_resource(recording);
        }
        let reply = send_quit(&mut app);
        assert_eq!(reply["finishing_recording"], true);
        for _ in 0..3 {
            crate::developer_control::dispatch(app.world_mut());
            super::record_frame(app.world_mut());
            assert_eq!(app.should_exit(), None, "stopping: {already_stopping}");
        }
        let (reply, refused) = developer_control::server::Reply::channel();
        let settings = serde_json::from_value(serde_json::json!({ "path": "next.mp4" })).unwrap();
        super::pending::request(app.world_mut(), settings, reply);
        let error = refused.try_recv().unwrap().unwrap_err();
        assert!(error.contains("quitting"), "{error}");
        release.send(()).unwrap();
        test_time::eventually("the recording is written", || {
            !super::unfinished(app.world())
        });
        assert_eq!(read_json(&paths.manifest)["complete"], true);
        crate::developer_control::dispatch(app.world_mut());
        assert_eq!(app.should_exit(), Some(AppExit::Success));
    }
}

#[test]
fn quitting_without_a_recording_exits_at_once() {
    let directory = tempfile::tempdir().unwrap();
    let mut app = quitting_app(directory.path());
    assert_eq!(send_quit(&mut app)["finishing_recording"], false);
    crate::developer_control::dispatch(app.world_mut());
    assert_eq!(app.should_exit(), Some(AppExit::Success));
}
