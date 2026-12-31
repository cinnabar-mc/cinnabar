//! Moves the primary surface's revocable handle and the admitted frame in opposite
//! directions at extraction. The render tail can still be presenting an older frame.

use bevy::{
    app::SubApp,
    prelude::{IntoScheduleConfigs, Query, Res, ResMut, Resource, With},
    render::{
        Render, RenderSystems,
        renderer::{FrameSubmission, RenderAdapter, render_system},
        view::window::{ExtractedWindow, SurfaceData, create_surfaces, need_surface_configuration},
    },
    window::PrimaryWindow,
};
use render_api::ReflexMode;
use std::{
    any::Any,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use wgpu::{ReflexError, ReflexHandle, ReflexMarker, ReflexSleepMode};

use super::{FramePacing, PacingClock};

/// A stalled driver should not cost another full timeout on each software frame.
const TIMEOUT_BACKOFF: Duration = Duration::from_secs(1);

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
trait Driver: Any + Send + Sync {
    fn same_surface(&self, other: &dyn Driver) -> bool;
    fn mode(&self) -> ReflexSleepMode;
    fn configure(&self, mode: ReflexSleepMode) -> Result<(), ReflexError>;
    fn sleep(&self) -> Result<(), ReflexError>;
    fn mark(&self, id: u64, marker: ReflexMarker) -> Result<(), ReflexError>;
}

impl Driver for ReflexHandle {
    fn same_surface(&self, other: &dyn Driver) -> bool {
        (other as &dyn Any)
            .downcast_ref::<Self>()
            .is_some_and(|handle| self.is_same_surface(handle))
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

    fn mark(&self, id: u64, marker: ReflexMarker) -> Result<(), ReflexError> {
        self.set_reflex_marker(id, marker)
    }
}

/// Each configuration has a separate lifetime, even when Bevy reuses the same surface.
struct Endpoint {
    driver: Box<dyn Driver>,
    active: AtomicBool,
}

impl Endpoint {
    /// Only the render world can retire this configuration.
    fn new(driver: impl Driver + 'static) -> Arc<Self> {
        Arc::new(Self {
            driver: Box::new(driver),
            active: AtomicBool::new(true),
        })
    }

    fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

/// A submission keeps the configuration and ID that admitted its input.
struct Frame {
    endpoint: Arc<Endpoint>,
    id: u64,
}

impl Frame {
    /// A broken span must not tag a later drawable.
    fn mark(&self, marker: ReflexMarker) -> bool {
        self.endpoint.active() && self.endpoint.driver.mark(self.id, marker).is_ok()
    }

    /// A drawable kept across frames must lose its old ID if admission changes.
    fn begin_submit(frame: Option<Self>, texture: Option<&wgpu::SurfaceTexture>) -> Option<Self> {
        let texture = texture?;
        let frame = frame.filter(|frame| frame.mark(ReflexMarker::RenderSubmitStart));
        texture.set_reflex_frame_id(frame.as_ref().map_or(0, |frame| frame.id));
        frame
    }

    /// Close on the submitting thread, before Bevy presents the image.
    fn end_submit(self, submission: &FrameSubmission) {
        submission.after_submit(move || {
            self.mark(ReflexMarker::RenderSubmitEnd);
        });
    }
}

/// Process-wide availability for the active primary window.
#[derive(Resource, Default)]
pub struct ReflexPacing {
    endpoint: Option<Arc<Endpoint>>,
    // Keep the previous driver until OFF succeeds, even if the window has changed.
    enabled: Option<Arc<Endpoint>>,
    unsupported: bool,
    retry_at: Option<Instant>,
    frame: Option<Frame>,
}

impl ReflexPacing {
    /// Whether the current surface can offer the Video selector.
    pub fn available(&self) -> bool {
        self.endpoint.is_some() && !self.unsupported
    }

    /// A resize can pause admission while the same surface still supports Reflex.
    fn current(&self) -> Option<&Arc<Endpoint>> {
        self.endpoint
            .as_ref()
            .filter(|endpoint| !self.unsupported && endpoint.active())
    }

    /// Retains a negative response only for the configuration that returned it.
    fn replace(&mut self, endpoint: Option<&Arc<Endpoint>>) {
        if let (Some(current), Some(next)) = (&self.endpoint, endpoint)
            && Arc::ptr_eq(current, next)
        {
            return;
        }
        self.endpoint = endpoint.cloned();
        self.unsupported = false;
        self.retry_at = None;
    }

    /// A revoked handle has no driver left to disable. A live one can retry next frame.
    fn disable(&mut self) -> bool {
        if let Some(enabled) = &self.enabled {
            match enabled.driver.configure(ReflexSleepMode::OFF) {
                Ok(()) => {}
                // In-place repair can restore the old mode even after publishing a new endpoint.
                Err(ReflexError::SurfaceUnconfigured)
                    if self
                        .endpoint
                        .as_ref()
                        .is_some_and(|current| !enabled.driver.same_surface(&*current.driver)) => {}
                Err(_) => return false,
            }
            self.enabled = None;
        }
        true
    }

    /// Only a successful driver wait replaces software admission.
    pub(super) fn admit(
        &mut self,
        pacing: FramePacing,
        handed: u64,
        clock: &dyn PacingClock,
    ) -> bool {
        self.frame = None;
        let Some(endpoint) = self
            .current()
            .filter(|_| pacing.reflex != ReflexMode::Off)
            .cloned()
        else {
            self.disable();
            return false;
        };
        // DX12 surfaces can share a device. Finish cleanup before enabling a replacement.
        if self
            .enabled
            .as_ref()
            .is_some_and(|old| !Arc::ptr_eq(old, &endpoint))
            && !self.disable()
        {
            return false;
        }
        if self.retry_at.is_some_and(|retry| clock.now() < retry) {
            return false;
        }
        self.retry_at = None;
        let mode = sleep_mode(pacing);
        let result = if self.enabled.is_none() || endpoint.driver.mode() != mode {
            endpoint.driver.configure(mode)
        } else {
            Ok(())
        };
        let result = result.and_then(|()| {
            self.enabled.get_or_insert_with(|| endpoint.clone());
            if !endpoint.active() {
                return Err(ReflexError::SurfaceUnconfigured);
            }
            endpoint.driver.sleep()
        });
        match result {
            Ok(()) if endpoint.active() => {
                self.frame = Some(Frame {
                    endpoint,
                    id: handed + 1,
                });
                return true;
            }
            Ok(()) | Err(ReflexError::SurfaceUnconfigured) => {}
            Err(ReflexError::Timeout) => self.retry_at = Some(clock.now() + TIMEOUT_BACKOFF),
            Err(_) => {
                self.unsupported = true;
                self.disable();
            }
        }
        false
    }

    /// Begins the frame admitted at the preceding handoff.
    pub(super) fn start(&mut self) {
        self.frame = self.frame.take().filter(|frame| {
            frame.mark(ReflexMarker::SimulationStart) && frame.mark(ReflexMarker::InputSample)
        });
    }

    /// Finishes the update before extraction hands its ID to rendering.
    pub(super) fn end(&mut self) {
        self.frame = self
            .frame
            .take()
            .filter(|frame| frame.mark(ReflexMarker::SimulationEnd));
    }
}

#[derive(Resource, Default)]
struct RenderReflex {
    surface: Option<ReflexHandle>,
    endpoint: Option<Arc<Endpoint>>,
    frame: Option<Frame>,
}

impl RenderReflex {
    /// Invalidate both the extracted frame and any concurrent admission on the old swap chain.
    fn withdraw(&mut self) {
        if let Some(endpoint) = self.endpoint.take() {
            endpoint.active.store(false, Ordering::Release);
        }
        self.surface = None;
        self.frame = None;
    }
}

/// Exchanges owned values while both worlds are on the main thread.
pub(super) fn install(render: &mut SubApp) {
    let Some(mut extract) = render.take_extract() else {
        return;
    };
    render.init_resource::<RenderReflex>().add_systems(
        Render,
        (
            withdraw_before_configure
                .after(crate::present_mode::SurfaceLatencySet)
                .after(RenderSystems::ExtractCommands)
                .before(create_surfaces)
                .run_if(need_surface_configuration),
            begin_submit
                .in_set(RenderSystems::Render)
                .before(render_system),
            end_submit
                .in_set(RenderSystems::Render)
                .after(render_system)
                .before(crate::FrameSubmissions),
        ),
    );
    render.set_extract(move |main, render| {
        let mut pacing = main.resource_mut::<ReflexPacing>();
        let mut current = render.resource_mut::<RenderReflex>();
        current.frame = pacing.frame.take();
        pacing.replace(current.endpoint.as_ref());
        extract(main, render);
    });
}

/// Bevy clears the repair request while configuring the surface in place.
fn withdraw_before_configure(mut current: ResMut<RenderReflex>) {
    current.withdraw();
}

/// Late acquisition follows resource uploads. Start the graph span only with a drawable.
fn begin_submit(
    mut current: ResMut<RenderReflex>,
    windows: Query<(&SurfaceData, &ExtractedWindow), With<PrimaryWindow>>,
    adapter: Res<RenderAdapter>,
) {
    let Some((surface, window)) = windows
        .single()
        .ok()
        .filter(|(data, _)| !data.needs_reconfiguration())
        .and_then(|(data, window)| data.surface().map(|surface| (surface, window)))
    else {
        current.withdraw();
        return;
    };
    let handle = surface.reflex_handle();
    if current
        .surface
        .as_ref()
        .is_none_or(|known| !known.is_same_surface(&handle))
    {
        current.withdraw();
        let caps = surface.reflex_capabilities(&adapter);
        if caps.supported && caps.markers && caps.boost {
            current.endpoint = Some(Endpoint::new(handle.clone()));
        }
        current.surface = Some(handle);
    }
    current.frame = Frame::begin_submit(current.frame.take(), window.swap_chain_texture.as_deref());
}

/// Bevy may submit inline or in the render tail after returning the world.
fn end_submit(mut current: ResMut<RenderReflex>, submission: Res<FrameSubmission>) {
    if let Some(frame) = current.frame.take() {
        frame.end_submit(&submission);
    }
}

#[cfg(test)]
mod tests;
