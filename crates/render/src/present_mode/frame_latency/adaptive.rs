//! Uses coarse work estimates for probes and acquisition cadence to recover from bad estimates.

use std::time::{Duration, Instant};

use bevy::{
    ecs::{
        schedule::{ScheduleCleanupPolicy, ScheduleConfigs, ScheduleError},
        system::{IntoSystem, ScheduleSystem},
    },
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderStartup, RenderSystems,
        renderer::RenderAdapter,
        view::window::{ExtractedWindow, SurfaceData, create_surfaces, prepare_windows},
    },
    window::{PresentMode, PrimaryWindow, WindowOccluded},
};
use render_model::{DisplayTiming, FrameLatencyPolicy, FrameWorkSample, VrrStatus};

use crate::{
    present_mode::PresentModePolicy,
    swap_chain::{AcquisitionTimers, LateAcquisition},
};

/// A context change discards evidence from the old display, window, size or delivery mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Context {
    window: Entity,
    size: [u32; 2],
    mode: PresentMode,
    display: DisplayTiming,
    active: bool,
    cap: Option<render_model::FrameRate>,
}

/// Frame-tagged CPU work retained long enough to match the nonblocking GPU readback ring.
#[derive(Resource)]
pub(crate) struct AdaptiveFrameLatency {
    epoch: Instant,
    context: Option<Context>,
    model: FrameLatencyPolicy,
    frame: u64,
    started: Option<Instant>,
    surface_started: Option<Instant>,
    surface_elapsed: Duration,
    surface_had_texture: bool,
    last_acquired: Option<(Instant, Option<std::num::NonZeroU32>)>,
    cpu: [Option<FrameWorkSample>; crate::gpu_timing::readback::SLOTS + 1],
}

impl Default for AdaptiveFrameLatency {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            context: None,
            model: FrameLatencyPolicy::default(),
            frame: 0,
            started: None,
            surface_started: None,
            surface_elapsed: Duration::ZERO,
            surface_had_texture: false,
            last_acquired: None,
            cpu: [None; crate::gpu_timing::readback::SLOTS + 1],
        }
    }
}

impl AdaptiveFrameLatency {
    /// Identifies this render schedule for its query readback slot.
    pub(crate) fn frame(&self) -> u64 {
        self.frame
    }

    /// Excludes the surface-reconfiguration hitch from workload evidence.
    fn discard_current_frame(&mut self) {
        self.started = None;
        self.last_acquired = None;
        self.cpu.fill(None);
    }

    /// Discards this frame if any window's configured depth differs from its requested one, since
    /// configuring waits for the device to go idle outside the timed acquisition.
    fn discard_if_reconfiguring(
        &mut self,
        depths: impl IntoIterator<Item = (u32, Option<std::num::NonZeroU32>)>,
    ) {
        if depths.into_iter().any(|(configured, requested)| {
            requested.is_some_and(|requested| requested.get() != configured)
        }) {
            self.discard_current_frame();
        }
    }

    /// Retains coarse feeding work on the caller's clock, excluding acquisition waits.
    fn finish(&mut self, now: Instant) {
        let Some(started) = self.started.take() else {
            return;
        };
        let index = self.frame as usize % self.cpu.len();
        self.cpu[index] = Some(FrameWorkSample {
            frame: self.frame,
            at: now.saturating_duration_since(self.epoch),
            render: now
                .saturating_duration_since(started)
                .saturating_sub(self.surface_elapsed),
            gpu: Duration::ZERO,
        });
    }

    /// Matches a coarse GPU span to CPU work; missing readbacks leave cadence and backoff intact.
    pub(crate) fn record_gpu(
        &mut self,
        frame: u64,
        gpu: Option<Duration>,
        now: Instant,
        policy: &PresentModePolicy,
    ) {
        let index = frame as usize % self.cpu.len();
        let Some(mut sample) = self.cpu[index].filter(|sample| sample.frame == frame) else {
            return;
        };
        self.cpu[index] = None;
        let Some(gpu) = gpu else {
            return;
        };
        sample.gpu = gpu;
        let refresh = self.refresh();
        let selected = self.model.update(
            now.saturating_duration_since(self.epoch),
            refresh,
            None,
            Some(sample),
        );
        policy.publish_frame_latency(selected);
    }

    /// Starts timing the wait for the primary window's texture, unless it still holds one.
    fn start_acquisition(&mut self, now: Instant, window: Option<&ExtractedWindow>) {
        self.surface_started = Some(now);
        self.surface_had_texture = window.is_some_and(|window| window.swap_chain_texture.is_some());
    }

    /// Excludes the wait from render work and observes the acquisition if it succeeded.
    fn finish_acquisition(
        &mut self,
        now: Instant,
        window: Option<&ExtractedWindow>,
        policy: &PresentModePolicy,
    ) {
        if let Some(started) = self.surface_started.take() {
            self.surface_elapsed += now.saturating_duration_since(started);
        }
        if let Some(window) = window
            && !self.surface_had_texture
            && window.swap_chain_texture.is_some()
        {
            self.record_acquisition(now, window.desired_maximum_frame_latency, policy);
        } else {
            self.last_acquired = None;
        }
    }

    /// Observes successful acquisitions at the depth the surface has actually adopted.
    fn record_acquisition(
        &mut self,
        now: Instant,
        depth: Option<std::num::NonZeroU32>,
        policy: &PresentModePolicy,
    ) {
        let selected = self.model.latency();
        let cadence = self
            .last_acquired
            .replace((now, depth))
            .filter(|(_, previous)| *previous == depth && depth == Some(selected))
            .map(|(last, _)| now.saturating_duration_since(last));
        let latency = self.model.update(
            now.saturating_duration_since(self.epoch),
            self.refresh(),
            cadence,
            None,
        );
        policy.publish_frame_latency(latency);
    }

    /// The actual fixed-refresh interval, without substituting a software frame cap.
    fn refresh(&self) -> Option<render_model::FrameRate> {
        self.context
            .filter(|context| context.active && context.display.vrr != VrrStatus::Active)
            .and_then(|context| {
                context
                    .display
                    .refresh
                    .filter(|refresh| context.cap.is_none_or(|cap| cap >= *refresh))
            })
    }
}

/// Installs Windows measurements independently of input-admission prediction.
pub(crate) fn install(app: &mut SubApp) {
    crate::swap_chain::install(app);
    app.init_resource::<AdaptiveFrameLatency>()
        .add_systems(ExtractSchedule, extract_context)
        .add_systems(RenderStartup, install_acquisition_timing)
        .add_systems(
            Render,
            (
                begin_frame.before(RenderSystems::ExtractCommands),
                discard_reconfigured_frame
                    .after(crate::present_mode::SurfaceLatencySet)
                    .after(RenderSystems::ExtractCommands)
                    .before(create_surfaces),
                end_frame.after(RenderSystems::PostCleanup),
            ),
        )
        .add_systems(Render, measure_late_acquisition(Instant::now));
}

/// Replaces window preparation once all plugins have registered their render systems.
fn install_acquisition_timing(world: &mut World) {
    measure_window_preparation(world, Instant::now);
}

/// Wraps the scheduled `prepare_windows` in timers reading `now`.
fn measure_window_preparation(
    world: &mut World,
    now: impl Fn() -> Instant + Clone + Send + Sync + 'static,
) {
    world.schedule_scope(Render, |world, schedule| {
        let removed = match schedule.remove_systems_in_set(
            prepare_windows,
            world,
            ScheduleCleanupPolicy::RemoveSystemsOnly,
        ) {
            Ok(removed) => removed,
            Err(ScheduleError::SetNotFound) => 0,
            Err(error) => panic!("window preparation cannot be timed: {error}"),
        };
        if removed != 0 {
            schedule.add_systems(
                measure_acquisition(prepare_windows, now).in_set(RenderSystems::PrepareViews),
            );
        }
    });
}

/// Times window acquisition using the caller's clock while retaining the wrapped system's sets.
/// Records nothing on frames that acquire later, in [`measure_late_acquisition`].
fn measure_acquisition<S, M, C>(system: S, now: C) -> ScheduleConfigs<ScheduleSystem>
where
    S: IntoSystem<(), (), M>,
    C: Fn() -> Instant + Clone + Send + Sync + 'static,
{
    let start_clock = now.clone();
    let begin = move |mut adaptive: ResMut<AdaptiveFrameLatency>,
                      windows: Query<&ExtractedWindow, With<PrimaryWindow>>| {
        adaptive.start_acquisition(start_clock(), windows.single().ok());
    };
    let end = move |mut adaptive: ResMut<AdaptiveFrameLatency>,
                    windows: Query<&ExtractedWindow, With<PrimaryWindow>>,
                    policy: Res<PresentModePolicy>,
                    late: LateAcquisition| {
        if late.expected() {
            adaptive.surface_started = None;
        } else {
            adaptive.finish_acquisition(now(), windows.single().ok(), &policy);
        }
    };
    begin.pipe(system).pipe(end).into_configs()
}

/// Times acquisition after `Prepare`. Separate systems, because replacing Bevy's would lose its
/// ordering before the private system that hands the texture to the views.
fn measure_late_acquisition<C>(now: C) -> ScheduleConfigs<ScheduleSystem>
where
    C: Fn() -> Instant + Clone + Send + Sync + 'static,
{
    let start_clock = now.clone();
    let begin = move |mut adaptive: ResMut<AdaptiveFrameLatency>,
                      windows: Query<&ExtractedWindow, With<PrimaryWindow>>| {
        adaptive.start_acquisition(start_clock(), windows.single().ok());
    };
    let end = move |mut adaptive: ResMut<AdaptiveFrameLatency>,
                    windows: Query<&ExtractedWindow, With<PrimaryWindow>>,
                    policy: Res<PresentModePolicy>| {
        adaptive.finish_acquisition(now(), windows.single().ok(), &policy);
    };
    (
        begin.in_set(AcquisitionTimers::LateStart),
        end.in_set(AcquisitionTimers::LateEnd),
    )
        .into_configs()
}

type DeliveryInputs<'w, 's> = (
    Query<'w, 's, (Entity, &'static Window), With<PrimaryWindow>>,
    MessageReader<'w, 's, WindowOccluded>,
    Option<Res<'w, crate::FramePacing>>,
);

/// Invalidates measurements when the primary window's delivery context changes.
fn extract_context(
    mut inputs: Extract<DeliveryInputs>,
    mut occluded: Local<(Option<Entity>, bool)>,
    mut adaptive: ResMut<AdaptiveFrameLatency>,
    policy: Res<PresentModePolicy>,
) {
    let (windows, events, pacing) = &mut *inputs;
    let primary = windows.single().ok();
    let entity = primary.map(|(entity, _)| entity);
    if occluded.0 != entity {
        *occluded = (entity, false);
    }
    for event in events.read() {
        if Some(event.window) == entity {
            occluded.1 = event.occluded;
        }
    }
    // Only FIFO uses display evidence. Still drain occlusion events while uncapped.
    let context = primary
        .filter(|(_, window)| {
            matches!(
                window.present_mode,
                PresentMode::Fifo | PresentMode::FifoRelaxed
            )
        })
        .map(|(entity, window)| Context {
            window: entity,
            size: [window.physical_width(), window.physical_height()],
            mode: window.present_mode,
            display: *policy
                .frame_latency
                .display
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            cap: pacing.as_deref().and_then(|pacing| pacing.rate),
            active: window.focused
                && window.visible
                && !occluded.1
                && window.physical_width() != 0
                && window.physical_height() != 0
                && policy.preference().intent() == render_model::PresentationIntent::Synchronized,
        });
    if adaptive.context != context {
        adaptive.context = context;
        adaptive.model = FrameLatencyPolicy::default();
        adaptive.cpu.fill(None);
        adaptive.last_acquired = None;
        policy.publish_frame_latency(std::num::NonZeroU32::new(2).expect("two is nonzero"));
    }
}

/// Starts coarse work timing before extraction commands without changing input admission.
fn begin_frame(
    mut adaptive: ResMut<AdaptiveFrameLatency>,
    adapter: Res<RenderAdapter>,
    policy: Res<PresentModePolicy>,
    mut supported: Local<Option<bool>>,
) {
    let now = Instant::now();
    adaptive.frame += 1;
    adaptive.surface_elapsed = Duration::ZERO;
    adaptive.surface_started = None;
    let supported = *supported.get_or_insert_with(|| {
        matches!(
            adapter.get_info().backend,
            wgpu::Backend::Dx12 | wgpu::Backend::Vulkan
        )
    });
    adaptive.started = supported.then_some(now);
    let refresh = supported.then(|| adaptive.refresh()).flatten();
    let elapsed = now.saturating_duration_since(adaptive.epoch);
    let selected = adaptive.model.update(elapsed, refresh, None, None);
    policy.publish_frame_latency(selected);
}

/// Must run before Bevy configures the surface, which makes the two depths equal again.
fn discard_reconfigured_frame(
    windows: Query<(&ExtractedWindow, &SurfaceData)>,
    mut adaptive: ResMut<AdaptiveFrameLatency>,
) {
    adaptive.discard_if_reconfiguring(windows.iter().map(|(window, surface)| {
        (
            surface.configuration().desired_maximum_frame_latency,
            window.desired_maximum_frame_latency,
        )
    }));
}

/// Retains this frame's render feeding work after subtracting surface acquisition.
fn end_frame(mut adaptive: ResMut<AdaptiveFrameLatency>) {
    adaptive.finish(Instant::now());
}

#[cfg(test)]
pub(crate) mod tests;
