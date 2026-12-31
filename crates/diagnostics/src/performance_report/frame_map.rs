//! The critical-path frame map: which lane sets the frame's pace, and what fills each lane.

use super::{BOUND_SHARE, Line, Percentiles, PerformanceReport, Recent, SHORTEST_SHOWN, millis};
use std::time::Duration;

/// One measurement over the frames that have it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameTimes {
    pub frames: usize,
    pub mean: Duration,
    pub times: Percentiles,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameMap {
    /// The main update on frames without and with a fixed-rate simulation tick.
    pub main_non_tick: Option<FrameTimes>,
    pub main_tick: Option<FrameTimes>,
    pub tick_stages: Vec<(String, Duration)>,
    /// Each frame's interval less its main update.
    pub between_updates: Option<FrameTimes>,
    pub lanes: Vec<LaneStages>,
}

/// Mean time per frame of one lane's stages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneStages {
    pub name: String,
    pub stages: Vec<StageRow>,
    /// The lane's time outside its top-level stages; `None` for a lane that is never summed.
    pub unattributed: Option<Duration>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageRow {
    pub name: String,
    /// How many listed stages contain this one.
    pub depth: usize,
    pub mean: Duration,
}

/// The lane that sets the median frame's length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitingLane {
    Main,
    Render,
    Gpu,
    /// No measured lane fills the frame, so it waits for the display, a cap or untimed work.
    Wait,
}

impl LimitingLane {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Main => "MAIN-BOUND",
            Self::Render => "RENDER-BOUND",
            Self::Gpu => "GPU-BOUND",
            Self::Wait => "DISPLAY/WAIT-BOUND",
        }
    }
}

impl PerformanceReport {
    /// The lane setting the pace, or `None` before any frame was measured. Lanes run side by
    /// side, so a long wait between updates belongs to whichever lane the main thread waits for.
    #[must_use]
    pub fn limiting_lane(&self) -> Option<LimitingLane> {
        let recent = self.recent.as_ref()?;
        if self.display.held_at_refresh || self.holds_cap(recent) {
            return Some(LimitingLane::Wait);
        }
        let (lane, median) = [
            (LimitingLane::Main, recent.main),
            (LimitingLane::Render, recent.render),
            (LimitingLane::Gpu, recent.gpu),
        ]
        .map(|(lane, times)| (lane, times.map_or(Duration::ZERO, |times| times.median)))
        .into_iter()
        .max_by_key(|(_, median)| *median)?;
        Some(if median < recent.frame.median.mul_f64(BOUND_SHARE) {
            LimitingLane::Wait
        } else {
            lane
        })
    }
}

impl FrameMap {
    pub(super) fn append(&self, lane: LimitingLane, recent: &Recent, lines: &mut Vec<Line>) {
        let median = |times: Option<Percentiles>| {
            times.map_or_else(|| "not measured".to_owned(), |times| millis(times.median))
        };
        lines.push(
            format!(
                "{} | main {} | between updates {} | render {} | GPU {} (medians)",
                lane.label(),
                median(recent.main),
                median(self.between_updates.map(|times| times.times)),
                median(recent.render),
                median(recent.gpu)
            )
            .into(),
        );
        lines.push(
            format!(
                "Main (non-tick): {} | Main (tick): {}",
                spread(self.main_non_tick),
                spread(self.main_tick)
            )
            .into(),
        );
        if !self.tick_stages.is_empty() {
            let stages = self
                .tick_stages
                .iter()
                .map(|(name, mean)| format!("{name} {:.3} ms", mean.as_secs_f64() * 1000.0))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("Tick stages (mean per tick): {stages}").into());
        }
        lines.push(
            format!(
                "Between updates (frame - main): {}",
                spread(self.between_updates)
            )
            .into(),
        );
        for lane in &self.lanes {
            lane.append(lines);
        }
    }
}

impl LaneStages {
    fn append(&self, lines: &mut Vec<Line>) {
        let shown: Vec<_> = self
            .stages
            .iter()
            .filter(|row| row.mean >= SHORTEST_SHOWN)
            .collect();
        if shown.is_empty() && self.unattributed.is_none() {
            return;
        }
        lines.push(format!("{} stages (mean per frame)", self.name).into());
        for row in shown {
            lines.push(
                format!(
                    "{:indent$}- {} {}",
                    "",
                    row.name,
                    millis(row.mean),
                    indent = row.depth * 2
                )
                .into(),
            );
        }
        if let Some(unattributed) = self.unattributed {
            lines.push(format!("- unattributed {}", millis(unattributed)).into());
        }
    }
}

fn spread(times: Option<FrameTimes>) -> String {
    times.map_or_else(
        || "none".to_owned(),
        |FrameTimes {
             frames,
             mean,
             times,
         }| {
            format!(
                "{} median / {} p99 / {} mean ({frames} frames)",
                millis(times.median),
                millis(times.p99),
                millis(mean)
            )
        },
    )
}
