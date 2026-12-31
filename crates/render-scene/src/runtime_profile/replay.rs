//! Shared main/render counters. Only history checkpoints and reports read the arrays.
use super::{AtomicU64, Ordering, RuntimeStageProfiler};

macro_rules! reasons {
    ($kind:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $kind { $($variant),+ }
        impl $kind {
            const LABELS: &'static [&'static str] = &[$($label),+];
        }
    };
}

reasons!(FastReplayMiss {
    NoOrigin => "no_origin",
    SourceChanged => "source_changed",
    TickDue => "tick_due",
    PreviewUnavailable => "preview_unavailable",
    NotSettled => "not_settled",
    Streaming => "streaming",
    HudUnsettled => "hud_unsettled",
    DebugOverlay => "debug_overlay",
    InputEvent => "input_event",
    InputApplyFailed => "input_apply_failed",
    HandoffFailed => "handoff_failed",
});

reasons!(RawHalMiss {
    NotFastFrame => "not_fast_frame",
    GpuTimingDetail => "gpu_timing_detail",
    PendingCommandsOrStaging => "pending_commands_or_staging",
    SurfaceUnavailable => "surface_unavailable",
    NotDirectOutput => "not_direct_output",
    DepthStoreRetained => "depth_store_retained",
    SkyUncaptured => "sky_uncaptured",
    UnsupportedTarget => "unsupported_target",
    UnsupportedDepth => "unsupported_depth",
    UnsupportedPhase => "unsupported_phase",
    TerrainUnsupported => "terrain_unsupported",
    CullViewChanged => "cull_view_changed",
    UiUnsupported => "ui_unsupported",
    HandActive => "hand_active",
    SkyNotWitnessed => "sky_not_witnessed",
    RecordFailed => "record_failed",
});

/// Hits and named nonzero miss counts, materialized only for a report.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReplayCounts {
    pub hits: u64,
    pub misses: Vec<(&'static str, u64)>,
}

const FAST: usize = FastReplayMiss::LABELS.len() + 1;
const RAW: usize = RawHalMiss::LABELS.len() + 1;

#[derive(Debug, Default)]
pub(crate) struct Counters {
    fast: [AtomicU64; FAST],
    raw: [AtomicU64; RAW],
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Snapshot {
    fast: [u64; FAST],
    raw: [u64; RAW],
}

impl Counters {
    /// Take a baseline without stopping either writer.
    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            fast: self.fast.each_ref().map(|v| v.load(Ordering::Relaxed)),
            raw: self.raw.each_ref().map(|v| v.load(Ordering::Relaxed)),
        }
    }
}

impl Snapshot {
    /// Subtract the same baseline used for the frame history window.
    pub(super) fn since(self, base: Self) -> (ReplayCounts, ReplayCounts) {
        let counts = |now: &[u64], then: &[u64], labels: &'static [&'static str]| ReplayCounts {
            hits: now[0].wrapping_sub(then[0]),
            misses: labels
                .iter()
                .enumerate()
                .filter_map(|(i, &name)| {
                    let count = now[i + 1].wrapping_sub(then[i + 1]);
                    (count != 0).then_some((name, count))
                })
                .collect(),
        };
        (
            counts(&self.fast, &base.fast, FastReplayMiss::LABELS),
            counts(&self.raw, &base.raw, RawHalMiss::LABELS),
        )
    }
}

impl RuntimeStageProfiler {
    /// Count a redraw submitted without the main schedule.
    pub fn record_fast_replay_hit(&self) {
        if let Some(slow) = &self.state.slow {
            slow.replay.fast[0].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Attribute a full update to its first failed admission condition.
    pub fn record_fast_replay_miss(&self, reason: FastReplayMiss) {
        if let Some(slow) = &self.state.slow {
            slow.replay.fast[1 + reason as usize].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Count a successful direct recording on the render thread.
    pub fn record_raw_hal_hit(&self) {
        if let Some(slow) = &self.state.slow {
            slow.replay.raw[0].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Attribute a fallback to its first failed direct recording condition.
    pub fn record_raw_hal_miss(&self, reason: RawHalMiss) {
        if let Some(slow) = &self.state.slow {
            slow.replay.raw[1 + reason as usize].fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[test]
fn raw_report_separates_output_depth_and_sky_fallbacks() {
    let counters = Counters::default();
    let baseline = counters.snapshot();
    for reason in [
        RawHalMiss::NotDirectOutput,
        RawHalMiss::DepthStoreRetained,
        RawHalMiss::SkyUncaptured,
    ] {
        counters.raw[1 + reason as usize].fetch_add(1, Ordering::Relaxed);
    }
    let (_, raw) = counters.snapshot().since(baseline);
    assert_eq!(
        raw.misses,
        [
            ("not_direct_output", 1),
            ("depth_store_retained", 1),
            ("sky_uncaptured", 1),
        ]
    );
}
