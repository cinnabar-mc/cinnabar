use bevy::{
    prelude::{DetectChangesMut, Entity, Query, Res, ResMut, Resource, With},
    window::{PresentMode, PrimaryWindow, Window},
};
use render::{PresentModePolicy, PresentModePreference, PresentModeRemedy, window_present_mode};
use render_api::FrameRateLimit;
use render_model::{
    DisplayTiming, PresentModeKind, PresentationIntent, initial_present_mode, select_present_mode,
};

use client_state::RuntimeSettings;

/// The session's presentation choice; the only writer of the primary window's present mode.
#[derive(Resource, Debug)]
pub(crate) struct PresentModeRuntime {
    policy: PresentModePolicy,
    locked: bool,
    /// A hidden developer surface never reaches a display, so it never waits for one.
    hidden_surface: bool,
    observed_settings_generation: u64,
    /// Window that adopted the driver remedy; kept until the preference or window changes,
    /// since the render world withdraws its recommendation once Immediate is requested.
    remedy_adopted: Option<Entity>,
    /// `--frame-cap`, which outranks the saved limit for the whole session.
    launch_limit: Option<FrameRateLimit>,
    launch_reflex: Option<render_api::ReflexPreference>,
    /// The session's effective limit, shared with the pacer's cadence.
    limit: FrameRateLimit,
}

/// The primary window's display timing, refreshed by the main thread.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DisplayRefresh(pub(crate) DisplayTiming);

impl session_scope::ProcessScoped for PresentModeRuntime {}

impl PresentModeRuntime {
    #[must_use]
    pub(crate) fn from_startup(
        force_vsync: bool,
        no_vsync: bool,
        attributable_evidence: bool,
        hidden_surface: bool,
    ) -> Self {
        let preference = startup_preference(
            force_vsync || attributable_evidence,
            no_vsync,
            render_api::VsyncMode::DEFAULT,
        );
        Self {
            policy: PresentModePolicy::new(preference),
            locked: force_vsync || no_vsync || attributable_evidence,
            hidden_surface,
            observed_settings_generation: 0,
            remedy_adopted: None,
            launch_limit: None,
            launch_reflex: None,
            limit: FrameRateLimit::Unlimited,
        }
    }

    /// Pins Reflex for this process without editing the saved Video preference.
    #[must_use]
    pub(crate) fn with_launch_reflex(mut self, mode: Option<render_api::ReflexPreference>) -> Self {
        self.launch_reflex = mode;
        self
    }

    /// Session override shared by the pacer and Video settings.
    pub(crate) fn reflex_override(&self) -> Option<render_api::ReflexPreference> {
        self.launch_reflex
    }

    /// Applies `--frame-cap` in place of the saved limit for this session.
    #[must_use]
    pub(crate) fn with_launch_frame_cap(mut self, fps: Option<u32>) -> Self {
        self.launch_limit = fps
            .and_then(|fps| u16::try_from(fps).ok())
            .and_then(std::num::NonZeroU16::new)
            .map(FrameRateLimit::Fixed);
        if let Some(limit) = self.launch_limit {
            self.limit = limit;
        }
        self
    }

    /// The frame-rate limit in force: the launch cap, else the saved setting.
    #[must_use]
    pub(crate) const fn limit(&self) -> FrameRateLimit {
        self.limit
    }

    #[must_use]
    pub(crate) fn policy(&self) -> PresentModePolicy {
        self.policy.clone()
    }

    /// Returns the session VSync state a launch flag or evidence run pins, if any; `--no-vsync`
    /// pins the same Immediate-first presentation as the VSync Off setting.
    #[must_use]
    pub(crate) fn vsync_override(&self) -> Option<bool> {
        self.locked
            .then(|| self.policy.preference().intent() == PresentationIntent::Synchronized)
    }

    /// What presentation currently optimises for; hidden surfaces never wait for a display.
    #[must_use]
    pub(crate) fn intent(&self) -> PresentationIntent {
        if self.hidden_surface {
            PresentationIntent::Unpaced
        } else {
            self.policy.preference().intent()
        }
    }

    /// The window's present mode now: the probed surface's best mode for the intent, the driver
    /// remedy, or a request the renderer can fall back from before the probe completes.
    #[must_use]
    pub(crate) fn window_present_mode(&self) -> PresentMode {
        window_present_mode(self.selected_mode())
    }

    fn remedy_eligible(&self) -> bool {
        !self.hidden_surface && self.policy.preference() == PresentModePreference::Auto
    }

    /// The present mode as the renderer-independent kind.
    pub(crate) fn selected_mode(&self) -> PresentModeKind {
        if self.remedy_eligible()
            && (self.remedy_adopted.is_some()
                || self.policy.remedy() == PresentModeRemedy::UseImmediate)
        {
            return PresentModeKind::Immediate;
        }
        self.policy.capabilities().map_or_else(
            || initial_present_mode(self.intent()),
            |supported| select_present_mode(self.intent(), supported),
        )
    }

    #[cfg(test)]
    const fn locked(&self) -> bool {
        self.locked
    }

    #[cfg(test)]
    const fn observed_settings_generation(&self) -> u64 {
        self.observed_settings_generation
    }
}

/// Applies the VSync setting and keeps the window on the policy's present mode.
pub(crate) fn apply_present_mode(
    settings: Res<RuntimeSettings>,
    display: Option<Res<DisplayRefresh>>,
    mut runtime: ResMut<PresentModeRuntime>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
) {
    let Ok((entity, mut window)) = windows.single_mut() else {
        return;
    };
    let (generation, user_settings) = settings.user_settings_update();
    if generation > runtime.observed_settings_generation {
        if !runtime.locked {
            let preference = vsync_preference(user_settings.video.vsync);
            if preference != runtime.policy.preference() {
                runtime.remedy_adopted = None;
            }
            runtime.policy.set_preference(preference);
        }
        runtime.limit = runtime
            .launch_limit
            .unwrap_or(user_settings.video.frame_rate_limit);
        runtime.observed_settings_generation = generation;
    }
    if runtime
        .remedy_adopted
        .is_some_and(|adopted| adopted != entity)
    {
        runtime.remedy_adopted = None;
    }
    if runtime.remedy_eligible() && runtime.policy.remedy() == PresentModeRemedy::UseImmediate {
        runtime.remedy_adopted = Some(entity);
    }
    let selected = runtime.selected_mode();
    if let Some(display) = display {
        runtime.policy.publish_display_timing(
            display
                .0
                .with_vrr_preference(settings.user_settings_update().1.video.vrr),
        );
    }
    runtime
        .policy
        .publish_selection(runtime.policy.capabilities().map(|_| selected));
    if set_present_mode_if_changed(
        window.bypass_change_detection(),
        window_present_mode(selected),
    ) {
        window.set_changed();
    }
    // Fixed queue depth: adaptive depth changes reconfigured the surface and flickered on Windows.
    let latency = Some(render::frame_latency_for_vsync(
        runtime.intent() == PresentationIntent::Synchronized,
    ));
    if window.desired_maximum_frame_latency != latency {
        window.desired_maximum_frame_latency = latency;
    }
}

/// The session's preference at launch: `--no-vsync`, then forced VSync, then the saved choice.
pub(crate) const fn startup_preference(
    force_vsync: bool,
    no_vsync: bool,
    saved: render_api::VsyncMode,
) -> PresentModePreference {
    if no_vsync {
        PresentModePreference::NoVsync
    } else if force_vsync {
        PresentModePreference::Vsync
    } else {
        vsync_preference(saved)
    }
}

/// The request for a window whose surface is never probed. Bevy falls back from each in the
/// order [`select_present_mode`] prefers.
pub(crate) const fn unprobed_present_mode(intent: PresentationIntent) -> PresentMode {
    match intent {
        PresentationIntent::Synchronized => PresentMode::Fifo,
        PresentationIntent::TearFree => PresentMode::Mailbox,
        PresentationIntent::LowLatency | PresentationIntent::Unpaced => PresentMode::AutoNoVsync,
    }
}

/// The preference for a saved VSync choice; On stays automatic so the driver remedy can apply.
const fn vsync_preference(mode: render_api::VsyncMode) -> PresentModePreference {
    match mode {
        render_api::VsyncMode::On => PresentModePreference::Auto,
        render_api::VsyncMode::Off => PresentModePreference::NoVsync,
        render_api::VsyncMode::OffNoTearing => PresentModePreference::TearFree,
    }
}

/// Reports a real mode change so the caller only notifies window consumers when needed.
fn set_present_mode_if_changed(window: &mut Window, present_mode: PresentMode) -> bool {
    if window.present_mode == present_mode {
        false
    } else {
        window.present_mode = present_mode;
        true
    }
}

#[cfg(test)]
#[path = "present_mode/tests.rs"]
mod tests;
