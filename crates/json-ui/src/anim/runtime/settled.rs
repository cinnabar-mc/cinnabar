//! Replay ticking controls individually and defer the remaining visits as a unit.
//! Keep the first visitor of each key so stopping halfway still retires exactly the
//! controls omitted from the new frame.

use super::{AnimationRecord, Animator, Arc};

#[derive(Default)]
pub(super) struct Settled {
    records: Vec<(Arc<()>, std::ops::Range<usize>)>,
    /// Indices into each immutable record, sampled controls followed by tick-only controls.
    active: Vec<usize>,
    /// Last complete replay's shared timestamp, deferred until a component is needed.
    last: Option<f64>,
    now: Option<f64>,
    visited: usize,
    pub(super) dirty: bool,
}

impl Settled {
    /// A complete replay validated the records and found no running chains.
    pub(super) fn idle(&self) -> bool {
        self.last.is_some() && self.active.is_empty() && !self.dirty
    }

    /// A validated record needs only its active samples, in original event order.
    pub(super) fn active(&self, record: &AnimationRecord) -> Option<&[usize]> {
        self.last?;
        let (identity, range) = self.records.get(self.visited)?;
        Arc::ptr_eq(identity, record.identity.as_ref()?).then(|| &self.active[range.clone()])
    }

    /// Defer timestamps and touches while this frame follows the same sequence.
    pub(super) fn take_repeat(
        &mut self,
        record: &AnimationRecord,
        now: f64,
    ) -> Option<std::ops::Range<usize>> {
        self.active(record)?;
        if !now.is_finite() || self.now.is_some_and(|at| at != now) {
            return None;
        }
        self.now = Some(now);
        let range = self.records[self.visited].1.clone();
        self.visited += 1;
        Some(range)
    }

    /// Record shared controls in each visiting paint, since each checks its own turns.
    pub(super) fn track(&mut self, index: usize) {
        self.active.push(index);
        self.records.last_mut().unwrap().1.end = self.active.len();
    }

    /// Translate an active slot back to its original record index.
    pub(super) fn index(&self, slot: usize) -> usize {
        self.active[slot]
    }

    /// The timestamp and touch a deferred replay would have written.
    pub(super) fn visit(&self, first: usize) -> (Option<f64>, bool) {
        let touched = self.last.is_some() && first != 0 && first <= self.visited;
        (if touched { self.now } else { self.last }, touched)
    }
}

impl Animator {
    /// Restore deferred state before a fresh sample, an event, or a partial replay.
    pub(super) fn invalidate_settled(&mut self) {
        if self.settled.last.is_some() {
            for component in self.components.values_mut() {
                let (last, touched) = self.settled.visit(component.first_replay);
                component.last = last.unwrap();
                component.touched = touched;
            }
            for removed in self.destroyed.values_mut() {
                // A tick may just have destroyed a new root during this replay.
                if removed.first_replay != 0 {
                    removed.met = self.settled.visit(removed.first_replay).1;
                }
            }
            self.settled.last = None;
        }
        self.settled.dirty = true;
    }

    /// Learn a sequence only from successful, replayable records sharing one clock.
    pub(super) fn begin_replay(&mut self, record: &AnimationRecord, now: f64) -> usize {
        let Some(identity) = &record.identity else {
            return 0;
        };
        if self.settled.dirty {
            return 0;
        }
        if self.settled.last.is_some()
            || !now.is_finite()
            || self.settled.now.is_some_and(|at| at != now)
        {
            self.invalidate_settled();
            return 0;
        }
        self.settled.now = Some(now);
        let start = self.settled.active.len();
        self.settled
            .records
            .push((Arc::clone(identity), start..start));
        self.settled.records.len()
    }

    /// Skip retirement only after the entire settled frame replayed.
    pub(super) fn retire_untouched(&mut self) {
        if self.settled.last.is_some() {
            if self.settled.visited == self.settled.records.len() {
                self.settled.last = self.settled.now.take();
                self.settled.visited = 0;
                return;
            }
            self.invalidate_settled();
        }
        let mut clean = !self.settled.dirty && !self.settled.records.is_empty();
        self.components.retain(|_, component| {
            let keep = std::mem::take(&mut component.touched);
            if keep && clean {
                clean = component.first_replay != 0;
            }
            keep
        });
        self.destroyed.retain(|_, removed| {
            let keep = std::mem::take(&mut removed.met);
            clean &= !keep || removed.first_replay != 0;
            keep
        });
        if clean {
            self.settled.last = self.settled.now;
        } else {
            self.settled.records.clear();
            self.settled.active.clear();
        }
        self.settled.now = None;
        self.settled.visited = 0;
        self.settled.dirty = false;
    }
}
