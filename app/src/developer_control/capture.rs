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
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use bevy::{prelude::*, render::render_resource::TextureFormat, time::TimeUpdateStrategy};
use developer_control::{
    clock::{FixedStepClock, RealTimePacer},
    protocol::RecordSettings,
    recorder::{Frame, FrameSink, Recorder, Summary, VideoSettings, mux_audio},
    server::Reply,
    sidecar::{Outcome, SidecarPaths},
    wav::{WavFile, WavWriter, samples_for_frame},
};
use serde_json::{Value, json};
use video_encode::{Encoder, PixelLayout};

use client_audio::named_audio::{AudioDevice, CAPTURE_CHANNELS, CaptureMixer};

use crate::hud_tools::{FrameCapture, FrameCaptureSet};

mod evidence;
pub(super) mod pending;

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
    /// When it was asked to stop, and by which controller; quitting asks without one.
    stopping: Option<(Option<Reply>, Instant)>,
    /// A fixed clock lifted the frame-rate cadence, which stopping restores.
    lifted_cadence: bool,
    previous_max_delta: Duration,
    evidence: Option<evidence::Evidence>,
    /// The window's own physical size, restored after recording at another.
    restore_size: Option<UVec2>,
}

// A recording may start in the menu and span several sessions.
impl session_scope::ProcessScoped for Recording {}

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
            evidence: None,
            restore_size: None,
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

/// A stopped recording whose files are still being written. Dropping it waits for them, so
/// quitting never cuts one short.
#[derive(Resource)]
struct Finalizing {
    /// Set before the reply, so a controller that has it can record again at once.
    done: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl session_scope::ProcessScoped for Finalizing {}

impl Finalizing {
    fn start(mut recording: Recording, reply: Option<Reply>) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let worker = std::thread::spawn(move || {
            let outcome = recording.finalize();
            finished.store(true, Ordering::Release);
            match (reply, outcome) {
                (Some(reply), outcome) => reply.send(outcome),
                (None, Err(error)) => warn!("developer recording: finishing failed: {error}"),
                (None, Ok(_)) => {}
            }
        });
        Self {
            done,
            worker: Some(worker),
        }
    }
}

impl Drop for Finalizing {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn finalizing(world: &World) -> bool {
    world
        .get_resource::<Finalizing>()
        .is_some_and(|finalizing| !finalizing.done.load(Ordering::Acquire))
}

fn unfinished(world: &World) -> bool {
    world.contains_resource::<Recording>() || finalizing(world)
}

/// A controller asked the client to quit; it exits once nothing is left to write.
#[derive(Resource)]
struct Quitting;

impl session_scope::ProcessScoped for Quitting {}

/// Stops any recording and quits once its files are written; returns whether there are any.
pub(super) fn quit(world: &mut World) -> bool {
    pending::cancel(world, "the client is quitting");
    if let Some(mut recording) = world.get_resource_mut::<Recording>()
        && recording.stopping.is_none()
    {
        recording.stopping = Some((None, Instant::now()));
    }
    world.insert_resource(Quitting);
    unfinished(world)
}

/// Exits for [`quit`]. Not before the files are written, since exiting starts the shutdown
/// watchdog, which ends the process after two seconds whatever is still running.
pub(super) fn exit_when_written(world: &mut World) {
    if world.contains_resource::<Quitting>() && !unfinished(world) {
        world.write_message(AppExit::Success);
    }
}

/// Present for a fixed-clock recording: each update sets the next frame's exact time step.
#[derive(Resource)]
struct FixedClock(FixedStepClock);

pub(super) fn configure(app: &mut App) {
    app.init_resource::<FrameTicks>().add_systems(
        Last,
        (
            (pending::advance, record_frame, step_fixed_clock)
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

/// Starts recording with this frame; its captures are `size` physical pixels. Audio is diverted
/// last, once nothing can fail any more.
fn begin(
    world: &mut World,
    settings: &RecordSettings,
    encoder: Encoder,
    size: UVec2,
    restore_size: Option<UVec2>,
) -> Result<Value, String> {
    // The encoder probe and the resize took a while, so the destination may have changed.
    settings.validate()?;
    let clock = if settings.fixed_clock {
        Some(FixedStepClock::new(settings.fps).ok_or("fps must be positive")?)
    } else {
        None
    };
    let recorder = Recorder::start(VideoSettings {
        path: settings.path.clone(),
        fps: settings.fps,
        codec: settings.codec,
        encoder,
    })?;
    let wav = settings
        .audio_path()
        .map(|path| WavFile::open(&path).map_err(|error| format!("{}: {error}", path.display())))
        .transpose()?;
    SidecarPaths::of(&settings.path)
        .clear(&settings.path)
        .map_err(|error| format!("remove the earlier recording: {error}"))?;
    let audio = wav
        .map(|wav| wav.begin(CAPTURE_CHANNELS, client_audio::audio::OUTPUT_RATE))
        .transpose()
        .map_err(|error| format!("start the audio file: {error}"))?
        .zip(world.get_non_send_mut::<AudioDevice>())
        .map(|(wav, mut device)| AudioCapture {
            mixer: Mutex::new(device.start_capture()),
            wav,
            frames: 0,
        });
    let fixed_clock = clock.is_some();
    let lifted_cadence = fixed_clock
        && world
            .get_resource_mut::<crate::frame_pacing::FramePacingRuntime>()
            .map(|mut pacing| pacing.set_suspended(true))
            .is_some();
    let summary = json!({
        "path": settings.path,
        "fps": settings.fps,
        "size": size.to_array(),
        "encoder": encoder.ffmpeg_name(settings.codec),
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
    recording.restore_size = restore_size;
    recording.evidence = Some(evidence::Evidence::new(world, settings, size));
    world.insert_resource(recording);
    Ok(summary)
}

pub(super) fn stop(world: &mut World, reply: Reply) {
    if world.contains_resource::<pending::PendingRecording>() {
        reply.send(Err("the recording has not begun yet".into()));
        return;
    }
    match world.get_resource_mut::<Recording>() {
        Some(mut recording) if recording.stopping.is_none() => {
            recording.stopping = Some((Some(reply), Instant::now()));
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
    if let Some(evidence) = recording.evidence.as_mut() {
        evidence.watch_combat(world);
        if !recording.fixed_clock {
            evidence.record_frame_time(world);
        }
        if copies > 0 {
            evidence.observe(world, recording.next_index);
        }
    }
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
    if let Some(size) = recording.restore_size.take() {
        pending::set_window_size(world, size);
    }
    let Some((reply, _)) = recording.stopping.take() else {
        return;
    };
    world.insert_resource(Finalizing::start(recording, reply));
}

impl Recording {
    /// Closes the stream, finishes the WAV and the MP4, muxes them and writes the sidecars.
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
        let settings = recorder
            .as_ref()
            .map(|recorder| recorder.settings().clone());
        let scheduled = self.next_index;
        let Completion {
            summary,
            wav,
            mut errors,
        } = complete_recording(
            failure,
            audio,
            || {
                recorder
                    .ok_or_else(|| "the recording had no encoder".to_owned())?
                    .finish(scheduled)
            },
            mux_audio,
        );
        let dropped = self.delivery.dropped.load(Ordering::Relaxed);
        let manifests = self
            .evidence
            .take()
            .zip(settings.as_ref())
            .map(|(evidence, settings)| {
                let summary = summary.as_ref();
                let outcome = Outcome {
                    encoder: summary.map_or(settings.encoder, |summary| summary.encoder),
                    size: summary
                        .and_then(|summary| summary.size)
                        .unwrap_or(evidence.size()),
                    frames: summary.map_or(0, |summary| summary.frames),
                    dropped_frames: dropped,
                    filled_frames: summary.map_or(0, |summary| summary.filled),
                    complete: errors.is_empty(),
                };
                evidence.write(&settings.path, outcome)
            });
        let manifests = manifests.transpose().unwrap_or_else(|error| {
            errors.push(error);
            // The video itself may be fine, so say where it is.
            errors.extend(
                summary
                    .as_ref()
                    .map(|summary| format!("the video is at {}", summary.path.display())),
            );
            None
        });
        let Some(summary) = summary.filter(|_| errors.is_empty()) else {
            return Err(errors.join("; "));
        };
        if settings.is_some_and(|settings| settings.encoder != summary.encoder) {
            warn!("developer recording: the hardware encoder failed to start; used software");
        }
        if dropped > 0 || summary.filled > 0 {
            warn!(
                dropped,
                filled = summary.filled,
                "developer recording: the encoder fell behind; missing frames repeat the previous one"
            );
        }
        let mut reply = json!({
            "path": summary.path,
            "frames": summary.frames,
            "size": summary.size.map(video_encode::encoded_size),
            "fixed_clock": self.fixed_clock,
            "dropped_frames": dropped,
            "filled_frames": summary.filled,
            "audio": wav,
        });
        if let Some(written) = manifests {
            reply["encoder"] = json!(written.encoder);
            reply["verified_realtime"] = json!(written.verified_realtime);
            reply["manifest"] = json!(written.paths.manifest);
            reply["events"] = json!(written.paths.events);
        }
        Ok(reply)
    }
}

/// What finishing left: the encoder's measurements survive every other failure.
struct Completion {
    summary: Option<Summary>,
    wav: Option<PathBuf>,
    errors: Vec<String>,
}

/// Joins the encoder even after capture or audio failure, then muxes what audio there is into
/// the video it left.
fn complete_recording(
    failure: Option<String>,
    audio: Result<Option<PathBuf>, String>,
    finish: impl FnOnce() -> Result<Summary, String>,
    mux: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Completion {
    let mut errors: Vec<_> = failure.into_iter().collect();
    let wav = match audio {
        Ok(path) => path,
        Err(error) => {
            errors.push(error);
            None
        }
    };
    let summary = match finish() {
        Ok(summary) => Some(summary),
        Err(error) => {
            errors.push(error);
            None
        }
    };
    if let Some(summary) = &summary {
        errors.extend(summary.interrupted.clone());
        if let Some(wav) = &wav {
            errors.extend(mux(&summary.path, wav).err());
        }
    }
    Completion {
        summary,
        wav,
        errors,
    }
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
mod tests;
