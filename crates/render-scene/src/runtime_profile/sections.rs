//! Divides `MainUpdate` and `RenderFrame` time that no named stage covers between their sections.

use super::budget_map::{NAMED_IN_RENDER, NAMED_IN_UPDATE};
use super::{RuntimeStage, RuntimeStageProfiler};
use bevy::prelude::Resource;
use std::time::Duration;
use web_time::Instant;

/// The update's open section. Each one ends where the next begins, so together with the named
/// stages they cover the whole update wherever the executor places a system.
#[derive(Resource, Debug, Default)]
pub struct UpdateSections(Sections);

/// The render schedule's open section, covering `RenderFrame` as [`UpdateSections`] do the update.
#[derive(Resource, Debug, Default)]
pub struct RenderSections(Sections);

#[derive(Debug, Default)]
struct Sections {
    open: Option<OpenSection>,
}

#[derive(Debug, Clone, Copy)]
struct OpenSection {
    stage: RuntimeStage,
    started: Instant,
    /// Named-stage nanoseconds recorded before the section opened.
    named: u64,
}

impl UpdateSections {
    #[must_use]
    pub fn open(&self) -> Option<RuntimeStage> {
        self.0.open.map(|open| open.stage)
    }

    /// Records the open section and starts `next`; `None` ends the update.
    pub fn enter(&mut self, profiler: &RuntimeStageProfiler, next: Option<RuntimeStage>) {
        self.0.enter(profiler, &NAMED_IN_UPDATE, next);
    }
}

impl RenderSections {
    #[must_use]
    pub fn open(&self) -> Option<RuntimeStage> {
        self.0.open.map(|open| open.stage)
    }

    /// Records the open section and starts `next`; `None` ends the render frame.
    pub fn enter(&mut self, profiler: &RuntimeStageProfiler, next: Option<RuntimeStage>) {
        debug_assert!(next.is_none_or(RuntimeStage::is_render_section));
        self.0.enter(profiler, &NAMED_IN_RENDER, next);
    }
}

impl Sections {
    /// Leaves the time of every stage marked in `named` out of the section it records.
    fn enter(
        &mut self,
        profiler: &RuntimeStageProfiler,
        named: &[bool; RuntimeStage::COUNT],
        next: Option<RuntimeStage>,
    ) {
        let Some(slow) = &profiler.state.slow else {
            return;
        };
        let now = Instant::now();
        let named = slow.named_nanos(named);
        if let Some(open) = self.open.take() {
            let inside = Duration::from_nanos(named.saturating_sub(open.named));
            let elapsed = now
                .saturating_duration_since(open.started)
                .saturating_sub(inside);
            profiler.record(open.stage, open.started, elapsed);
        }
        self.open = next.map(|stage| OpenSection {
            stage,
            started: now,
            named,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(profiler: &RuntimeStageProfiler, stage: RuntimeStage) -> (u64, Duration) {
        let sample = profiler.stage_samples().unwrap()[stage as usize];
        (sample.count, sample.total)
    }

    /// A named stage's time must not be reported again by the section around it.
    #[test]
    fn a_section_leaves_out_named_stages() {
        let profiler = RuntimeStageProfiler::for_gameplay(true, None);
        let mut sections = UpdateSections::default();
        sections.enter(&profiler, Some(RuntimeStage::UpdateInput));
        // Longer than the test can run, so any double count shows as a non-zero section.
        let named = Duration::from_secs(3_600);
        profiler.record(RuntimeStage::NetworkIngestion, Instant::now(), named);
        sections.enter(&profiler, Some(RuntimeStage::UpdateGameplay));
        assert_eq!(
            total(&profiler, RuntimeStage::UpdateInput),
            (1, Duration::ZERO)
        );
        // A stage nested in a named one is already in its parent's time.
        profiler.record(RuntimeStage::ActorAnimation, Instant::now(), named);
        sections.enter(&profiler, None);
        assert_eq!(total(&profiler, RuntimeStage::UpdateGameplay).0, 1);
        assert_eq!(sections.open(), None);
    }

    /// The sections fill what `RenderFrame` measures and no other row reports, so named stages,
    /// the surface wait it excludes and an earlier section must not be counted again.
    #[test]
    fn a_render_section_leaves_out_named_stages_and_the_surface_wait() {
        let named = Duration::from_secs(3_600);
        for inside in [
            RuntimeStage::RenderSubmission,
            RuntimeStage::IndirectPreparation,
            RuntimeStage::SurfacePreparation,
        ] {
            let profiler = RuntimeStageProfiler::for_gameplay(true, None);
            let mut sections = RenderSections::default();
            sections.enter(&profiler, Some(RuntimeStage::RenderSetup));
            profiler.record(inside, Instant::now(), named);
            sections.enter(&profiler, Some(RuntimeStage::RenderPrepare));
            assert_eq!(
                total(&profiler, RuntimeStage::RenderSetup),
                (1, Duration::ZERO),
                "{}",
                inside.name()
            );
        }
        for outside in [
            RuntimeStage::RenderTail,
            RuntimeStage::RenderSetup,
            RuntimeStage::OpaqueBatchPlanning,
            RuntimeStage::NetworkIngestion,
        ] {
            assert!(!NAMED_IN_RENDER[outside as usize], "{}", outside.name());
        }
    }

    #[test]
    fn entering_a_section_does_not_allocate() {
        let profiler = RuntimeStageProfiler::for_gameplay(false, None);
        profiler.begin_frame(true, false);
        let mut sections = UpdateSections::default();
        let ((), allocations) = test_alloc::count(|| {
            sections.enter(&profiler, Some(RuntimeStage::UpdateInput));
            sections.enter(&profiler, Some(RuntimeStage::UpdateGameplay));
            sections.enter(&profiler, None);
        });
        assert_eq!(allocations, 0);
    }
}
