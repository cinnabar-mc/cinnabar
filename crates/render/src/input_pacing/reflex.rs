//! Moves the primary surface's revocable handle and the admitted frame in opposite
//! directions at extraction. The render tail can still be presenting an older frame.

use bevy::{
    app::SubApp,
    prelude::{IntoScheduleConfigs, Query, Res, ResMut, Resource, With},
    render::{
        Render, RenderSystems,
        renderer::{FrameSubmission, RenderAdapter, render_system},
        view::window::{ExtractedWindow, SurfaceData},
    },
    window::PrimaryWindow,
};
use render_api::ReflexMode;
use wgpu::{ReflexError, ReflexHandle, ReflexMarker, ReflexSleepMode};

use super::FramePacing;

/// Uses the final rate after the menu, VRR and player ceilings have been combined.
fn sleep_mode(pacing: FramePacing) -> ReflexSleepMode {
    let mode = match pacing.reflex {
        ReflexMode::Off => return ReflexSleepMode::OFF,
        ReflexMode::On => wgpu::ReflexMode::On,
        ReflexMode::OnBoost => wgpu::ReflexMode::OnBoost,
    };
    let interval = pacing
        .rate
        .map_or(0, |rate| 1_000_000_000u32.div_ceil(rate.millihertz()));
    ReflexSleepMode::new(mode, interval)
}

/// Non-owning operations shared by input admission and the render tail.
trait Driver: Clone {
    fn same(&self, other: &Self) -> bool;
    fn mode(&self) -> ReflexSleepMode;
    fn configure(&self, mode: ReflexSleepMode) -> Result<(), ReflexError>;
    fn sleep(&self) -> Result<(), ReflexError>;
    fn mark(&self, id: u64, marker: ReflexMarker);
}

impl Driver for ReflexHandle {
    fn same(&self, other: &Self) -> bool {
        self.is_same_surface(other)
    }

    fn mode(&self) -> ReflexSleepMode {
        self.reflex_sleep_mode()
    }

    fn configure(&self, mode: ReflexSleepMode) -> Result<(), ReflexError> {
        self.set_reflex_sleep_mode(mode)
    }

    fn sleep(&self) -> Result<(), ReflexError> {
        self.reflex_sleep()
    }

    fn mark(&self, id: u64, marker: ReflexMarker) {
        // A resize can revoke a frame between markers.
        let _ = self.set_reflex_marker(id, marker);
    }
}

/// A submission must keep the exact surface and ID that admitted its input.
struct Frame<H> {
    handle: H,
    id: u64,
}

impl<H: Driver> Frame<H> {
    /// Marks the first input sample after the event loop returns.
    fn start(&self) {
        self.handle.mark(self.id, ReflexMarker::SimulationStart);
        self.handle.mark(self.id, ReflexMarker::InputSample);
    }

    /// Closes simulation before waiting for the render world.
    fn end(&self) {
        self.handle.mark(self.id, ReflexMarker::SimulationEnd);
    }

    /// A drawable kept across frames must lose its old ID if admission changes.
    fn begin_submit(
        frame: Option<Self>,
        current: &H,
        texture: Option<&wgpu::SurfaceTexture>,
    ) -> Option<Self> {
        let frame = frame.filter(|frame| frame.handle.same(current));
        if let Some(frame) = &frame {
            frame.handle.mark(frame.id, ReflexMarker::RenderSubmitStart);
        }
        if let Some(texture) = texture {
            texture.set_reflex_frame_id(frame.as_ref().map_or(0, |frame| frame.id));
        }
        frame
    }

    /// Close on the submitting thread, before Bevy presents the image.
    fn end_submit(self, submission: &FrameSubmission)
    where
        H: Send + 'static,
    {
        submission.after_submit(move || self.handle.mark(self.id, ReflexMarker::RenderSubmitEnd));
    }
}

struct Endpoint<H> {
    handle: H,
    enabled: bool,
    unsupported: bool,
}

impl<H: Driver> Endpoint<H> {
    /// Retains a negative driver response only until the surface changes.
    fn replace(slot: &mut Option<Self>, handle: Option<&H>) {
        if let (Some(current), Some(handle)) = (slot.as_ref(), handle)
            && current.handle.same(handle)
        {
            return;
        }
        if let Some(old) = slot.as_ref()
            && old.enabled
        {
            let _ = old.handle.configure(ReflexSleepMode::OFF);
        }
        *slot = handle.map(|handle| Self {
            handle: handle.clone(),
            enabled: false,
            unsupported: false,
        });
    }

    /// A failed or cancelled sleep leaves admission to the ordinary pacer.
    fn admit(&mut self, pacing: FramePacing, handed: u64) -> Option<Frame<H>> {
        if self.unsupported {
            return None;
        }
        let mode = sleep_mode(pacing);
        if !mode.is_enabled() && !self.enabled {
            return None;
        }
        if let Err(error) = self.apply(mode) {
            if error != ReflexError::SurfaceUnconfigured {
                self.unsupported = true;
                if self.enabled {
                    let _ = self.handle.configure(ReflexSleepMode::OFF);
                    self.enabled = false;
                }
            }
            return None;
        }
        self.enabled.then(|| Frame {
            handle: self.handle.clone(),
            id: handed + 1,
        })
    }

    /// Another surface on the same DX12 device can change the mode.
    fn apply(&mut self, mode: ReflexSleepMode) -> Result<(), ReflexError> {
        if !mode.is_enabled() || self.handle.mode() != mode {
            self.handle.configure(mode)?;
        }
        self.enabled = mode.is_enabled();
        if self.enabled {
            self.handle.sleep()?;
        }
        Ok(())
    }
}

/// Process-wide availability for the active primary window.
#[derive(Resource, Default)]
pub struct ReflexPacing {
    endpoint: Option<Endpoint<ReflexHandle>>,
    frame: Option<Frame<ReflexHandle>>,
}

impl ReflexPacing {
    /// Whether the current surface can offer the Video selector.
    pub fn available(&self) -> bool {
        self.endpoint
            .as_ref()
            .is_some_and(|endpoint| !endpoint.unsupported)
    }

    /// Only a successful driver wait replaces software admission.
    pub(super) fn admit(&mut self, pacing: FramePacing, handed: u64) -> bool {
        self.frame = self
            .endpoint
            .as_mut()
            .and_then(|endpoint| endpoint.admit(pacing, handed));
        self.frame.is_some()
    }

    /// Begins the frame admitted at the preceding handoff.
    pub(super) fn start(&self) {
        if let Some(frame) = &self.frame {
            frame.start();
        }
    }

    /// Finishes the current update before extraction hands its ID to rendering.
    pub(super) fn end(&self) {
        if let Some(frame) = &self.frame {
            frame.end();
        }
    }
}

#[derive(Resource, Default)]
struct RenderReflex {
    surface: Option<(ReflexHandle, bool)>,
    frame: Option<Frame<ReflexHandle>>,
}

/// Exchanges owned values while both worlds are on the main thread.
pub(super) fn install(render: &mut SubApp) {
    let Some(mut extract) = render.take_extract() else {
        return;
    };
    render.init_resource::<RenderReflex>().add_systems(
        Render,
        (
            begin_submit.before(render_system),
            end_submit
                .after(render_system)
                .before(crate::FrameSubmissions),
        )
            .in_set(RenderSystems::Render),
    );
    render.set_extract(move |main, render| {
        let mut pacing = main.resource_mut::<ReflexPacing>();
        let mut current = render.resource_mut::<RenderReflex>();
        current.frame = pacing.frame.take();
        let handle = current
            .surface
            .as_ref()
            .filter(|(_, supported)| *supported)
            .map(|(handle, _)| handle);
        Endpoint::replace(&mut pacing.endpoint, handle);
        extract(main, render);
    });
}

/// Checks identity after both early and late acquisition, including same-window repairs.
fn begin_submit(
    mut current: ResMut<RenderReflex>,
    windows: Query<(&SurfaceData, &ExtractedWindow), With<PrimaryWindow>>,
    adapter: Res<RenderAdapter>,
) {
    let Some((surface, window)) = windows
        .single()
        .ok()
        .and_then(|(data, window)| data.surface().map(|surface| (surface, window)))
    else {
        current.surface = None;
        current.frame = None;
        return;
    };
    let handle = surface.reflex_handle();
    if current
        .surface
        .as_ref()
        .is_none_or(|(known, _)| !known.is_same_surface(&handle))
    {
        let caps = surface.reflex_capabilities(&adapter);
        current.surface = Some((handle.clone(), caps.supported && caps.markers && caps.boost));
    }
    current.frame = Frame::begin_submit(
        current.frame.take(),
        &handle,
        window.swap_chain_texture.as_deref(),
    );
}

/// Bevy may submit inline or in the render tail after returning the world.
fn end_submit(mut current: ResMut<RenderReflex>, submission: Res<FrameSubmission>) {
    if let Some(frame) = current.frame.take() {
        frame.end_submit(&submission);
    }
}

#[cfg(test)]
mod tests;
