//! Applies the world resolution controller to live frame times without changing any setting.

use super::render_scale::RenderScaleOverride;
use crate::{
    frame_pacing::{FramePacingEnvironment, FramePacingRuntime, update_frame_pacing},
    present_mode::DisplayRefresh,
};
use bevy::{
    ecs::system::SystemParam,
    prelude::*,
    time::Real,
    window::{PrimaryWindow, Window},
};
use client_presentation::camera::FlyCamera;
use client_state::{PlayerRuntime, RuntimeSettings, ScreenFocus};
use render::FramePacing;
use render_model::{DynamicResolution, FrameEvidence, FrameRateContext, ResolutionLimits};
use render_scene::{EnhancedRendering, RuntimeStageProfiler, shaderpack::ShaderPackRendering};
use session_scope::{SessionScopeExt, SessionScoped};
use std::time::{Duration, Instant};

/// The world percentage to extract instead of the saved one, or `None` to use the saved one.
#[derive(Resource, Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct LiveRenderScale(pub(crate) Option<u8>);

/// The driver chose it from this world's frames.
impl SessionScoped for LiveRenderScale {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

/// Controller state for one world session.
#[derive(Resource, Debug, Default)]
struct ResolutionDriver {
    policy: DynamicResolution,
    limits: Option<ResolutionLimits>,
    percent: u8,
    budget: Option<Duration>, // The last foreground gameplay budget.
    next_evaluation: Duration,
}

impl SessionScoped for ResolutionDriver {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

/// Runs after pacing publishes the frame rate; the next extraction reads the result.
pub(crate) fn install(app: &mut App) {
    app.init_session_resource::<LiveRenderScale>()
        .init_session_resource::<ResolutionDriver>()
        .add_systems(Last, drive_dynamic_resolution.after(update_frame_pacing));
}

#[derive(SystemParam)]
struct ResolutionInputs<'w, 's> {
    time: Res<'w, Time<Real>>,
    settings: Res<'w, RuntimeSettings>,
    scale_override: Option<Res<'w, RenderScaleOverride>>,
    player: Option<Res<'w, PlayerRuntime>>,
    focus: Option<Res<'w, ScreenFocus>>,
    profiler: Option<Res<'w, RuntimeStageProfiler>>,
    display: Res<'w, DisplayRefresh>,
    pacing: Res<'w, FramePacing>,
    pacing_runtime: Res<'w, FramePacingRuntime>,
    environment: FramePacingEnvironment<'w>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    cameras: Query<'w, 's, (Has<EnhancedRendering>, Has<ShaderPackRendering>), With<FlyCamera>>,
}

impl ResolutionInputs<'_, '_> {
    /// Whether the controller, rather than the saved value, sizes the world. Other renderers
    /// rebuild their whole view on a size change.
    fn active(&self) -> bool {
        self.settings
            .user_settings_update()
            .1
            .video
            .dynamic_resolution
            && !self.pacing_runtime.measuring()
            && self
                .scale_override
                .as_ref()
                .is_none_or(|scale| scale.0.is_none())
            && self
                .player
                .as_ref()
                .is_some_and(|player| player.inventory.local_runtime_id().is_some())
            && self
                .cameras
                .single()
                .is_ok_and(|(enhanced, shader_pack)| !enhanced && !shader_pack)
    }

    /// Whether frames now say nothing about gameplay, so the level must not move.
    fn held(&self) -> bool {
        self.environment.context(false) != FrameRateContext::Gameplay
            || self.focus.as_ref().is_some_and(|focus| focus.menu_visible)
            || self.pacing_runtime.occluded()
            || self.windows.single().is_ok_and(|window| !window.focused)
    }

    /// The longer of the display's and the frame limit's periods; `None` leaves no target.
    fn budget(&self) -> Option<Duration> {
        self.display
            .0
            .refresh
            .into_iter()
            .chain(self.pacing.rate)
            .map(|rate| Duration::from_nanos(rate.period_nanos()))
            .max()
    }

    fn evidence(&self, from: Duration) -> Option<FrameEvidence> {
        let since = window_start(self.time.last_update()?, self.time.elapsed(), from)?;
        let means = self.profiler.as_ref()?.frame_means(since)?;
        (means.frames >= DynamicResolution::MIN_FRAMES).then_some(FrameEvidence {
            interval: means.interval,
            cpu: means.main.max(means.render)?,
            gpu: means.gpu,
        })
    }
}

/// The instant of the evidence window's start, given that `now` is `last_update`'s elapsed time.
fn window_start(last_update: Instant, now: Duration, from: Duration) -> Option<Instant> {
    let start = from.max(now.saturating_sub(DynamicResolution::WINDOW));
    last_update.checked_sub(now.saturating_sub(start))
}

impl ResolutionDriver {
    fn advance(&mut self, output: [u32; 2], inputs: &ResolutionInputs) -> u8 {
        let now = inputs.time.elapsed();
        let ceiling = inputs
            .settings
            .user_settings_update()
            .1
            .video
            .render_scale_percent;
        // Background and menu frame rates must not restart the level.
        let budget = inputs.budget().filter(|_| !inputs.held());
        self.budget = budget.or(self.budget);
        let Some(target) = self.budget else {
            return ceiling;
        };
        let limits = ResolutionLimits {
            ceiling,
            floor: ui::MIN_RECOMMENDED_RENDER_SCALE_PERCENT,
            output,
            budget: target,
        };
        if budget.is_some() && self.limits == Some(limits) && now < self.next_evaluation {
            return self.percent;
        }
        let evidence = budget.and_then(|_| inputs.evidence(self.policy.evidence_from()));
        self.limits = Some(limits);
        self.next_evaluation = now + DynamicResolution::EVALUATION;
        self.percent = self.policy.update(now, limits, evidence);
        self.percent
    }
}

fn drive_dynamic_resolution(
    mut driver: ResMut<ResolutionDriver>,
    mut live: ResMut<LiveRenderScale>,
    inputs: ResolutionInputs,
) {
    if !inputs.active() {
        if live.0.is_some() {
            *driver = ResolutionDriver::default();
            live.0 = None;
        }
        return;
    }
    let output = inputs.windows.single().map_or([0; 2], |window| {
        [window.physical_width(), window.physical_height()]
    });
    // A minimised window keeps the level it returns to.
    if output.contains(&0) {
        return;
    }
    let percent = driver.advance(output, &inputs);
    live.set_if_neq(LiveRenderScale(Some(percent)));
}

/// The percentage used for the world, after the diagnostic override and dynamic resolution.
pub(crate) fn effective_percent(world: &World) -> Option<u8> {
    world
        .get_resource::<RenderScaleOverride>()
        .and_then(|scale| scale.0)
        .map(|scale| (scale * 100.0).round() as u8)
        .or_else(|| {
            world
                .get_resource::<LiveRenderScale>()
                .and_then(|live| live.0)
        })
        .or_else(|| {
            world
                .get_resource::<RuntimeSettings>()
                .map(|settings| settings.user_settings_update().1.video.render_scale_percent)
        })
}

#[cfg(test)]
mod tests;
