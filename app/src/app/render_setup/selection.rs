//! Probes APIs separately, ranks eligible adapters, and exhausts device candidates.

use anyhow::{Context, Result, bail};
use launcher::graphics_backend::{Adapter, Backend, Platform, blocklist};
use launcher_host::renderer_startup::{Attempt, Stage, StartupGuard};

use super::device::log;

/// A saved Video choice this launch could not use, so Auto chose without it.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct VideoFallback {
    pub requested: Backend,
    pub reason: String,
}

/// Tries a saved Video choice, then Auto without that API for this launch; the environment is
/// strict. A `crashed` choice is skipped until the setting changes, unless Auto fails too. A choice
/// with no other `automatic` API to fall back to is always tried. `attempt` receives the Video
/// choice and the APIs this launch excludes.
pub(super) fn with_video_fallback<T>(
    environment: bool,
    video: Option<Backend>,
    crashed: Option<Backend>,
    automatic: &[Backend],
    mut attempt: impl FnMut(Option<Backend>, &[Backend]) -> Result<T>,
) -> Result<(T, Option<VideoFallback>)> {
    let fallback_exists = |requested: &Backend| automatic.iter().any(|api| api != requested);
    let Some(requested) = video.filter(|requested| !environment && fallback_exists(requested))
    else {
        return attempt(video, &[]).map(|renderer| (renderer, None));
    };
    let reason = if crashed == Some(requested) {
        launcher::graphics_backend::PREVIOUS_FAILURE_REASON.to_owned()
    } else {
        match attempt(video, &[]) {
            Ok(renderer) => return Ok((renderer, None)),
            Err(error) => format!("{error:#}"),
        }
    };
    log(format_args!(
        "WARNING: Graphics API {requested:?} from the Video setting cannot be used: {reason}; \
         trying Auto without it for this launch"
    ));
    match attempt(None, &[requested]) {
        Ok(renderer) => Ok((renderer, Some(VideoFallback { requested, reason }))),
        Err(error) if crashed == Some(requested) => {
            log(format_args!(
                "WARNING: Auto also failed: {error:#}; retrying {requested:?}"
            ));
            attempt(video, &[])
                .map(|renderer| (renderer, None))
                .with_context(|| format!("Auto also failed ({error:#})"))
        }
        Err(error) => Err(error).with_context(|| {
            format!("Graphics API {requested:?} cannot be used ({reason}), and Auto also failed")
        }),
    }
}

/// States the requested API, the API in use, why, and how driver rules affected Auto, for the
/// startup log and the performance report.
pub(super) fn summary(
    environment: Option<&[Backend]>,
    video: Option<Backend>,
    chosen: Backend,
    fallback: Option<&VideoFallback>,
    drivers: &FlaggedDrivers,
) -> String {
    let requested = match (environment, video) {
        (Some(apis), _) => format!("{apis:?} from WGPU_BACKEND"),
        (None, Some(api)) => format!("{api:?} from the Video setting"),
        (None, None) => "Auto".to_owned(),
    };
    let why = match fallback {
        Some(fallback) => format!(
            "Auto fallback because {:?} cannot be used: {}",
            fallback.requested, fallback.reason
        ),
        None if environment.is_some() || video.is_some() => "the requested API".to_owned(),
        None => "the first working API in automatic order".to_owned(),
    };
    let mut summary =
        format!("Renderer API: requested {requested}; using {chosen:?}; reason: {why}");
    if let Some(rule) = &drivers.used {
        summary.push_str("; used as a last resort despite its driver rule: ");
        summary.push_str(rule);
    }
    for rule in &drivers.skipped {
        summary.push_str("; skipped ");
        summary.push_str(rule);
    }
    summary
}

/// Retries exhausted automatic selection once with previously excluded APIs restored.
pub(super) fn with_recovery<T>(
    guard: &mut StartupGuard,
    allowed: &[Backend],
    explicit: bool,
    mut attempt: impl FnMut(&mut StartupGuard) -> Result<T>,
) -> Result<T> {
    loop {
        match attempt(guard) {
            Ok(selected) => return Ok(selected),
            Err(error) => {
                if explicit || !guard.retry_exclusions(allowed)? {
                    return Err(error);
                }
            }
        }
    }
}

/// Tries APIs together so their adapters rank against each other, except on Android: a faulty EGL
/// driver can end the process while it is probed, so each API waits until the earlier ones fail.
pub(super) fn try_apis<T>(
    platform: Platform,
    order: &[Backend],
    mut attempt: impl FnMut(&[Backend]) -> Result<T>,
) -> Result<T> {
    let (first, rest) = match platform {
        Platform::Android => order.split_at(order.len().min(1)),
        _ => (order, &[][..]),
    };
    rest.chunks(1).fold(attempt(first), |result, next| {
        result.or_else(|_| attempt(next))
    })
}

/// An enumerated adapter and the native resources needed to try it.
pub(super) struct Candidate<T> {
    pub backend: Backend,
    pub identity: Adapter,
    pub device_type: wgpu::DeviceType,
    /// The adapter, API and driver rule that make Auto prefer other hardware.
    pub driver_rule: Option<String>,
    pub native: T,
}

impl<T> Candidate<T> {
    /// Attributes native operations to this candidate's actual API and hardware.
    fn attempt(&self, stage: Stage, explicit: bool) -> Attempt {
        Attempt {
            backend: self.backend,
            adapter: Some(self.identity.clone()),
            stage,
            explicit,
        }
    }
}

/// Guards instance creation, enumeration and rejected-adapter cleanup for exactly one API.
pub(super) fn probe_backend<T>(
    guard: &mut StartupGuard,
    backend: Backend,
    explicit: bool,
    probe: impl FnOnce() -> Result<T>,
) -> Result<T> {
    guard.begin(Attempt {
        backend,
        adapter: None,
        stage: Stage::EnumeratingAdapters,
        explicit,
    })?;
    let result = probe();
    guard.failed()?;
    result
}

/// Applies the adapter name and software requests, which bind Auto and explicit APIs alike.
pub(super) fn matches_request<T>(
    candidate: &Candidate<T>,
    name: Option<&str>,
    software: bool,
) -> bool {
    name.is_none_or(|name| {
        candidate
            .identity
            .name
            .to_lowercase()
            .contains(&name.to_lowercase())
    }) && (!software || candidate.device_type == wgpu::DeviceType::Cpu)
}

/// The driver rules Auto met: flagged adapters it never tried, and the one it is using.
#[derive(Default)]
pub(super) struct FlaggedDrivers {
    skipped: Vec<String>,
    used: Option<String>,
}

impl FlaggedDrivers {
    /// Flags a candidate whose driver matches a rule; explicit APIs bypass the rules.
    pub(super) fn flag<T>(
        &mut self,
        candidate: &mut Candidate<T>,
        platform: Platform,
        explicit: bool,
    ) {
        if explicit {
            return;
        }
        let Some(reason) = blocklist::rejection(platform, candidate.backend, &candidate.identity)
        else {
            return;
        };
        let rule = format!(
            "{} ({:?}): {}",
            candidate.identity.name,
            candidate.backend,
            reason.trim_end_matches('.')
        );
        log(format_args!(
            "Renderer keeping driver {} as a last resort: {rule}",
            candidate.identity.driver_version
        ));
        // A retry probes the same API again.
        if !self.skipped.contains(&rule) {
            self.skipped.push(rule.clone());
        }
        candidate.driver_rule = Some(rule);
    }

    /// Records the candidate whose device is about to be created, flagged or not.
    pub(super) fn trying<T>(&mut self, candidate: &Candidate<T>) {
        self.used.clone_from(&candidate.driver_rule);
        if let Some(rule) = &self.used {
            log(format_args!("Renderer trying a flagged driver: {rule}"));
            self.skipped.retain(|skipped| skipped != rule);
        }
    }
}

/// Honors low-power hardware preference while keeping software behind unclassified hardware.
fn device_rank(kind: wgpu::DeviceType, preference: wgpu::PowerPreference) -> u8 {
    let low_power = preference == wgpu::PowerPreference::LowPower;
    match kind {
        wgpu::DeviceType::DiscreteGpu => u8::from(low_power),
        wgpu::DeviceType::IntegratedGpu => u8::from(!low_power),
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu => 4,
    }
}

/// Ranks hardware ahead of software and flagged drivers behind other hardware, then device types by
/// power preference and APIs by the platform's default order.
pub(super) fn rank<T>(
    candidates: &mut [Candidate<T>],
    platform: Platform,
    preference: wgpu::PowerPreference,
) {
    let order = platform.backends();
    candidates.sort_by_key(|candidate| {
        (
            candidate.device_type == wgpu::DeviceType::Cpu,
            candidate.driver_rule.is_some(),
            device_rank(candidate.device_type, preference),
            order
                .iter()
                .position(|backend| *backend == candidate.backend),
        )
    });
}

/// Tries every ranked candidate, retaining a sentinel for native creation and cleanup.
pub(super) fn try_candidates<T, R>(
    candidates: Vec<Candidate<T>>,
    guard: &mut StartupGuard,
    explicit: bool,
    mut create: impl FnMut(Candidate<T>) -> Result<R>,
) -> Result<R> {
    let mut remaining = candidates.into_iter();
    while let Some(candidate) = remaining.next() {
        let pending = candidate.attempt(Stage::FirstPresentation, explicit);
        guard.begin(candidate.attempt(Stage::CreatingDevice, explicit))?;
        match create(candidate) {
            Ok(renderer) => {
                // NVIDIA's driver can deadlock when leftover DX12 adapters are released while a new
                // DX12 device initializes, so leak them before any cleanup that can fail. Other
                // unused native resources must be dropped under their own API's sentinel.
                let (leaked, released): (Vec<_>, Vec<_>) = remaining.partition(|unused| {
                    pending.backend == Backend::Dx12 && unused.backend == Backend::Dx12
                });
                std::mem::forget(leaked);
                for unused in released {
                    probe_backend(guard, unused.backend, explicit, || {
                        drop(unused);
                        Ok(())
                    })?;
                }
                guard.begin(pending)?;
                return Ok(renderer);
            }
            Err(error) => {
                log(format_args!(
                    "Renderer {:?} initialization failed: {error:#}",
                    pending.backend
                ));
                guard.failed()?;
            }
        }
    }
    bail!(
        "No safe supported graphics adapter remains. See client.log and crashes; update GPU drivers or choose a Graphics API to retry."
    )
}

#[cfg(test)]
mod tests;
