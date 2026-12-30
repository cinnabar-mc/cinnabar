//! A replay-only frame with no ticking components can repeat its visits as a unit.
//! Keep the first visitor of each key so stopping halfway still retires exactly the
//! controls omitted from the new frame.

use super::{AnimationRecord, Animator, Arc};

#[derive(Default)]
pub(super) struct Settled {
    records: Vec<Arc<()>>,
    /// Last complete replay's shared timestamp, deferred until a component is needed.
    last: Option<f64>,
    now: Option<f64>,
    visited: usize,
    pub(super) dirty: bool,
}

impl Settled {
    /// Only the next immutable record in a validated replay sequence qualifies.
    pub(super) fn matches(&self, record: &AnimationRecord) -> bool {
        self.last.is_some()
            && self
                .records
                .get(self.visited)
                .zip(record.identity.as_ref())
                .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    }

    /// Defer timestamps and touches while this frame follows the same sequence.
    pub(super) fn take_repeat(&mut self, record: &AnimationRecord, now: f64) -> bool {
        if !self.matches(record) || !now.is_finite() || self.now.is_some_and(|at| at != now) {
            return false;
        }
        self.now = Some(now);
        self.visited += 1;
        true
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
                removed.met = self.settled.visit(removed.first_replay).1;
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
            || record.waits_for_render()
        {
            self.invalidate_settled();
            return 0;
        }
        self.settled.now = Some(now);
        self.settled.records.push(Arc::clone(identity));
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
        }
        self.settled.now = None;
        self.settled.visited = 0;
        self.settled.dirty = false;
    }
}
