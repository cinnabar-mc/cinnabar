//! Main owns admission and frame IDs. Render publishes a new immutable endpoint after each
//! configuration. Tickets never keep a surface alive, and driver calls never hold the exchange lock.

mod rendering;
mod timings;

use ::render_api::ReflexPreference;
use bevy::prelude::Resource;
use std::{
    num::NonZeroU64,
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};
use wgpu::{
    ReflexCapabilities, ReflexError, ReflexFrameReport, ReflexHandle, ReflexMarker, ReflexMode,
    ReflexSleepMode,
};

use super::{FramePacing, PacingClock};

pub(super) use rendering::install;
pub use timings::ReflexLatency;

/// A driver-independent reading for the performance report.
#[derive(Clone, Copy, Debug)]
pub struct ReflexStatusSnapshot {
    pub available: bool,
    pub boost: bool,
    pub markers: bool,
    pub timings: bool,
    pub requested: ReflexPreference,
    pub focused_gameplay: bool,
    pub effective: ReflexPreference,
    pub reason: &'static str,
    pub latency: Option<ReflexLatency>,
}

/// Operations may block or call back into the client on device loss.
trait ReflexBackend: Send + Sync {
    fn configure(&self, mode: ReflexSleepMode) -> Result<(), ReflexError>;
    fn sleep(&self) -> Result<(), ReflexError>;
    fn marker(&self, id: u64, marker: ReflexMarker) -> Result<(), ReflexError>;
    fn timings(&self) -> Result<Vec<ReflexFrameReport>, ReflexError>;
}

impl ReflexBackend for ReflexHandle {
    fn configure(&self, mode: ReflexSleepMode) -> Result<(), ReflexError> {
        self.set_reflex_sleep_mode(mode)
    }
    fn sleep(&self) -> Result<(), ReflexError> {
        self.reflex_sleep()
    }
    fn marker(&self, id: u64, marker: ReflexMarker) -> Result<(), ReflexError> {
        self.set_reflex_marker(id, marker)
    }
    fn timings(&self) -> Result<Vec<ReflexFrameReport>, ReflexError> {
        self.reflex_timings()
    }
}

struct Surface {
    generation: u64,
    caps: ReflexCapabilities,
    driver: Arc<dyn ReflexBackend>,
    marker_error: Mutex<Option<ReflexError>>,
    /// Render runs one tail at a time. An idle graph can flush inline despite opting into deferral.
    queued_start: std::sync::atomic::AtomicBool,
}

impl Surface {
    /// Issues only markers for the configuration that admitted this input.
    fn mark(&self, ticket: Ticket, marker: ReflexMarker) {
        if self.generation == ticket.generation && self.caps.markers {
            let result = self.driver.marker(ticket.id.get(), marker);
            transition(
                &mut self
                    .marker_error
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
                result.err(),
                "marker",
            );
        }
    }
}

/// Logs a persistent failure just once, including recovery after a transient resize.
fn transition(last: &mut Option<ReflexError>, error: Option<ReflexError>, operation: &str) {
    if *last != error {
        *last = error;
        if let Some(error) = error {
            bevy::log::warn!(%error, operation, "NVIDIA Reflex unavailable");
        } else {
            bevy::log::info!(operation, "NVIDIA Reflex recovered");
        }
    }
}

#[derive(Default)]
struct Published {
    surface: Option<Arc<Surface>>,
    latency: Option<(Instant, ReflexLatency)>,
}

#[derive(Clone, Default)]
struct Exchange(Arc<Mutex<Published>>);

impl Exchange {
    /// Borrow only long enough to copy or replace a publication.
    fn lock(&self) -> std::sync::MutexGuard<'_, Published> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A lease on the endpoint, independent of the render world's next publication.
    fn surface(&self) -> Option<Arc<Surface>> {
        self.lock().surface.clone()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Ticket {
    generation: u64,
    id: NonZeroU64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ReflexPolicy {
    mode: ReflexSleepMode,
    effective: ReflexPreference,
    reason: &'static str,
}

impl ReflexPolicy {
    /// Software always owns background cadence and unsupported surfaces.
    fn select(
        requested: ReflexPreference,
        gameplay: bool,
        caps: ReflexCapabilities,
        pacing: FramePacing,
    ) -> Self {
        let off = |reason| Self {
            mode: ReflexSleepMode::OFF,
            effective: ReflexPreference::Off,
            reason,
        };
        if !caps.supported {
            return off("unsupported adapter or backend");
        }
        if !gameplay {
            return off("suspended outside focused gameplay");
        }
        let (mode, effective, reason) = match requested {
            ReflexPreference::Off => return off("available"),
            ReflexPreference::On => (ReflexMode::On, requested, "available"),
            ReflexPreference::OnBoost if caps.boost => {
                (ReflexMode::OnBoost, requested, "available")
            }
            ReflexPreference::OnBoost => {
                (ReflexMode::On, ReflexPreference::On, "Boost unavailable")
            }
        };
        let interval = pacing.rate.map_or(Ok(0), |rate| {
            u32::try_from(1_000_000_000_u64.div_ceil(u64::from(rate.millihertz())))
        });
        let Ok(interval) = interval else {
            return off("software frame cap");
        };
        Self {
            mode: ReflexSleepMode::new(mode, interval),
            effective,
            reason,
        }
    }
}

/// A failed driver wait still contributes to the profiler before software takes over.
#[derive(Default)]
pub(super) struct DriverAdmission {
    pub(super) admitted: bool,
    pub(super) wait: Option<(Instant, Instant)>,
}

/// Process-lifetime admission state. Only the main world advances the ID sequence.
#[derive(Resource, Default)]
pub struct ReflexRuntime {
    exchange: Exchange,
    requested: ReflexPreference,
    gameplay: bool,
    applied: Option<(u64, ReflexSleepMode)>,
    error: Option<ReflexError>,
    last_id: Option<NonZeroU64>,
    pending_ticket: Option<Ticket>,
    current_ticket: Option<Ticket>,
    active: Option<(u64, ReflexPolicy)>,
}

impl ReflexRuntime {
    /// Updates the launch-resolved request without changing the software frame policy.
    pub fn request(&mut self, requested: ReflexPreference, focused_gameplay: bool) {
        self.requested = requested;
        self.gameplay = focused_gameplay;
        if !focused_gameplay {
            // Focus or the foreground screen can change after this frame sampled input.
            self.current_ticket = None;
            self.pending_ticket = None;
        }
    }

    /// Highest supported mode once Render has probed the primary surface.
    pub fn support(&self) -> Option<ReflexPreference> {
        self.exchange
            .lock()
            .surface
            .as_ref()
            .map(|s| match (s.caps.supported, s.caps.boost) {
                (false, _) => ReflexPreference::Off,
                (true, false) => ReflexPreference::On,
                (true, true) => ReflexPreference::OnBoost,
            })
    }

    /// Copies cached driver observations only. No GPU calls occur on the clipboard path.
    pub fn status(&self, now: Instant) -> ReflexStatusSnapshot {
        let published = self.exchange.lock();
        let caps = published
            .surface
            .as_ref()
            .map(|s| s.caps)
            .unwrap_or_default();
        let active = self.active.filter(|(generation, _)| {
            published
                .surface
                .as_ref()
                .is_some_and(|s| s.generation == *generation)
        });
        ReflexStatusSnapshot {
            available: caps.supported,
            boost: caps.boost,
            markers: caps.markers,
            timings: caps.timings,
            requested: self.requested,
            focused_gameplay: self.gameplay,
            effective: active.map_or(ReflexPreference::Off, |(_, policy)| policy.effective),
            reason: active.map_or("waiting for a configured surface", |(_, policy)| {
                policy.reason
            }),
            latency: published
                .latency
                .filter(|(at, _)| now.saturating_duration_since(*at) <= timings::WINDOW)
                .map(|(_, latency)| latency),
        }
    }

    /// Applies a changed request once per configuration.
    fn configure(&mut self, surface: &Surface, policy: ReflexPolicy) -> Result<(), ReflexError> {
        let next = (surface.generation, policy.mode);
        if surface.caps.supported && self.applied != Some(next) {
            self.applied = None;
            surface.driver.configure(policy.mode)?;
            self.applied = Some(next);
        }
        Ok(())
    }

    /// Only a successful wait on the current configuration can replace software pacing.
    pub(super) fn sleep(
        &mut self,
        pacing: FramePacing,
        clock: Option<&dyn PacingClock>,
    ) -> DriverAdmission {
        let Some(surface) = self.exchange.surface() else {
            self.applied = None;
            self.active = None;
            return DriverAdmission::default();
        };
        let mut policy = ReflexPolicy::select(self.requested, self.gameplay, surface.caps, pacing);
        let mut wait = None;
        let result = self.configure(&surface, policy).and_then(|()| {
            if policy.mode == ReflexSleepMode::OFF {
                return Ok(false);
            }
            let start = clock.map(|clock| (clock, clock.now()));
            let result = surface.driver.sleep();
            wait = start.map(|(clock, start)| (start, clock.now()));
            result.map(|()| true)
        });
        transition(&mut self.error, result.err(), "admission");
        if let Err(error) = result {
            policy.effective = ReflexPreference::Off;
            policy.reason = match error {
                ReflexError::SurfaceUnconfigured => "surface reconfiguring",
                ReflexError::DeviceLost => "device lost",
                ReflexError::Unsupported => "unsupported",
                _ => "driver error, software pacing",
            };
        }
        self.active = Some((surface.generation, policy));
        let admitted = result == Ok(true)
            && self
                .exchange
                .lock()
                .surface
                .as_ref()
                .is_some_and(|current| current.generation == surface.generation);
        DriverAdmission { admitted, wait }
    }

    /// Samples only focused gameplay, including Off mode, just before winit polls input.
    pub(super) fn input_sample(&mut self) {
        self.pending_ticket = None;
        if !self.gameplay {
            return;
        }
        let Some(surface) = self.exchange.surface().filter(|s| s.caps.markers) else {
            return;
        };
        let id = self
            .last_id
            .and_then(|id| id.checked_add(1))
            .unwrap_or(NonZeroU64::MIN);
        self.last_id = Some(id);
        let ticket = Ticket {
            id,
            generation: surface.generation,
        };
        self.pending_ticket = Some(ticket);
        surface.mark(ticket, ReflexMarker::InputSample);
    }

    /// Claims the input poll exactly once even if an update lacked a preceding handoff.
    pub(super) fn start(&mut self) {
        self.current_ticket = self.pending_ticket.take();
        self.mark_current(ReflexMarker::SimulationStart);
    }

    /// Leaves the ticket available until extraction has copied it.
    pub(super) fn end(&self) {
        self.mark_current(ReflexMarker::SimulationEnd);
    }

    /// Discards a simulation marker if Render has withdrawn or replaced its surface.
    fn mark_current(&self, marker: ReflexMarker) {
        if let Some(ticket) = self.current_ticket
            && let Some(surface) = self.exchange.surface()
        {
            surface.mark(ticket, marker);
        }
    }
}
