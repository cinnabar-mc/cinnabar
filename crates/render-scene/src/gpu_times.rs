//! Timing observations published by the renderer.
use crate::RuntimeStage;
use std::time::Duration;
/// Converts a tick delta with the queue's nanoseconds-per-tick period.
#[must_use]
pub fn ticks_to_duration(ticks: u64, period_ns: f32) -> Duration {
    let nanos = (ticks as f64 * f64::from(period_ns)).round();
    Duration::from_nanos(if nanos >= u64::MAX as f64 {
        u64::MAX
    } else {
        nanos as u64
    })
}

/// How long each stage had a pass running, counting overlapping passes once; unmeasured stages
/// stay absent. Different stages can overlap, so their times never add up to a frame.
/// Metal pass queries sample vertex-start to fragment-end. Its labelled frame completion
/// latency is a CPU observation, not GPU execution time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuFrameTimes {
    stages: [Option<Duration>; RuntimeStage::GPU.len()],
}

impl Default for GpuFrameTimes {
    fn default() -> Self {
        Self {
            stages: [None; RuntimeStage::GPU.len()],
        }
    }
}

impl GpuFrameTimes {
    /// Publishes submission-to-callback latency without inventing GPU execution bounds.
    #[must_use]
    pub fn completion_latency(elapsed: Duration) -> Self {
        let mut frame = Self::default();
        frame.add(RuntimeStage::GpuFrameCompletionLatency, elapsed);
        frame
    }

    /// Adds a whole-frame span in nanoseconds of one host clock; invalid spans are ignored.
    #[must_use]
    pub fn with_frame_span(mut self, begin: u64, end: u64) -> Self {
        if span_validity(begin, end) == SpanValidity::Valid {
            self.add(RuntimeStage::GpuFrame, Duration::from_nanos(end - begin));
        }
        self
    }

    /// Adds the GPU gap before this frame, measured from the previous frame's last timestamp.
    #[must_use]
    pub fn with_idle(mut self, idle: Duration) -> Self {
        self.add(RuntimeStage::GpuIdle, idle);
        self
    }

    /// `None` when the stage is not GPU-timed or did not run in this frame.
    #[must_use]
    pub fn get(&self, stage: RuntimeStage) -> Option<Duration> {
        stage.gpu_index().and_then(|index| self.stages[index])
    }

    /// Measured stages in [`RuntimeStage::GPU`] order.
    pub fn iter(&self) -> impl Iterator<Item = (RuntimeStage, Duration)> + '_ {
        RuntimeStage::GPU
            .into_iter()
            .zip(self.stages)
            .filter_map(|(stage, duration)| duration.map(|duration| (stage, duration)))
    }

    fn add(&mut self, stage: RuntimeStage, duration: Duration) {
        if let Some(index) = stage.gpu_index() {
            let total = self.stages[index].get_or_insert(Duration::ZERO);
            *total = total.saturating_add(duration);
        }
    }
}

/// Classifies invalid samples before subtraction; Metal reports failed counters as `u64::MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanValidity {
    Valid,
    ZeroBegin,
    ZeroEnd,
    Reversed,
    Sentinel,
}

/// Checks both samples, with sentinel and missing-value errors taking priority over ordering.
pub fn span_validity(begin: u64, end: u64) -> SpanValidity {
    if begin == u64::MAX || end == u64::MAX {
        SpanValidity::Sentinel
    } else if begin == 0 {
        SpanValidity::ZeroBegin
    } else if end == 0 {
        SpanValidity::ZeroEnd
    } else if end < begin {
        SpanValidity::Reversed
    } else {
        SpanValidity::Valid
    }
}

/// Measures the union of each stage's valid tick spans; frame bounds are emitted only when
/// coverage spans the frame and no span already measured the whole frame.
#[must_use]
pub fn decode_spans(
    spans: impl IntoIterator<Item = (RuntimeStage, u64, u64)>,
    period_ns: f32,
    complete_frame: bool,
) -> GpuFrameTimes {
    let mut times = GpuFrameTimes::default();
    let mut bounds: Option<(u64, u64)> = None;
    let mut complete_frame = complete_frame;
    let mut spans: Vec<_> = spans
        .into_iter()
        .filter(|&(_, begin, end)| span_validity(begin, end) == SpanValidity::Valid)
        .collect();
    spans.sort_unstable_by_key(|&(stage, begin, _)| (stage as usize, begin));
    for passes in spans.chunk_by(|(stage, ..), (next, ..)| stage == next) {
        let stage = passes[0].0;
        complete_frame &= stage != RuntimeStage::GpuFrame;
        let (mut busy, mut covered) = (0, 0);
        for &(_, begin, end) in passes {
            busy += end.saturating_sub(begin.max(covered));
            covered = covered.max(end);
        }
        times.add(stage, ticks_to_duration(busy, period_ns));
        let begin = passes[0].1;
        bounds = Some(bounds.map_or((begin, covered), |(first, last)| {
            (first.min(begin), last.max(covered))
        }));
    }
    if complete_frame && let Some((first, last)) = bounds {
        times.add(
            RuntimeStage::GpuFrame,
            ticks_to_duration(last - first, period_ns),
        );
    }
    times
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes spans of one-nanosecond ticks.
    fn decode(spans: &[(RuntimeStage, u64, u64)]) -> GpuFrameTimes {
        decode_spans(spans.iter().copied(), 1.0, false)
    }

    /// Tile-based GPUs run a stage's passes together, so summing them reported 18 ms of a 3 ms frame.
    #[test]
    fn overlapping_passes_of_a_stage_count_once() {
        const MS: u64 = 1_000_000;
        let overlapping: Vec<_> = (0..7)
            .map(|pass| {
                let begin = MS + pass * MS / 10;
                (RuntimeStage::GpuTransparent, begin, begin + 26 * MS / 10)
            })
            .collect();
        assert_eq!(
            decode(&overlapping).get(RuntimeStage::GpuTransparent),
            Some(Duration::from_micros(3_200))
        );
    }

    #[test]
    fn a_stage_measures_the_union_of_its_passes() {
        let stage = RuntimeStage::GpuTransparent;
        let cases: [(&[(u64, u64)], u64); 6] = [
            (&[(100, 200), (300, 450)], 250),
            (&[(100, 200), (200, 300)], 200),
            (&[(100, 200), (150, 300)], 200),
            (&[(100, 400), (150, 200), (350, 380)], 300),
            (&[(300, 450), (100, 200), (150, 320)], 350),
            (&[(100, 200), (100, 200)], 100),
        ];
        for (spans, nanos) in cases {
            let spans: Vec<_> = spans
                .iter()
                .map(|&(begin, end)| (stage, begin, end))
                .collect();
            assert_eq!(
                decode(&spans).get(stage),
                Some(Duration::from_nanos(nanos)),
                "{spans:?}"
            );
        }
    }

    /// One stage's passes never shorten another's, and the frame still covers them all.
    #[test]
    fn overlapping_stages_keep_their_own_time() {
        let times = decode_spans(
            [
                (RuntimeStage::GpuTransparent, 150, 300),
                (RuntimeStage::GpuOpaque, 100, 250),
                (RuntimeStage::GpuTransparent, 280, 400),
            ],
            1.0,
            true,
        );
        for (stage, nanos) in [
            (RuntimeStage::GpuOpaque, 150),
            (RuntimeStage::GpuTransparent, 250),
            (RuntimeStage::GpuFrame, 300),
        ] {
            assert_eq!(times.get(stage), Some(Duration::from_nanos(nanos)));
        }
    }
}
