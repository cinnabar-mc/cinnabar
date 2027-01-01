//! Watches live play for a driver or display holding frames at the refresh rate with VSync off.

use bevy::{
    prelude::{App, IntoScheduleConfigs, Last, Res, ResMut, Resource, Time},
    time::Real,
};
use client_shell::menu::MenuRuntime;
use render::FramePacing;
use render_model::{FrameRateContext, RefreshCapMonitor, RefreshCapRequest, frame_rate_target};
use render_scene::RuntimeStageProfiler;

use super::update_frame_pacing;
use crate::present_mode::{DisplayRefresh, PresentModeRuntime};

/// The latest reading, shared by the performance report and the Video settings.
#[derive(Resource, Debug, Default)]
pub(crate) struct RefreshCapWatch(RefreshCapMonitor);

impl session_scope::ProcessScoped for RefreshCapWatch {}

impl RefreshCapWatch {
    pub(crate) const fn held(&self) -> bool {
        self.0.held()
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<RefreshCapWatch>().add_systems(
        Last,
        (watch_refresh_cap, publish_to_menu)
            .chain()
            .after(update_frame_pacing),
    );
}

fn watch_refresh_cap(
    time: Res<Time<Real>>,
    presentation: Res<PresentModeRuntime>,
    settings: Res<client_state::RuntimeSettings>,
    display: Res<DisplayRefresh>,
    pacing: Res<FramePacing>,
    profiler: Option<Res<RuntimeStageProfiler>>,
    mut watch: ResMut<RefreshCapWatch>,
) {
    let now = time.elapsed();
    let intent = presentation.intent();
    let request = RefreshCapRequest {
        intent,
        mode: presentation.selected_mode(),
        frame_cap: frame_rate_target(
            intent,
            presentation.limit(),
            display
                .0
                .with_vrr_preference(settings.user_settings_update().1.video.vrr),
            FrameRateContext::Gameplay,
        ),
        refresh: display.0.refresh,
    };
    // Menus, background windows and required limits pace frames below the player's own cap.
    let measurable = pacing.rate == request.frame_cap;
    watch.0.update(now, request, measurable, |since| {
        let since = time.last_update()?.checked_sub(now.saturating_sub(since))?;
        profiler.as_ref()?.refresh_cap_frames(since)
    });
}

fn publish_to_menu(
    watch: Res<RefreshCapWatch>,
    reflex: Option<Res<render::ReflexPacing>>,
    menu: Option<ResMut<MenuRuntime>>,
) {
    let Some(mut menu) = menu else { return };
    if menu.held_at_refresh() != watch.held() {
        menu.set_held_at_refresh(watch.held());
    }
    let available = reflex.is_some_and(|reflex| reflex.available());
    if menu.reflex_available() != available {
        menu.set_reflex_available(available);
    }
}

#[cfg(test)]
#[path = "refresh_cap/tests.rs"]
pub(crate) mod tests;
