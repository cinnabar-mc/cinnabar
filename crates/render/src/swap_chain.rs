//! Acquires swap chain textures after the frame is prepared, and times that wait wherever it falls.

use bevy::{
    app::SubApp,
    ecs::system::{ScheduleSystem, SystemParam},
    prelude::*,
    render::{
        Render, RenderSystems,
        sync_world::MainEntity,
        view::window::{
            DeferSwapChainAcquisition, acquire_deferred_swap_chains, prepare_windows,
            screenshot::RenderScreenshotTargets,
        },
    },
    window::PrimaryWindow,
};

#[cfg(test)]
#[path = "swap_chain/tests.rs"]
pub(crate) mod tests;

/// Where acquisition timers start and stop. One pair runs per frame, around the system that
/// acquires. CPU work between `Prepare` and `Render` must run before `LateStart`, so it overlaps
/// the wait instead of being timed as part of it.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AcquisitionTimers {
    EarlyStart,
    EarlyEnd,
    LateStart,
    LateEnd,
}

/// Tells which system acquires the primary window's texture this frame.
#[derive(SystemParam)]
pub(crate) struct LateAcquisition<'w, 's> {
    deferral: Option<Res<'w, DeferSwapChainAcquisition>>,
    screenshots: Option<Res<'w, RenderScreenshotTargets>>,
    primary: Query<'w, 's, MainEntity, With<PrimaryWindow>>,
}

impl LateAcquisition<'_, '_> {
    /// Whether the texture is acquired after `Prepare`. A captured window acquires early.
    pub(crate) fn expected(&self) -> bool {
        self.deferral.is_some()
            && !self.primary.iter().any(|window| {
                self.screenshots
                    .as_ref()
                    .is_some_and(|targets| targets.captures_window(window))
            })
    }
}

/// Run condition of the late timers; the early ones run on every other frame.
fn acquires_late(acquisition: LateAcquisition) -> bool {
    acquisition.expected()
}

/// Defers acquisition and orders its timers. Idempotent, so every timer's owner calls it.
pub(crate) fn install(render_app: &mut SubApp) {
    if render_app
        .world()
        .contains_resource::<DeferSwapChainAcquisition>()
    {
        return;
    }
    render_app
        .init_resource::<DeferSwapChainAcquisition>()
        .configure_sets(
            Render,
            (
                (
                    AcquisitionTimers::EarlyStart.before(prepare_windows),
                    AcquisitionTimers::EarlyEnd.after(prepare_windows),
                )
                    .in_set(RenderSystems::PrepareViews)
                    .run_if(not(acquires_late)),
                (
                    AcquisitionTimers::LateStart.before(acquire_deferred_swap_chains),
                    AcquisitionTimers::LateEnd.after(acquire_deferred_swap_chains),
                )
                    .after(RenderSystems::Prepare)
                    .before(RenderSystems::Render)
                    .run_if(acquires_late),
            ),
        );
}

/// Runs `start` and `end` once per frame, around the system that acquires.
pub(crate) fn time_acquisition<StartMarker, EndMarker>(
    render_app: &mut SubApp,
    start: impl IntoScheduleConfigs<ScheduleSystem, StartMarker> + Copy,
    end: impl IntoScheduleConfigs<ScheduleSystem, EndMarker> + Copy,
) {
    install(render_app);
    render_app.add_systems(
        Render,
        (
            start.in_set(AcquisitionTimers::EarlyStart),
            end.in_set(AcquisitionTimers::EarlyEnd),
            start.in_set(AcquisitionTimers::LateStart),
            end.in_set(AcquisitionTimers::LateEnd),
        ),
    );
}
