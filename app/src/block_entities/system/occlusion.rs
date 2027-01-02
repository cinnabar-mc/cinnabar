//! Retains ordered terrain probes without carrying a visibility verdict across a mesh change.

use std::cell::RefCell;

use chunk_pipeline::WorldStream;
use meshing::occlusion::OcclusionBudget;
use session_world::visibility::CaveVisibilityCache;
use world::SubChunkKey;

use super::culling::DrawBounds;

#[derive(PartialEq)]
struct Source {
    eye: [f32; 3],
    terrain: u64,
    mesh: (u64, u64, u64, u64, usize, Option<i32>),
    pending: usize,
    uploaded: u64,
    policy: u64,
}

struct Probe {
    bounds: DrawBounds,
    hidden: bool,
    remaining: usize,
    sections_end: usize,
}

/// Every hit consumes the original probe budget. A changed prefix invalidates the
/// suffix, whose probes may have had a different budget available.
#[derive(Default)]
pub(super) struct Occlusion {
    source: Option<Source>,
    probes: Vec<Probe>,
    sections: Vec<(SubChunkKey, bool)>,
    next: usize,
    budget: OcclusionBudget,
}

impl Occlusion {
    /// Starts a new ordered scan. Empty scenes avoid touching mesh publication state.
    pub(super) fn begin(&mut self) {
        self.next = 0;
        self.budget = OcclusionBudget::default();
    }

    /// Checks the exact rendered-section answers used by a previous terrain proof.
    pub(super) fn hides(
        &mut self,
        stream: &WorldStream,
        cave: &CaveVisibilityCache,
        eye: [f32; 3],
        bounds: DrawBounds,
    ) -> bool {
        if self.budget.remaining() == 0 {
            return false;
        }
        if self.next == 0 {
            let source = Source {
                eye,
                terrain: stream.collision_store().content_revision(),
                mesh: stream.terrain_publication_revision(),
                pending: stream.unacknowledged_mesh_count(),
                uploaded: stream.stats().publication_stages.mesh_uploads_acknowledged,
                policy: stream.mesh_render_revision(),
            };
            if self.source.as_ref() != Some(&source) {
                self.source = Some(source);
                self.probes.clear();
                self.sections.clear();
            }
        }
        self.sample(
            bounds,
            |key| cave.is_visible(key) && cave.rendered.contains_key(&key),
            |budget, drawn| {
                stream.terrain_hides_box(budget, eye, bounds.low, bounds.high, |_, key| drawn(key))
            },
        )
    }

    /// Records only the sections actually consulted, including failed face checks.
    fn sample(
        &mut self,
        bounds: DrawBounds,
        drawn: impl Fn(SubChunkKey) -> bool,
        evaluate: impl FnOnce(&mut OcclusionBudget, &dyn Fn(SubChunkKey) -> bool) -> bool,
    ) -> bool {
        let start = self.probes[..self.next]
            .last()
            .map_or(0, |p| p.sections_end);
        let index = self.next;
        self.next += 1;
        if let Some(probe) = self.probes.get(index)
            && probe.bounds == bounds
            && self.sections[start..probe.sections_end]
                .iter()
                .all(|&(key, visible)| drawn(key) == visible)
        {
            self.budget = OcclusionBudget::new(probe.remaining);
            return probe.hidden;
        }
        self.probes.truncate(index);
        self.sections.truncate(start);
        let sections = RefCell::new(&mut self.sections);
        let hidden = evaluate(&mut self.budget, &|key| {
            let visible = drawn(key);
            let mut sections = sections.borrow_mut();
            if sections.len() == start || sections.last().is_none_or(|&(last, _)| last != key) {
                sections.push((key, visible));
            }
            visible
        });
        self.probes.push(Probe {
            bounds,
            hidden,
            remaining: self.budget.remaining(),
            sections_end: self.sections.len(),
        });
        hidden
    }

    /// Releases records for entities absent from this scan.
    pub(super) fn finish(&mut self) {
        self.probes.truncate(self.next);
        self.sections
            .truncate(self.probes.last().map_or(0, |p| p.sections_end));
    }

    /// Reports the work charged to the frame, including replayed proofs.
    #[cfg(feature = "tracy")]
    pub(super) fn remaining(&self) -> usize {
        self.budget.remaining()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_preserves_budget_and_observes_visibility_and_bounds_changes() {
        let mut cache = Occlusion::default();
        let key = SubChunkKey::new(0, 0, 4, 0);
        let mut bounds = DrawBounds {
            low: [0.0; 3],
            high: [1.0; 3],
            occludable: true,
        };
        let probe = |budget: &mut OcclusionBudget, drawn: &dyn Fn(SubChunkKey) -> bool| {
            *budget = OcclusionBudget::new(17);
            drawn(key)
        };
        cache.begin();
        assert!(cache.sample(bounds, |_| true, probe));
        cache.finish();
        cache.begin();
        assert!(cache.sample(bounds, |_| true, |_, _| panic!("repeated probe")));
        assert_eq!(cache.budget.remaining(), 17);
        cache.begin();
        assert!(!cache.sample(bounds, |_| false, probe));
        cache.begin();
        bounds.high[0] = 2.0;
        assert!(cache.sample(bounds, |_| false, |_, _| true));
    }
}
