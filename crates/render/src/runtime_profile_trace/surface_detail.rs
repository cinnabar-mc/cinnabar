//! Distinguish configuration from a newly acquired image during slow Windows frames.
use bevy::{
    prelude::*,
    render::{
        Render, RenderSystems,
        view::{
            cleanup_view_targets_for_resize, clear_view_attachments, prepare_view_attachments,
            window::{ExtractedWindow, SurfaceData, create_surfaces, prepare_windows},
        },
    },
    window::RawHandleWrapper,
};
use render_scene::RuntimeStageProfiler;
use std::time::{Duration, Instant};

#[derive(Resource, Default)]
struct Probe {
    started: Option<Instant>,
    pending: bool,
    missing_image: Option<Entity>,
}

/// Bracket Bevy's systems only in detailed captures. Other scheduled work may
/// still run inside either interval, so these are upper bounds on driver waits.
pub(super) fn install(app: &mut bevy::app::SubApp) {
    app.init_resource::<Probe>().add_systems(
        Render,
        (
            before_config
                .after(clear_view_attachments)
                .after(cleanup_view_targets_for_resize)
                .before(create_surfaces),
            before_acquire
                .after(create_surfaces)
                .before(prepare_windows),
            after_acquire
                .after(prepare_windows)
                .before(prepare_view_attachments),
        )
            .in_set(RenderSystems::PrepareViews),
    );
}

/// Record whether any window requested a new surface or a changed configuration.
fn before_config(
    mut probe: ResMut<Probe>,
    windows: Query<(&ExtractedWindow, Option<&SurfaceData>), With<RawHandleWrapper>>,
    profiler: Res<RuntimeStageProfiler>,
) {
    probe.pending = windows.iter().any(|(window, data)| {
        window.size_changed
            || window.present_mode_changed
            || data.is_none_or(SurfaceData::needs_reconfiguration)
    });
    probe.started = probe.pending.then(Instant::now);
    if probe.pending {
        profiler.trace_marker("surface_config_start");
    }
}

const SLOW_FRAME: Duration = Duration::from_millis(16);

/// Track an empty swapchain slot across preparation to distinguish an acquired image from reuse.
fn before_acquire(
    mut probe: ResMut<Probe>,
    windows: Query<(Entity, &ExtractedWindow, &SurfaceData)>,
    profiler: Res<RuntimeStageProfiler>,
) {
    if probe.pending {
        profiler.trace_marker("surface_config_end");
    }
    if let Some(elapsed) = probe
        .started
        .map(|start| start.elapsed())
        .filter(|t| *t >= SLOW_FRAME)
    {
        bevy::log::info!("slow surface configuration interval {elapsed:?}");
    }
    probe.missing_image = windows
        .iter()
        .find(|(_, window, data)| data.surface().is_some() && window.swap_chain_texture.is_none())
        .map(|(id, _, _)| id);
    if windows.is_empty() {
        profiler.trace_marker("surface_unavailable");
    }
    probe.started = probe.missing_image.map(|_| Instant::now());
}

/// Report the actual mode, queue limit and image transition for a slow preparation interval.
fn after_acquire(mut probe: ResMut<Probe>, windows: Query<(&ExtractedWindow, &SurfaceData)>) {
    let Some(elapsed) = probe
        .started
        .take()
        .map(|start| start.elapsed())
        .filter(|t| *t >= SLOW_FRAME)
    else {
        return;
    };
    let window = probe.missing_image.and_then(|id| windows.get(id).ok());
    let acquired = window.is_some_and(|(window, _)| window.swap_chain_texture.is_some());
    let config = window.map(|(_, data)| {
        let config = data.configuration();
        (config.present_mode, config.desired_maximum_frame_latency)
    });
    bevy::log::info!(
        "slow surface preparation interval {elapsed:?} config_pending={} acquired={acquired} mode_latency={config:?}",
        probe.pending
    );
}
