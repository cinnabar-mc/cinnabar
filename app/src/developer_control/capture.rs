//! Screenshots and recordings. A fixed-clock recording steps game time exactly 1/fps per
//! rendered frame and captures every frame, so the video is smooth however slow rendering is.
//! The shared readback observer never waits on the encoder, so screenshots answer however far
//! a recording falls behind: a real-time capture the encoder has no room for is dropped (the
//! video repeats the previous frame), and a fixed-clock one is parked until the next update,
//! which waits for room before the game advances.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bevy::{prelude::*, render::render_resource::TextureFormat, time::TimeUpdateStrategy};
use developer_control::{
    clock::{FixedStepClock, RealTimePacer},
    protocol::RecordSettings,
    recorder::{Frame, FrameSink, PixelLayout, Recorder, Summary, VideoSettings},
    server::Reply,
    wav::{WavWriter, samples_for_frame},
};
use serde_json::{Value, json};

use client_audio::named_audio::{AudioDevice, CAPTURE_CHANNELS, CaptureMixer};

use crate::hud_tools::{FrameCapture, FrameCaptureSet};

/// How long a stopping recording waits for in-flight GPU readbacks.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

struct AudioCapture {
    mixer: Mutex<CaptureMixer>,
    wav: WavWriter,
    frames: u64,
}

#[derive(Resource)]
pub(super) struct Recording {
    recorder: Option<Recorder>,
    delivery: Delivery,
    fps: u32,
    fixed_clock: bool,
    pacer: RealTimePacer,
    started: Instant,
    next_index: u64,
    outstanding: Arc<AtomicU64>,
    audio: Option<AudioCapture>,
    stopping: Option<(Reply, Instant)>,
    /// A fixed clock lifted the frame-rate cadence, which stopping restores.
    lifted_cadence: bool,
    previous_max_delta: Duration,
}

impl Recording {
    fn new(
        recorder: Recorder,
        fps: u32,
        fixed_clock: bool,
        audio: Option<AudioCapture>,
        previous_max_delta: Duration,
    ) -> Self {
        Self {
            delivery: Delivery {
                sink: recorder.sink(),
                fixed_clock,
                parked: Arc::default(),
                dropped: Arc::default(),
                failure: Arc::default(),
            },
            recorder: Some(recorder),
            fps,
            fixed_clock,
            pacer: RealTimePacer::new(fps),
            started: Instant::now(),
            next_index: 0,
            outstanding: Arc::default(),
            audio,
            stopping: None,
            lifted_cadence: false,
            previous_max_delta,
        }
    }

    pub(super) fn summary(&self) -> Value {
        json!({
            "path": self.recorder.as_ref().map(|recorder| recorder.settings().path.clone()),
            "fps": self.fps,
            "fixed_clock": self.fixed_clock,
            "frames": self.next_index,
            "dropped_frames": self.delivery.dropped.load(Ordering::Relaxed),
            "audio": self.audio.is_some(),
            "stopping": self.stopping.is_some(),
        })
    }
}

/// Present for a fixed-clock recording: each update sets the next frame's exact time step.
#[derive(Resource)]
struct FixedClock(FixedStepClock);

pub(super) fn configure(app: &mut App) {
    app.init_resource::<FrameTicks>().add_systems(
        Last,
        (
            (record_frame, step_fixed_clock)
                .chain()
                .before(FrameCaptureSet),
            super::screen_samples::sample_frame
                .before(FrameCaptureSet)
                .before(bevy::diagnostic::update_frame_count),
            record_frame_tick.before(bevy::diagnostic::update_frame_count),
        ),
    );
}

fn step_fixed_clock(
    clock: Option<ResMut<FixedClock>>,
    mut strategy: ResMut<TimeUpdateStrategy>,
    mut virtual_time: ResMut<Time<Virtual>>,
) {
    if let Some(mut clock) = clock {
        let step = clock.0.step();
        // Below 4 fps a frame outlasts the virtual clock's 250 ms clamp; `finish` restores it.
        if virtual_time.max_delta() < step {
            virtual_time.set_max_delta(step);
        }
        *strategy = TimeUpdateStrategy::ManualDuration(step);
    }
}

/// How many recent frames keep their movement tick: far more than a readback takes to arrive.
const TRACKED_FRAMES: usize = 256;

/// The last movement tick each recent frame drew, by its `frame_count`, shared with screenshot
/// replies that learn their frame only once the readback arrives.
#[derive(Resource, Clone, Default)]
struct FrameTicks(Arc<Mutex<VecDeque<(u32, u64)>>>);

impl FrameTicks {
    fn tick(&self, frame: u32) -> Option<u64> {
        let ticks = self.0.lock().ok()?;
        ticks
            .iter()
            .rev()
            .find(|(drawn, _)| *drawn == frame)
            .map(|(_, tick)| *tick)
    }
}

fn record_frame_tick(
    ticks: Res<FrameTicks>,
    frame: Res<bevy::diagnostic::FrameCount>,
    movement: Res<client_interaction::movement::MovementTicker>,
) {
    let Ok(mut ticks) = ticks.0.lock() else {
        return;
    };
    if ticks.len() == TRACKED_FRAMES {
        ticks.pop_front();
    }
    ticks.push_back((frame.0, movement.completed_tick()));
}

/// Saves the frame that serves this request as a PNG, replying once it is on disk. The reply
/// names that frame by the `frame_count` `state` reports during it and the last movement tick it
/// drew; when the renderer cannot capture right away, a later frame serves the request.
pub(super) fn screenshot(world: &mut World, path: PathBuf, reply: Reply) {
    let ticks = world.resource::<FrameTicks>().clone();
    let mut capture = world.resource_mut::<FrameCapture>();
    capture.request_captured(move |captured| {
        let image = captured.image.clone();
        let frame_count = captured.frame_count;
        let client_tick = ticks.tick(frame_count);
        std::thread::spawn(move || {
            let outcome = client_tick
                .ok_or_else(|| format!("frame {frame_count} is too old to name its tick"))
                .and_then(|client_tick| {
                    crate::hud_tools::write_png(image, &path).map(|_| {
                        json!({
                            "path": path,
                            "frame_count": frame_count,
                            "client_tick": client_tick,
                        })
                    })
                });
            reply.send(outcome);
        });
    });
}

pub(super) fn start(world: &mut World, settings: &RecordSettings) -> Result<Value, String> {
    if world.contains_resource::<Recording>() {
        return Err("a recording is already running; stop it first".into());
    }
    let clock = if settings.fixed_clock {
        Some(FixedStepClock::new(settings.fps).ok_or("fps must be positive")?)
    } else {
        None
    };
    let recorder = Recorder::start(VideoSettings {
        path: settings.path.clone(),
        fps: settings.fps,
        codec: settings.codec,
    })?;
    let audio = if settings.audio {
        let wav_path = settings.path.with_extension("wav");
        let wav = WavWriter::create(
            &wav_path,
            CAPTURE_CHANNELS,
            client_audio::audio::OUTPUT_RATE,
        )
        .map_err(|error| format!("{}: {error}", wav_path.display()))?;
        world
            .get_non_send_mut::<AudioDevice>()
            .map(|mut device| AudioCapture {
                mixer: Mutex::new(device.start_capture()),
                wav,
                frames: 0,
            })
    } else {
        None
    };
    let fixed_clock = clock.is_some();
    let lifted_cadence = fixed_clock
        && world
            .get_resource_mut::<crate::frame_pacing::FramePacingRuntime>()
            .map(|mut pacing| pacing.set_suspended(true))
            .is_some();
    let summary = json!({
        "path": settings.path,
        "fps": settings.fps,
        "fixed_clock": fixed_clock,
        "audio": audio.is_some(),
    });
    if let Some(clock) = clock {
        world.insert_resource(FixedClock(clock));
    }
    let previous_max_delta = world.resource::<Time<Virtual>>().max_delta();
    let mut recording = Recording::new(
        recorder,
        settings.fps,
        fixed_clock,
        audio,
        previous_max_delta,
    );
    recording.lifted_cadence = lifted_cadence;
    world.insert_resource(recording);
    Ok(summary)
}

pub(super) fn stop(world: &mut World, reply: Reply) {
    match world.get_resource_mut::<Recording>() {
        Some(mut recording) if recording.stopping.is_none() => {
            recording.stopping = Some((reply, Instant::now()));
        }
        Some(_) => reply.send(Err("the recording is already stopping".into())),
        None => reply.send(Err("no recording is running".into())),
    }
}

fn record_frame(world: &mut World) {
    let Some(mut recording) = world.remove_resource::<Recording>() else {
        return;
    };
    if let Some((_, since)) = &recording.stopping {
        let drained = recording.outstanding.load(Ordering::Acquire) == 0;
        if drained || since.elapsed() >= DRAIN_TIMEOUT {
            finish(world, recording);
        } else {
            world.insert_resource(recording);
        }
        return;
    }
    let copies = if recording.fixed_clock {
        // Fixed-clock backpressure: the game advances only once the encoder has room.
        recording.delivery.flush_parked();
        1
    } else {
        recording.pacer.frames_for(recording.started.elapsed())
    };
    if copies > 0 {
        capture_frame(world, &mut recording, copies);
        if let Some(audio) = recording.audio.as_mut() {
            pull_audio(audio, recording.fps, copies);
        }
    }
    world.insert_resource(recording);
}

fn capture_frame(world: &mut World, recording: &mut Recording, copies: u64) {
    let first = recording.next_index;
    recording.next_index += copies;
    let pending = InFlight::new(&recording.outstanding);
    let delivery = recording.delivery.clone();
    world.resource_mut::<FrameCapture>().request(move |image| {
        delivery.deliver(frame(image, first, copies));
        drop(pending);
    });
}

/// Hands readbacks to the encoder from the shared capture observer without ever waiting.
#[derive(Clone)]
struct Delivery {
    sink: FrameSink,
    fixed_clock: bool,
    /// Fixed-clock captures the encoder had no room for, flushed by the next update. Once
    /// anything is parked, later captures queue behind it so none overtakes a parked frame.
    parked: Arc<Mutex<VecDeque<Frame>>>,
    /// Real-time video slots dropped while the encoder was behind.
    dropped: Arc<AtomicU64>,
    failure: Arc<Mutex<Option<String>>>,
}

impl Delivery {
    fn deliver(&self, frame: Result<Frame, String>) {
        if self.fixed_clock {
            return self.deliver_in_order(frame);
        }
        match frame.and_then(|frame| self.sink.try_push(frame)) {
            Ok(None) => {}
            Ok(Some(frame)) => {
                if self.dropped.fetch_add(frame.copies, Ordering::Relaxed) == 0 {
                    warn!("developer recording: the encoder is behind; dropping real-time frames");
                }
            }
            Err(error) => self.fail(error),
        }
    }

    /// Queues a fixed-clock capture without waiting, behind any parked capture.
    fn deliver_in_order(&self, frame: Result<Frame, String>) {
        let Ok(mut parked) = self.parked.lock() else {
            return;
        };
        let pushed = frame.and_then(|frame| {
            if parked.is_empty() {
                self.sink.try_push(frame)
            } else {
                Ok(Some(frame))
            }
        });
        match pushed {
            Ok(None) => {}
            Ok(Some(frame)) => parked.push_back(frame),
            Err(error) => {
                drop(parked);
                self.fail(error);
            }
        }
    }

    /// Waits for the encoder to accept every parked capture, in capture order.
    fn flush_parked(&self) {
        loop {
            let Some(frame) = self
                .parked
                .lock()
                .ok()
                .and_then(|mut parked| parked.pop_front())
            else {
                return;
            };
            if let Err(error) = self.sink.push(frame) {
                self.fail(error);
            }
        }
    }

    fn fail(&self, error: String) {
        if let Ok(mut failure) = self.failure.lock() {
            failure.get_or_insert(error);
        }
    }
}

/// Counts a requested readback until it is served or dropped unserved.
struct InFlight(Arc<AtomicU64>);

impl InFlight {
    fn new(outstanding: &Arc<AtomicU64>) -> Self {
        outstanding.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(outstanding))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One capture filling `copies` consecutive video slots; real-time pacing repeats a slow frame
/// without copying its pixels again.
fn frame(image: &Image, index: u64, copies: u64) -> Result<Frame, String> {
    let layout = match image.texture_descriptor.format {
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => PixelLayout::Bgra,
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => PixelLayout::Rgba,
        other => return Err(format!("cannot record a {other:?} surface")),
    };
    let size = [image.width(), image.height()];
    let data = image.data.as_ref().ok_or("the capture has no pixel data")?;
    Ok(Frame {
        index,
        copies,
        size,
        layout,
        data: Arc::from(data.as_slice()),
    })
}

fn pull_audio(audio: &mut AudioCapture, fps: u32, copies: u64) {
    let Ok(mut mixer) = audio.mixer.lock() else {
        return;
    };
    let rate = client_audio::audio::OUTPUT_RATE;
    for _ in 0..copies {
        let count = samples_for_frame(rate, CAPTURE_CHANNELS, fps, audio.frames);
        audio.frames += 1;
        // An empty mixer yields nothing; silence keeps the track aligned with the video.
        let samples = (0..count).map(|_| mixer.next().unwrap_or(0.0));
        if let Err(error) = audio.wav.write(samples) {
            warn!("developer recording: audio write failed: {error}");
        }
    }
}

fn finish(world: &mut World, mut recording: Recording) {
    world.remove_resource::<FixedClock>();
    world.insert_resource(TimeUpdateStrategy::Automatic);
    world
        .resource_mut::<Time<Virtual>>()
        .set_max_delta(recording.previous_max_delta);
    if std::mem::take(&mut recording.lifted_cadence)
        && let Some(mut pacing) =
            world.get_resource_mut::<crate::frame_pacing::FramePacingRuntime>()
    {
        pacing.set_suspended(false);
    }
    if recording.audio.is_some()
        && let Some(mut device) = world.get_non_send_mut::<AudioDevice>()
    {
        device.stop_capture();
    }
    let Some((reply, _)) = recording.stopping.take() else {
        return;
    };
    std::thread::spawn(move || {
        let mut recording = recording;
        reply.send(recording.finalize());
    });
}

impl Recording {
    /// Closes the stream, finishes the WAV and the MP4, and muxes them.
    fn finalize(&mut self) -> Result<Value, String> {
        self.delivery.flush_parked();
        let failure = self.delivery.failure.lock().ok().and_then(|mut f| f.take());
        let audio = self
            .audio
            .take()
            .map(|audio| {
                let path = audio.wav.path().to_owned();
                audio
                    .wav
                    .finish()
                    .map_err(|error| format!("finish audio {}: {error}", path.display()))
            })
            .transpose();
        let recorder = self.recorder.take();
        let scheduled = self.next_index;
        let (summary, wav) = complete_recording(failure, audio, |wav| {
            recorder
                .ok_or_else(|| "the recording had no encoder".to_owned())?
                .finish(scheduled, wav)
        })?;
        let dropped = self.delivery.dropped.load(Ordering::Relaxed);
        if dropped > 0 || summary.filled > 0 {
            warn!(
                dropped,
                filled = summary.filled,
                "developer recording: the encoder fell behind; missing frames repeat the previous one"
            );
        }
        Ok(json!({
            "path": summary.path,
            "frames": summary.frames,
            "size": summary.size,
            "fixed_clock": self.fixed_clock,
            "dropped_frames": dropped,
            "filled_frames": summary.filled,
            "audio": wav,
        }))
    }
}

/// Joins the encoder even after capture or audio failure and retains every completion error.
fn complete_recording(
    failure: Option<String>,
    audio: Result<Option<PathBuf>, String>,
    finish: impl FnOnce(Option<&Path>) -> Result<Summary, String>,
) -> Result<(Summary, Option<PathBuf>), String> {
    let mut errors: Vec<_> = failure.into_iter().collect();
    let wav = match audio {
        Ok(path) => path,
        Err(error) => {
            errors.push(error);
            None
        }
    };
    let result = finish(wav.as_deref());
    if let Err(error) = &result {
        errors.push(error.clone());
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    result.map(|summary| (summary, wav))
}

#[cfg(test)]
#[path = "capture/finalize_tests.rs"]
mod finalize_tests;

/// Quitting mid-recording still leaves a playable file instead of wedging shutdown.
impl Drop for Recording {
    fn drop(&mut self) {
        if self.recorder.is_some()
            && let Err(error) = self.finalize()
        {
            warn!("developer recording: finishing on shutdown failed: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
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

    fn hidden_capture_app() -> App {
        let mut app = capture_app();
        let world = app.world_mut();
        world.init_resource::<Assets<Image>>();
        world.spawn((
            bevy::window::PrimaryWindow,
            Window {
                visible: false,
                ..default()
            },
        ));
        world.spawn((
            client_presentation::camera::FlyCamera::default(),
            bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Primary),
        ));
        app
    }

    fn start_screen_samples(app: &mut App) -> crossbeam_channel::Receiver<Outcome> {
        let (reply, outcome) = developer_control::server::Reply::channel();
        super::super::screen_samples::start(app.world_mut(), [50, 0, 100, 100], 8, 8, None, reply);
        outcome
    }

    #[test]
    fn screen_samples_keep_a_single_swing_frame_with_late_readbacks() {
        let mut app = hidden_capture_app();
        run_frame(&mut app, 40);
        let outcome = start_screen_samples(&mut app);
        let frames = [41, 44, 44, 48].map(|tick| run_frame(&mut app, tick));
        run_frame(&mut app, 49);
        assert!(outcome.is_empty());

        let mut screenshots = app.world_mut().query_filtered::<Entity, With<Screenshot>>();
        let entities: Vec<_> = screenshots.iter(app.world()).collect();
        assert_eq!(entities.len(), frames.len());
        for (index, (entity, frame)) in entities.into_iter().zip(frames).enumerate().rev() {
            let mut image = red_image();
            if index == 1 {
                let data = image.data.as_mut().unwrap();
                data[4..8].copy_from_slice(&[20, 13, 0, 255]);
                data[12..16].copy_from_slice(&[20, 0, 13, 255]);
            }
            deliver_image(&mut app, entity, frame, image);
        }
        run_frame(&mut app, 50);
        let result = outcome.try_recv().unwrap().unwrap();
        assert_eq!(
            result,
            serde_json::json!({
                "start_tick": 40,
                "end_tick": 48,
                "frames": [
                    {"frame_count": frames[0], "client_tick": 41, "dominant_rgb": [2, 0, 0]},
                    {"frame_count": frames[1], "client_tick": 44, "dominant_rgb": [0, 0, 0]},
                    {"frame_count": frames[2], "client_tick": 44, "dominant_rgb": [2, 0, 0]},
                    {"frame_count": frames[3], "client_tick": 48, "dominant_rgb": [2, 0, 0]},
                ],
            }),
        );
    }

    #[test]
    fn screen_samples_fail_if_the_renderer_substitutes_a_later_frame() {
        let mut app = hidden_capture_app();
        run_frame(&mut app, 40);
        let outcome = start_screen_samples(&mut app);
        let scheduled = run_frame(&mut app, 44);
        deliver(&mut app, scheduled.wrapping_add(1));
        run_frame(&mut app, 49);
        assert!(
            outcome
                .try_recv()
                .unwrap()
                .unwrap_err()
                .contains("missed screen sample")
        );
    }

    #[test]
    fn screen_samples_refuse_visible_or_retired_sessions() {
        let mut visible = capture_app();
        run_frame(&mut visible, 40);
        assert_eq!(
            start_screen_samples(&mut visible).try_recv().unwrap(),
            Err("sample_screen needs a hidden render target".into())
        );

        let mut retired = hidden_capture_app();
        run_frame(&mut retired, 40);
        let active = start_screen_samples(&mut retired);
        retired
            .world_mut()
            .resource_mut::<MovementTicker>()
            .deactivate();
        retired.update();
        assert_eq!(
            active.try_recv().unwrap(),
            Err("movement session changed during screen sampling".into())
        );
        assert_eq!(
            start_screen_samples(&mut retired).try_recv().unwrap(),
            Err("sample_screen needs an active movement session".into())
        );
    }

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
                    codec: developer_control::recorder::Codec::H264,
                },
                move |settings, frames, _| {
                    let _ = gate.recv();
                    Ok(developer_control::recorder::Summary {
                        path: settings.path.clone(),
                        frames: frames.iter().map(|frame| frame.copies).sum(),
                        size: None,
                        filled: 0,
                    })
                },
            )
            .unwrap();
            let mut recording =
                super::Recording::new(recorder, 10, fixed_clock, None, Duration::ZERO);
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
                codec: developer_control::recorder::Codec::H264,
            },
            move |settings, frames, _| {
                let _ = gate.recv();
                for frame in frames {
                    received.lock().unwrap().push(frame.index);
                }
                Ok(developer_control::recorder::Summary {
                    path: settings.path.clone(),
                    frames: 0,
                    size: None,
                    filled: 0,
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
}
