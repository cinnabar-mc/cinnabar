//! Admits fresh input after frame handoff using the requested cadence and predicted CPU/GPU work.

use bevy::prelude::IntoScheduleConfigs;
mod frame_time;
#[cfg(any(target_os = "macos", target_os = "windows", test))]
mod gpu;
mod reflex;
mod wait;

pub use frame_time::drain_rendered_frame_time;
pub use reflex::ReflexPacing;

use std::{
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Waker},
    time::{Duration, Instant},
};

#[cfg(test)]
use bevy::{
    app::MainScheduleOrder,
    ecs::schedule::ScheduleLabel,
    prelude::{First, Fixed, FixedUpdate, Last, PreUpdate, Real, Time, Update},
};
use bevy::{
    ecs::schedule::MainThreadExecutor,
    prelude::{App, Plugin, Res, ResMut, Resource, World},
    render::{
        Render, RenderApp, RenderSystems,
        pipelined_rendering::RenderExtractApp,
        renderer::{FrameTailOnRenderThread, RenderFrameTail},
    },
};
use render_model::{Cadence, FrameRate};

use render_scene::{RuntimeStage, RuntimeStageProfiler};
#[cfg(any(windows, test))]
use {
    crate::gpu_timing::queue_pacing::queue_clock_available,
    bevy::render::renderer::RenderAdapterInfo,
};

/// `0` keeps measuring input age but never delays an update for render completion.
const PACING_ENV: &str = "CINNABAR_INPUT_PACING";

/// Time the next update reaches the handoff ahead of render completion.
pub(crate) const MARGIN: Duration = Duration::from_micros(1_000);
/// Longest render-completion delay; a stalled render thread never holds input for longer.
const MAX_DELAY: Duration = Duration::from_millis(50);
const HISTORY: usize = 32;
/// Samples of each duration needed before any delay is predicted.
const MIN_SAMPLES: usize = 8;
/// Typical durations; the margin absorbs ordinary jitter on both sides.
const MEDIAN: usize = HISTORY / 2;
/// Slow samples in a row that mean a lasting slowdown; a compositor or driver hiccup is shorter.
const SUSTAINED: usize = 6;
/// Spin before a focused desktop deadline: starts here, then covers recent sleep overshoot.
const INITIAL_SPIN: Duration = Duration::from_micros(200);
const MIN_SPIN: Duration = Duration::from_micros(50);
const MAX_SPIN: Duration = Duration::from_micros(500);
const SPIN_HEADROOM: Duration = Duration::from_micros(25);
/// Final sleeps whose overshoot sets the spin.
const OVERSHOOT_WINDOW: usize = 256;
/// Largest overshoots of a full window the spin leaves uncovered, under 1% of wakes: an
/// isolated OS wake hiccup does not hold a long spin over the following frames, while a
/// burst of late wakes raises it.
const UNCOVERED_OVERSHOOTS: usize = 2;

use crate::{FrameEnd, FrameStart};
pub(crate) use wait::WakeSignal;

/// The cadence the next frames are admitted at; the app's presentation policy writes it.
#[derive(Resource, Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FramePacing {
    /// At most one frame samples input per slot of this rate; `None` paces on rendering alone.
    pub rate: Option<FrameRate>,
    /// Spins briefly before each desktop deadline for precision; only worth a core while focused.
    pub precise: bool,
    /// Display-synchronized presentation owns GPU backpressure instead of queue prediction.
    pub display_sync: bool,
    /// Driver admission is opt-in and applies only to live, focused windows.
    pub reflex: render_api::ReflexMode,
}

/// Wall time and blocking for the pacer; tests substitute a deterministic clock.
pub(crate) trait PacingClock: Send + Sync + 'static {
    fn now(&self) -> Instant;
    /// Blocks until `deadline` or until `done` returns true, asking it again after each raise of
    /// `signal`. `precise` permits a short spin on desktop so the wake lands on the deadline.
    fn wait_until(
        &self,
        deadline: Instant,
        precise: bool,
        signal: &WakeSignal,
        done: &mut dyn FnMut() -> bool,
    );
}

/// Sleeps on the wake signal's timeout, then spins the stretch that timeout overshoots by.
struct SystemClock {
    spin: Mutex<SpinEstimate>,
}

impl SystemClock {
    fn new() -> Self {
        Self {
            spin: Mutex::default(),
        }
    }

    fn estimate(&self) -> std::sync::MutexGuard<'_, SpinEstimate> {
        self.spin.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spin(&self) -> Duration {
        self.estimate().spin
    }

    fn record_overshoot(&self, overshoot: Duration) {
        self.estimate().record(overshoot);
    }
}

/// Recent final-sleep overshoots and the spin that covers all but the rarest of them.
#[derive(Debug)]
struct SpinEstimate {
    overshoots: [Duration; OVERSHOOT_WINDOW],
    len: usize,
    next: usize,
    spin: Duration,
}

impl Default for SpinEstimate {
    fn default() -> Self {
        Self {
            overshoots: [Duration::ZERO; OVERSHOOT_WINDOW],
            len: 0,
            next: 0,
            spin: INITIAL_SPIN,
        }
    }
}

impl SpinEstimate {
    /// Records how far past its target a final sleep woke, then spins for the largest recent
    /// overshoot after the uncovered ones, plus headroom. The uncovered count scales with the
    /// samples held, so the first wakes cover every overshoot seen.
    fn record(&mut self, overshoot: Duration) {
        self.overshoots[self.next] = overshoot;
        self.next = (self.next + 1) % OVERSHOOT_WINDOW;
        self.len = (self.len + 1).min(OVERSHOOT_WINDOW);
        let uncovered = UNCOVERED_OVERSHOOTS * self.len / OVERSHOOT_WINDOW;
        let covered = nth_largest(&self.overshoots[..self.len], uncovered);
        self.spin = (covered + SPIN_HEADROOM).clamp(MIN_SPIN, MAX_SPIN);
    }
}

/// The sample ranked after `skipped` larger ones; `skipped` is at most `UNCOVERED_OVERSHOOTS`.
fn nth_largest(samples: &[Duration], skipped: usize) -> Duration {
    let mut largest = [Duration::ZERO; UNCOVERED_OVERSHOOTS + 1];
    for &sample in samples {
        let mut slot = largest.len();
        while slot > 0 && largest[slot - 1] < sample {
            slot -= 1;
        }
        if slot < largest.len() {
            let last = largest.len() - 1;
            largest.copy_within(slot..last, slot + 1);
            largest[slot] = sample;
        }
    }
    largest[skipped]
}

/// The spin a focused wait ends with. Phones never spin: a busy core heats a device that
/// throttles, to save at most one late timer wake.
const fn focused_spin(mobile: bool, measured: Duration) -> Duration {
    if mobile { Duration::ZERO } else { measured }
}

impl PacingClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wait_until(
        &self,
        deadline: Instant,
        precise: bool,
        signal: &WakeSignal,
        done: &mut dyn FnMut() -> bool,
    ) {
        let mobile = cfg!(any(target_os = "android", target_os = "ios"));
        let spin = if precise {
            focused_spin(mobile, self.spin())
        } else {
            Duration::ZERO
        };
        let spin_from = deadline.checked_sub(spin).unwrap_or(deadline);
        let mut raised = true;
        while !(raised && done()) {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            raised = if now < spin_from {
                let raised = signal.wait_until(spin_from);
                if precise && !raised {
                    self.record_overshoot(Instant::now().saturating_duration_since(spin_from));
                }
                raised
            } else {
                std::hint::spin_loop();
                signal.take()
            };
        }
    }
}

/// A fixed ring of recent durations.
#[derive(Debug, Default)]
struct History {
    samples: [Duration; HISTORY],
    /// Same live window in rank order, shared by reset detection and both deadline models.
    sorted: [Duration; HISTORY],
    len: usize,
    next: usize,
    /// Newest samples in a row over double the median.
    slow: usize,
}

impl History {
    /// Stalls must not restart warm-up, so only [`SUSTAINED`] slow samples in a row replace the
    /// history. Drop slow estimates immediately on a speedup so they cannot hold input past the
    /// new, shorter frames.
    fn record(&mut self, sample: Duration) {
        let median = self.quantile(MEDIAN);
        if median.is_some_and(|median| sample * 2 < median) {
            *self = Self::default();
        }
        self.push(sample);
        let slow = median.is_some_and(|median| sample > median * 2);
        self.slow = if slow { self.slow + 1 } else { 0 };
        if self.slow == SUSTAINED {
            self.samples
                .rotate_left((self.next + HISTORY - SUSTAINED) % HISTORY);
            self.sorted[..SUSTAINED].copy_from_slice(&self.samples[..SUSTAINED]);
            self.sorted[..SUSTAINED].sort_unstable();
            self.len = SUSTAINED;
            self.next = SUSTAINED;
            self.slow = 0;
        }
    }

    /// Slides only the ranks between the expired sample and its replacement.
    fn push(&mut self, sample: Duration) {
        let sorted = &mut self.sorted;
        let vacant = if self.len == HISTORY {
            let expired = self.samples[self.next];
            sorted.partition_point(|&value| value < expired)
        } else {
            self.len
        };
        let rank = sorted[..self.len].partition_point(|&value| value < sample);
        if rank > vacant {
            sorted.copy_within(vacant + 1..rank, vacant);
            sorted[rank - 1] = sample;
        } else {
            sorted.copy_within(rank..vacant, rank + 1);
            sorted[rank] = sample;
        }
        self.samples[self.next] = sample;
        self.next = (self.next + 1) % HISTORY;
        self.len = (self.len + 1).min(HISTORY);
    }

    /// The sample at `rank` of a full window, scaled to the samples held.
    fn quantile(&self, rank: usize) -> Option<Duration> {
        if self.len < MIN_SAMPLES {
            return None;
        }
        Some(self.sorted[rank * self.len / HISTORY])
    }
}

/// Recent main and render durations and the delay they imply.
#[derive(Debug, Default)]
struct PacingModel {
    main: History,
    render: History,
    /// Render time without drawable waits, read only by the GPU queue model.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    render_work: History,
}

impl PacingModel {
    /// How long after a handoff the next update should start; zero when render is not slower.
    fn delay(&self) -> Duration {
        let (Some(render), Some(main)) = (self.render.quantile(MEDIAN), self.main.quantile(MEDIAN))
        else {
            return Duration::ZERO;
        };
        render.saturating_sub(main + MARGIN).min(MAX_DELAY)
    }
}

#[derive(Debug, Default)]
struct PacerState {
    model: PacingModel,
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    gpu: gpu::GpuPacing,
    rendering: u64,
    /// When the current update began, sampling input.
    update_started: Option<Instant>,
    /// When the render thread began its current frame.
    render_started: Option<Instant>,
    /// Captured at frame start so a recovered adapter can resume queue timing.
    #[cfg(any(windows, test))]
    queue_clock: bool,
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    surface_started: Option<Instant>,
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    surface_elapsed: Duration,
    /// Frames handed to the render thread and frames it has finished; it renders them in order.
    handed: u64,
    finished: u64,
    cadence: Option<Cadence>,
}

impl PacerState {
    /// When the GPU queue is predicted to need the update after `frame`, if that is later than
    /// its `handed` time.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    fn gpu_ready(&self, frame: u64, handed: Instant) -> Option<Instant> {
        // Without a cap, a slower main thread drains the queue by itself; waiting only slows it.
        if self.cadence.is_none() && self.gpu.keeps_up(&self.model) {
            return None;
        }
        self.gpu.deadline(frame, handed, &self.model)
    }

    /// Other platforms report no GPU completion.
    #[cfg(not(any(target_os = "macos", target_os = "windows", test)))]
    fn gpu_ready(&self, _: u64, _: Instant) -> Option<Instant> {
        None
    }
}

/// What holds back the input sample after one handoff.
struct Admission {
    /// The frame handed to the render thread, and when.
    frame: u64,
    handed: Instant,
    /// The cadence slot, which finished work never brings forward.
    slot: Option<Instant>,
    /// When `frame`'s render world was predicted to be nearly back, and the GPU queue drained.
    render_ready: Option<Instant>,
    gpu_ready: Option<Instant>,
}

impl Admission {
    /// When input may be sampled, given what finished since the handoff; never later than first
    /// predicted.
    fn due(&self, state: &PacerState) -> Option<Instant> {
        // The handoff already waited for the frame before, so only this one tells anything.
        let render = self.render_ready.filter(|_| state.finished < self.frame);
        let gpu = self
            .gpu_ready
            .and_then(|first| Some(state.gpu_ready(self.frame, self.handed)?.min(first)));
        self.slot.max(render).max(gpu)
    }
}

/// Shared between the main-thread handoff and the render thread's frame markers.
#[derive(Resource, Clone)]
pub(crate) struct InputPacer {
    state: Arc<Mutex<PacerState>>,
    clock: Arc<dyn PacingClock>,
    /// Raised when finished work may let input be sampled early.
    signal: Arc<WakeSignal>,
    /// Origin of the cadence's nanosecond timeline.
    epoch: Instant,
    enabled: bool,
}

impl InputPacer {
    pub(crate) fn new(clock: Arc<dyn PacingClock>, enabled: bool) -> Self {
        Self {
            state: Arc::default(),
            epoch: clock.now(),
            clock,
            signal: Arc::default(),
            enabled,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PacerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn nanos(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_nanos()).unwrap_or(u64::MAX)
    }

    fn instant(&self, nanos: u64) -> Instant {
        self.epoch + Duration::from_nanos(nanos)
    }

    /// Records input sampling before frame work, without retaining the previous focus policy.
    fn update_started(&self) {
        self.state().update_started = Some(self.clock.now());
    }

    /// Applies this frame's policy before waiting, anchoring cadence to its input sample.
    fn prepare_wait(&self, state: &mut PacerState, pacing: FramePacing) {
        #[cfg(any(target_os = "macos", target_os = "windows", test))]
        state.gpu.set_display_sync(pacing.display_sync);
        state.cadence = pacing.rate.map(|rate| {
            let at = self.nanos(state.update_started.unwrap_or_else(|| self.clock.now()));
            let mut cadence = match state.cadence {
                Some(cadence) if cadence.rate() == rate => cadence,
                _ => Cadence::new(rate, at),
            };
            cadence.admit(at);
            cadence
        });
    }

    fn render_started(&self, #[cfg(any(windows, test))] info: Option<&RenderAdapterInfo>) {
        let mut state = self.state();
        state.rendering += 1;
        state.render_started = Some(self.clock.now());
        #[cfg(any(windows, test))]
        {
            let available = queue_clock_available(info);
            if state.queue_clock && !available {
                // The previous adapter's completions cannot stand in for this frame's tail.
                state.gpu.reset_feedback();
            }
            state.queue_clock = available;
        }
        #[cfg(any(target_os = "macos", target_os = "windows", test))]
        {
            state.surface_elapsed = Duration::ZERO;
        }
    }

    /// Separates drawable backpressure from CPU work needed to feed the GPU.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    fn surface_started(&self) {
        self.state().surface_started = Some(self.clock.now());
    }

    /// Accounts for surface acquisition without retaining it as GPU feeding work.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    fn surface_finished(&self) {
        let now = self.clock.now();
        let mut state = self.state();
        if let Some(started) = state.surface_started.take() {
            state.surface_elapsed += now.saturating_duration_since(started);
        }
    }

    /// Predicts queue completion for a submission, without waiting on the GPU.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    pub(crate) fn gpu_submitted(&self) -> u64 {
        let mut state = self.state();
        let frame = state.rendering;
        state.gpu.submit(frame, self.clock.now())
    }

    /// Corrects the queue prediction with completed Metal host timestamps.
    #[cfg(target_os = "macos")]
    pub(crate) fn gpu_completed(&self, submission: u64, end: Instant, elapsed: Duration) {
        self.state().gpu.complete(submission, end, elapsed);
        self.signal.raise();
    }

    /// Whether render completion may delay input, and so needs GPU feedback.
    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// The render frame now recording, for feedback that identifies frames, not submissions.
    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn rendering_frame(&self) -> u64 {
        self.state().rendering
    }

    /// Corrects the queue prediction with the measured end of render frame `frame`.
    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn gpu_frame_completed(&self, frame: u64, end: Instant, elapsed: Duration) {
        self.state().gpu.complete_frame(frame, end, elapsed);
        self.signal.raise();
    }

    /// Records the CPU work feeding the GPU, through the frame's submission and without drawable
    /// waits, for the GPU queue model.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    fn render_work_finished(&self) {
        let mut state = self.state();
        #[cfg(any(windows, test))]
        if !state.queue_clock {
            return;
        }
        if let Some(started) = state.render_started {
            let work = self
                .clock
                .now()
                .saturating_duration_since(started)
                .saturating_sub(state.surface_elapsed);
            state.model.render_work.record(work);
        }
    }

    /// Whether measured GPU completions predict backpressure, so waits in the frame tail need not.
    fn models_gpu(&self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "windows", test))]
        return self.state().gpu.live();
        #[cfg(not(any(target_os = "macos", target_os = "windows", test)))]
        false
    }

    fn render_finished(&self) {
        let now = self.clock.now();
        {
            let mut state = self.state();
            // The frame tail still measures its feeding work from this start.
            let Some(started) = state.render_started else {
                return;
            };
            state
                .model
                .render
                .record(now.saturating_duration_since(started));
            state.finished += 1;
        }
        self.signal.raise();
    }

    /// Runs Bevy's handoff, then waits until the next update should sample input.
    fn handoff(
        &self,
        main: &mut World,
        render: &mut World,
        inner: &mut dyn FnMut(&mut World, &mut World),
    ) {
        if let Some(mut reflex) = main.get_resource_mut::<ReflexPacing>() {
            reflex.end();
        }
        let ready = self.clock.now();
        {
            #[cfg(feature = "tracy")]
            let _span = bevy::log::info_span!("render.extract_handoff_callback").entered();
            inner(main, render);
        }
        let handed = self.clock.now();
        let pacing = *main.resource::<FramePacing>();
        let extract = main
            .get_resource_mut::<ExtractTiming>()
            .and_then(|mut timing| timing.0.take());
        let (update_started, admission, mut due) = {
            let mut state = self.state();
            self.prepare_wait(&mut state, pacing);
            state.handed += 1;
            let update_started = state.update_started.take();
            if self.enabled
                && let Some(started) = update_started
            {
                state
                    .model
                    .main
                    .record(ready.saturating_duration_since(started));
            }
            let frame = state.handed;
            let delay = if self.enabled {
                state.model.delay()
            } else {
                Duration::ZERO
            };
            let admission = Admission {
                frame,
                handed,
                slot: state
                    .cadence
                    .map(|cadence| self.instant(cadence.next_admission_nanos())),
                render_ready: (!delay.is_zero()).then(|| handed + delay),
                gpu_ready: self
                    .enabled
                    .then(|| state.gpu_ready(frame, handed))
                    .flatten(),
            };
            let due = admission.due(&state);
            (update_started, admission, due)
        };
        // The render thread can retire the surface during sleep. Hold no pacer lock here.
        let driver_paced = main
            .get_resource_mut::<ReflexPacing>()
            .is_some_and(|mut reflex| reflex.admit(pacing, admission.frame, self.clock.as_ref()));
        let profiler = main.get_resource::<RuntimeStageProfiler>();
        if let Some(profiler) = profiler {
            if profiler.enabled()
                && let Some((start, end)) = extract
            {
                profiler.record(
                    RuntimeStage::RenderHandoffWait,
                    ready,
                    start.saturating_duration_since(ready),
                );
                profiler.record(
                    RuntimeStage::RenderExtract,
                    start,
                    end.saturating_duration_since(start),
                );
            }
            profiler.record(
                RuntimeStage::RenderHandoff,
                ready,
                handed.saturating_duration_since(ready),
            );
        }
        if let (Some(profiler), Some(started)) = (profiler, update_started) {
            profiler.record(
                RuntimeStage::InputAge,
                started,
                handed.saturating_duration_since(started),
            );
        }
        if driver_paced {
            // Slightly early driver wakes must not bank future software slots.
            self.state().cadence = None;
            if let Some(profiler) = profiler {
                profiler.record(
                    RuntimeStage::InputPacingWait,
                    handed,
                    self.clock.now().saturating_duration_since(handed),
                );
            }
            return;
        }
        if due.is_none() {
            return;
        }
        let executor = main
            .get_resource::<MainThreadExecutor>()
            .map(|executor| executor.0.clone());
        while let Some(deadline) = due {
            self.wait(
                deadline,
                pacing.precise,
                profiler,
                || {
                    due = admission.due(&self.state());
                    due < Some(deadline)
                },
                executor.as_deref(),
            );
            // Finished work may have left a nearer time to wait for.
            due = due.filter(|due| *due > self.clock.now());
        }
    }

    /// Without pipelined rendering only the cadence applies, at the end of the update.
    fn pace_unpipelined(&self, main: &World) {
        let pacing = *main.resource::<FramePacing>();
        let cadence = {
            let mut state = self.state();
            self.prepare_wait(&mut state, pacing);
            state.cadence
        };
        if let Some(cadence) = cadence {
            let profiler = main.get_resource::<RuntimeStageProfiler>();
            let deadline = self.instant(cadence.next_admission_nanos());
            self.wait(deadline, pacing.precise, profiler, || false, None);
        }
    }

    fn wait(
        &self,
        deadline: Instant,
        precise: bool,
        profiler: Option<&RuntimeStageProfiler>,
        mut finished: impl FnMut() -> bool,
        executor: Option<&bevy::tasks::ThreadExecutor<'static>>,
    ) {
        #[cfg(feature = "tracy")]
        let _span = bevy::log::info_span!("input_pacing.wait").entered();
        let started = profiler.map(|_| self.clock.now());
        let ticker = executor.and_then(|executor| executor.ticker());
        // Runs the main-thread tasks that arrived, and has the next one raise the signal.
        let mut tasks = std::pin::pin!(async {
            if let Some(ticker) = &ticker {
                loop {
                    ticker.tick().await;
                }
            }
        });
        let waker = Waker::from(Arc::clone(&self.signal));
        let mut done = || {
            if ticker.is_some() {
                let _ = tasks.as_mut().poll(&mut Context::from_waker(&waker));
            }
            finished()
        };
        self.clock
            .wait_until(deadline, precise, &self.signal, &mut done);
        if let (Some(profiler), Some(started)) = (profiler, started) {
            let woke = self.clock.now();
            profiler.record(
                RuntimeStage::InputPacingWait,
                started,
                woke.saturating_duration_since(started),
            );
            if woke >= deadline {
                profiler.record(
                    RuntimeStage::FramePacingLateness,
                    deadline,
                    woke.saturating_duration_since(deadline),
                );
            }
        }
    }
}

/// Paces updates at the render handoff or the final frame boundary.
#[derive(Default)]
pub struct InputPacingPlugin {
    #[cfg(test)]
    pacer: Option<InputPacer>,
}

impl InputPacingPlugin {
    #[cfg(test)]
    pub(crate) fn with_pacer(pacer: InputPacer) -> Self {
        Self { pacer: Some(pacer) }
    }

    fn pacer(&self) -> InputPacer {
        #[cfg(test)]
        if let Some(pacer) = &self.pacer {
            return pacer.clone();
        }
        let enabled = std::env::var_os(PACING_ENV).is_none_or(|value| value != "0");
        InputPacer::new(Arc::new(SystemClock::new()), enabled)
    }
}

impl Plugin for InputPacingPlugin {
    fn build(&self, app: &mut App) {
        FrameStart::install(app);
        FrameEnd::install(app);
        let pacer = self.pacer();
        app.init_resource::<FramePacing>()
            .insert_resource(pacer.clone())
            .add_systems(FrameStart, mark_update_start);
        frame_time::install(app);
        let inner = app
            .get_sub_app_mut(RenderExtractApp)
            .and_then(|extract_app| extract_app.take_extract());
        let Some(mut inner) = inner else {
            app.add_systems(FrameEnd, pace_unpipelined);
            return;
        };
        app.init_resource::<ReflexPacing>();
        let handoff = pacer.clone();
        app.sub_app_mut(RenderExtractApp)
            .set_extract(move |main, render| handoff.handoff(main, render, &mut inner));
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            if !pacer.enabled {
                #[cfg(any(target_os = "macos", target_os = "windows", test))]
                crate::swap_chain::install(render_app);
                return;
            }
            reflex::install(render_app);
            render_app.insert_resource(pacer).add_systems(
                Render,
                (
                    mark_render_start.before(RenderSystems::ExtractCommands),
                    mark_render_end.in_set(RenderSystems::PostCleanup),
                ),
            );
            // Only the GPU queue model separates drawable waits from render work.
            #[cfg(any(target_os = "macos", target_os = "windows", test))]
            crate::swap_chain::time_acquisition(render_app, mark_surface_start, mark_surface_end);
            #[cfg(any(target_os = "macos", target_os = "windows", test))]
            track_feeding_work(render_app.world_mut());
        }
    }

    // The stage profiler is installed after the pacing plugin is built.
    fn finish(&self, app: &mut App) {
        let Some(profiler) = app
            .world()
            .get_resource::<RuntimeStageProfiler>()
            .filter(|profiler| profiler.enabled())
            .cloned()
        else {
            return;
        };
        if app.get_sub_app(RenderExtractApp).is_none() {
            return;
        }
        let clock = app.world().resource::<InputPacer>().clock.clone();
        let Some(render) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        let Some(mut extract) = render.take_extract() else {
            return;
        };
        render.set_extract(move |main, render| {
            let start = clock.now();
            // The ExtractCommands span starts before extracted resources are applied.
            if let Some(mut current) = render.get_resource_mut::<RuntimeStageProfiler>() {
                current.extract_frame_from(&profiler);
            } else {
                render.insert_resource(profiler.for_frame());
            }
            extract(main, render);
            main.resource_mut::<ExtractTiming>().0 = Some((start, clock.now()));
        });
        app.init_resource::<ExtractTiming>();
    }
}

/// Bevy invokes the inner extract only after the render world is back on the main thread.
#[derive(Resource, Default)]
struct ExtractTiming(Option<(Instant, Instant)>);

/// Ends each frame's feeding work once the frame is submitted, before its poll waits on the GPU.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn track_feeding_work(render_world: &mut World) {
    let pacer = render_world.resource::<InputPacer>().clone();
    render_world
        .get_resource_or_init::<crate::device_poll::FrameSubmitted>()
        .subscribe(move || pacer.render_work_finished());
}

fn mark_update_start(pacer: Res<InputPacer>, reflex: Option<ResMut<ReflexPacing>>) {
    pacer.update_started();
    if let Some(mut reflex) = reflex {
        reflex.start();
    }
}

fn pace_unpipelined(world: &World) {
    if let Some(pacer) = world.get_resource::<InputPacer>() {
        pacer.pace_unpipelined(world);
    }
}

fn mark_render_start(
    pacer: Res<InputPacer>,
    #[cfg(any(windows, test))] info: Option<Res<RenderAdapterInfo>>,
) {
    pacer.render_started(
        #[cfg(any(windows, test))]
        info.as_deref(),
    );
}

/// Marks the frame rendered. The render frame tail's `Present` and poll overlap the next
/// extraction, so with a GPU model their stalls say nothing about when input is needed. Without
/// one they are the only sign of GPU backpressure, so pacing counts them.
fn mark_render_end(
    pacer: Res<InputPacer>,
    tail: Option<Res<RenderFrameTail>>,
    on_render_thread: Option<Res<FrameTailOnRenderThread>>,
) {
    match tail.filter(|_| on_render_thread.is_some() && !pacer.models_gpu()) {
        Some(tail) => {
            let pacer = pacer.clone();
            tail.defer(move || pacer.render_finished());
        }
        None => pacer.render_finished(),
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn mark_surface_start(
    pacer: Res<InputPacer>,
    #[cfg(any(windows, test))] info: Option<Res<RenderAdapterInfo>>,
) {
    #[cfg(any(windows, test))]
    if !queue_clock_available(info.as_deref()) {
        return;
    }
    pacer.surface_started();
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn mark_surface_end(
    pacer: Res<InputPacer>,
    #[cfg(any(windows, test))] info: Option<Res<RenderAdapterInfo>>,
) {
    #[cfg(any(windows, test))]
    if !queue_clock_available(info.as_deref()) {
        return;
    }
    pacer.surface_finished();
}

#[cfg(test)]
#[path = "input_pacing/tests.rs"]
mod tests;
