//! Render owns surface lifetimes, texture tags and submission markers.

#[cfg(test)]
#[path = "../tests/reflex.rs"]
mod tests;

use super::{
    Exchange, Published, ReflexHandle, ReflexMarker, ReflexRuntime, Surface, Ticket,
    timings::History,
};
use crate::{FrameSubmissions, swap_chain::AcquisitionTimers};
use bevy::{
    prelude::{App, IntoScheduleConfigs, Query, Res, ResMut, Resource, With, World, default},
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
        renderer::{FrameSubmission, RenderAdapter, frame_tail_submission, render_system},
        view::window::{
            ExtractedWindow, SurfaceData, acquire_deferred_swap_chains, create_surfaces,
            prepare_windows,
        },
    },
    window::PrimaryWindow,
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

#[derive(Resource, Default)]
struct RenderReflex {
    exchange: Exchange,
    generation: u64,
    configured: Option<(ReflexHandle, wgpu::SurfaceConfiguration)>,
    surface: Option<Arc<Surface>>,
    extracted_ticket: Option<Ticket>,
    history: History,
}

/// Installs the cross-world bridge only when the app uses the pipelined handoff.
pub(in crate::input_pacing) fn install(app: &mut App) {
    let exchange = app
        .world_mut()
        .get_resource_or_init::<ReflexRuntime>()
        .exchange
        .clone();
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .insert_resource(RenderReflex {
            exchange,
            ..default()
        })
        .add_systems(ExtractSchedule, extract_ticket)
        .add_systems(
            Render,
            (
                invalidate
                    .before(create_surfaces)
                    .in_set(RenderSystems::PrepareViews),
                publish
                    .after(create_surfaces)
                    .before(prepare_windows)
                    .in_set(RenderSystems::PrepareViews),
                tag_texture
                    .after(prepare_windows)
                    .after(acquire_deferred_swap_chains)
                    .after(AcquisitionTimers::LateEnd)
                    .before(before_graph)
                    .in_set(RenderSystems::Render),
                before_graph
                    .before(render_system)
                    .in_set(RenderSystems::Render),
                after_graph
                    .after(render_system)
                    .before(FrameSubmissions)
                    .in_set(RenderSystems::Render),
                poll.in_set(RenderSystems::PostCleanup),
            ),
        );
}

/// Always overwrite the previous ticket, even on a frame with no input markers.
fn extract_ticket(main: Extract<Res<ReflexRuntime>>, mut render: ResMut<RenderReflex>) {
    render.extracted_ticket = main.current_ticket;
}

impl RenderReflex {
    /// Invalidates tickets even when a repair configures the same handle and format.
    fn withdraw(&mut self) {
        if self.surface.take().is_some() {
            self.configured = None;
            self.history = History::default();
            *self.exchange.lock() = Published::default();
        }
    }

    /// Resolves an extracted ticket against this frame's live configuration.
    fn frame(&self) -> Option<(&Arc<Surface>, Ticket)> {
        let ticket = self.extracted_ticket?;
        let surface = self.surface.as_ref()?;
        (surface.generation == ticket.generation && surface.caps.markers)
            .then_some((surface, ticket))
    }
}

/// Bevy clears the recovery and color-space flags during configuration.
fn invalidate(
    windows: Query<(&ExtractedWindow, &SurfaceData), With<PrimaryWindow>>,
    mut render: ResMut<RenderReflex>,
) {
    if windows.single().is_ok_and(|(window, data)| {
        window
            .desired_maximum_frame_latency
            .is_some_and(|depth| depth.get() != data.configuration().desired_maximum_frame_latency)
            || data.needs_reconfiguration()
            || window.color_space_request_changed
            || window.size_changed
            || window.present_mode_changed
    }) {
        render.withdraw();
    }
}

/// Probe once per configured primary surface, before either acquisition path.
fn publish(
    windows: Query<&SurfaceData, With<PrimaryWindow>>,
    adapter: Option<Res<RenderAdapter>>,
    mut render: ResMut<RenderReflex>,
) {
    let configured = windows
        .single()
        .ok()
        .filter(|data| !data.needs_reconfiguration())
        .and_then(|data| Some((data.surface()?, data.configuration())));
    let (Some((surface, config)), Some(adapter)) = (configured, adapter) else {
        render.withdraw();
        return;
    };
    let handle = surface.reflex_handle();
    if render
        .configured
        .as_ref()
        .is_some_and(|(old, configuration)| old.is_same_surface(&handle) && configuration == config)
    {
        return;
    }
    render.withdraw();
    render.generation = render.generation.wrapping_add(1);
    let endpoint = Arc::new(Surface {
        generation: render.generation,
        caps: surface.reflex_capabilities(&adapter),
        driver: Arc::new(handle.clone()),
        marker_error: Default::default(),
        queued_start: default(),
    });
    render.configured = Some((handle, config.clone()));
    render.surface = Some(endpoint.clone());
    render.exchange.lock().surface = Some(endpoint);
}

/// A retained drawable may still have last frame's ID, including across a skipped extraction.
fn tag_texture(
    windows: Query<(&ExtractedWindow, Option<&SurfaceData>), With<PrimaryWindow>>,
    mut render: ResMut<RenderReflex>,
) {
    let Ok((window, data)) = windows.single() else {
        render.withdraw();
        return;
    };
    if data.is_none_or(|data| {
        data.surface().is_none()
            || (data.needs_reconfiguration() && window.swap_chain_texture.is_none())
    }) {
        render.withdraw();
    }
    if let Some(texture) = &window.swap_chain_texture {
        let id = render.frame().map_or(0, |(_, ticket)| ticket.id.get());
        texture.set_reflex_frame_id(id);
        if id != 0 && render.surface.as_ref().is_some_and(|s| s.caps.timings) {
            render.history.tag(id, Instant::now());
        }
    }
}

/// Use Bevy's exact deferral decision, including inline screenshots and GPU readbacks.
fn before_graph(world: &World) {
    let Some((surface, ticket)) = world.resource::<RenderReflex>().frame() else {
        return;
    };
    if let Some((tail, _)) = frame_tail_submission(world) {
        let surface = surface.clone();
        surface.queued_start.store(true, Ordering::Relaxed);
        tail.defer(move || {
            if surface.queued_start.swap(false, Ordering::Relaxed) {
                surface.mark(ticket, ReflexMarker::RenderSubmitStart);
            }
        });
    } else {
        surface.mark(ticket, ReflexMarker::RenderSubmitStart);
    }
}

/// Bevy executes this immediately for inline submissions and before a deferred present otherwise.
fn after_graph(render: Res<RenderReflex>, submission: Option<Res<FrameSubmission>>) {
    let Some((surface, ticket)) = render.frame() else {
        return;
    };
    if let Some(submission) = submission {
        let surface = surface.clone();
        submission.after_submit(move || {
            // With no command buffers Bevy flushes an empty batch inline. Discard both
            // markers instead of reporting a submission ending before it started.
            if !surface.queued_start.swap(false, Ordering::Relaxed) {
                surface.mark(ticket, ReflexMarker::RenderSubmitEnd);
            }
        });
    } else {
        surface.mark(ticket, ReflexMarker::RenderSubmitEnd);
    }
}

/// Poll only from Render and publish a small copyable result.
fn poll(mut render: ResMut<RenderReflex>) {
    let render = &mut *render;
    if let Some(surface) = &render.surface
        && surface.caps.timings
        && render.history.due()
    {
        let latency = render.history.poll(surface.driver.as_ref(), Instant::now());
        render.exchange.lock().latency = latency;
    }
}
