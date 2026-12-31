//! Chooses the frame admission cadence from the session's frame-rate limit and window state.

mod display;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod display_link;
#[cfg(target_os = "macos")]
pub(crate) mod macos_presentation;
pub(crate) mod refresh_cap;

use std::time::{Duration, Instant};

use bevy::{
    ecs::system::{NonSendMarker, SystemParam},
    prelude::{Entity, Local, MessageReader, Query, Res, ResMut, Resource, With},
    window::{PresentMode, PrimaryWindow, Window, WindowOccluded},
    winit::WINIT_WINDOWS,
};
use render::FramePacing;
use render_api::FrameRateLimit;
#[cfg(any(target_os = "macos", target_os = "ios", test))]
use render_model::FrameRate;
use render_model::{
    DisplayTiming, FrameRateContext, PresentationIntent, WindowActivity, effective_frame_rate,
    frame_rate_target,
};

use crate::present_mode::{DisplayRefresh, PresentModeRuntime};

/// Monitors can change refresh while a window stays put, so it is re-read this often.
const DISPLAY_RECHECK: Duration = Duration::from_secs(1);

/// Display and session facts used to choose the current frame-rate context.
#[derive(SystemParam)]
pub(crate) struct FramePacingEnvironment<'w> {
    display: Res<'w, DisplayRefresh>,
    world: Option<Res<'w, session_world::ClientWorld>>,
    ui: Option<Res<'w, client_shell::ui_resources::UiPresentationResource>>,
    failure: Option<Res<'w, session_world::FatalError>>,
    profiler: Option<Res<'w, render_scene::RuntimeStageProfiler>>,
}

impl FramePacingEnvironment<'_> {
    /// Uses the menu ceiling outside a ready world, while diagnostic runs keep their cadence.
    pub(crate) fn context(&self, ignore_window_state: bool) -> FrameRateContext {
        if ignore_window_state {
            FrameRateContext::Gameplay
        } else {
            self.shown()
        }
    }

    /// Whether a ready world is shown, rather than a menu, loading or failure screen.
    fn shown(&self) -> FrameRateContext {
        let playing = self
            .world
            .as_ref()
            .is_some_and(|world| world.session.is_some())
            && self
                .ui
                .as_ref()
                .is_none_or(|ui| ui.loading_stage().is_none())
            && self
                .failure
                .as_ref()
                .is_none_or(|failure| failure.0.is_none());
        if playing {
            FrameRateContext::Gameplay
        } else {
            FrameRateContext::Menus
        }
    }
}

/// Session inputs to the cadence that the saved settings do not carry.
#[derive(Resource, Debug)]
pub(crate) struct FramePacingRuntime {
    /// Hidden developer surfaces and acceptance runs keep their requested cadence in the
    /// background, so window state never skews their measurements.
    ignore_window_state: bool,
    /// Fixed-clock recordings lift pacing.
    suspended: bool,
    occluded: bool,
}

impl FramePacingRuntime {
    pub(crate) fn new(ignore_window_state: bool) -> Self {
        Self {
            ignore_window_state,
            suspended: false,
            occluded: false,
        }
    }

    /// Lifts the cadence while a fixed-clock recording steps time per frame.
    #[cfg(any(test, feature = "developer-control"))]
    pub(crate) fn set_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
    }

    /// Whether hidden, acceptance or fixed-clock work needs a fixed amount of rendering.
    pub(crate) fn measuring(&self) -> bool {
        self.ignore_window_state || self.suspended
    }

    pub(crate) fn occluded(&self) -> bool {
        self.occluded
    }

    fn pacing(
        &self,
        intent: PresentationIntent,
        present_mode: PresentMode,
        limit: FrameRateLimit,
        display: DisplayTiming,
        focused: bool,
        context: FrameRateContext,
    ) -> FramePacing {
        let activity = if self.ignore_window_state {
            WindowActivity::Focused
        } else if self.occluded {
            WindowActivity::Occluded
        } else if focused {
            WindowActivity::Focused
        } else {
            WindowActivity::Unfocused
        };
        let requested = frame_rate_target(intent, limit, display, context);
        let rate = (!self.suspended)
            .then(|| effective_frame_rate(requested, activity))
            .flatten();
        FramePacing {
            rate,
            precise: activity == WindowActivity::Focused,
            reflex: render_api::ReflexMode::Off,
            display_sync: matches!(
                present_mode,
                PresentMode::Fifo | PresentMode::FifoRelaxed | PresentMode::AutoVsync
            ),
        }
    }

    /// Requests the display's full cadence for focused, synchronized native windows,
    /// bounded by the same limits that admit frames. Hidden and fixed-clock runs opt out.
    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    fn display_link_rate(
        &self,
        intent: PresentationIntent,
        display: DisplayTiming,
        focused: bool,
        pacing: FramePacing,
    ) -> Option<FrameRate> {
        if intent != PresentationIntent::Synchronized
            || !focused
            || self.occluded
            || self.ignore_window_state
            || self.suspended
        {
            return None;
        }
        display
            .refresh
            .map(|refresh| pacing.rate.map_or(refresh, |rate| refresh.min(rate)))
    }
}

/// Publishes the cadence the next update's input sample is admitted at.
pub(crate) fn update_frame_pacing(
    mut runtime: ResMut<FramePacingRuntime>,
    presentation: Res<PresentModeRuntime>,
    settings: Res<client_state::RuntimeSettings>,
    environment: FramePacingEnvironment,
    windows: Query<(Entity, &Window), With<PrimaryWindow>>,
    mut occlusion: MessageReader<WindowOccluded>,
    mut pacing: ResMut<FramePacing>,
) {
    let primary = windows.single().ok();
    for event in occlusion.read() {
        if primary.is_some_and(|(entity, _)| entity == event.window) {
            runtime.occluded = event.occluded;
        }
    }
    let focused = primary.is_none_or(|(_, window)| window.focused);
    let context = environment.context(runtime.ignore_window_state);
    if let Some(profiler) = &environment.profiler {
        // Diagnostic runs can lift the menu limit while still reporting menu samples separately.
        profiler.set_frame_context(if runtime.ignore_window_state {
            environment.shown()
        } else {
            context
        });
    }
    let video = &settings.user_settings_update().1.video;
    let mut next = runtime.pacing(
        presentation.intent(),
        presentation.window_present_mode(),
        presentation.limit(),
        environment.display.0.with_vrr_preference(video.vrr),
        focused,
        context,
    );
    if !runtime.measuring()
        && !runtime.occluded()
        && primary.is_some_and(|(_, window)| window.visible && window.focused)
    {
        next.reflex = video.reflex;
    }
    if *pacing != next {
        *pacing = next;
    }
}

/// Re-reads the primary window's display timing, clearing stale reports if it is absent.
pub(crate) fn track_display_refresh(
    windows: Query<Entity, With<PrimaryWindow>>,
    mut display: ResMut<DisplayRefresh>,
    mut checked: Local<Option<Instant>>,
    _main_thread: NonSendMarker,
) {
    let now = Instant::now();
    if checked.is_some_and(|last| now.saturating_duration_since(last) < DISPLAY_RECHECK) {
        return;
    }
    *checked = Some(now);
    let timing = windows.single().ok().and_then(|window| {
        WINIT_WINDOWS.with_borrow(|windows| {
            windows
                .get_window(window)
                .map(|window| display::window_display_timing(window))
        })
    });
    let next = DisplayRefresh(timing.unwrap_or_default());
    if *display != next {
        *display = next;
    }
}

#[cfg(test)]
#[path = "frame_pacing/tests.rs"]
pub(crate) mod tests;
