//! Cooperative frame scheduling. Elapsed time changes admission, never the guest fault limit.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// A target for all personal mod callbacks together; host calls can overshoot it.
const FRAME_TIME: Duration = Duration::from_millis(1);
type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

/// Identifies one guest instance independently of its position or component source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FrameOwner(u64);

impl FrameOwner {
    /// Allocates an identity that no replacement or later instance can reuse.
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("mod frame identity exhausted"),
        )
    }

    /// The identity as a plain number, for owners outside this crate.
    pub const fn get(self) -> u64 {
        self.0
    }
}

struct Schedule {
    clock: Clock,
    /// Whether wall-clock epoch ticks add poll boundaries; false when the caller owns time.
    epoch_yields: bool,
    enabled: bool,
    frame: u64,
    used: Duration,
    credits: BTreeMap<FrameOwner, i128>,
    pending: BTreeSet<FrameOwner>,
}

/// Shares time accounting with mandatory synchronous calls and every runnable frame owner.
#[derive(Clone)]
pub(crate) struct FrameTime(Arc<Mutex<Schedule>>);

impl Default for FrameTime {
    /// Reads time only at the scheduling boundary; tests supply a manual clock.
    fn default() -> Self {
        let origin = Instant::now();
        Self::new(Arc::new(move || origin.elapsed()), true)
    }
}

impl FrameTime {
    /// Creates a scheduler driven only by a caller-owned clock. Wall-clock epoch ticks never
    /// end its polls, so the number and order of clock samples depend only on guest fuel.
    pub(crate) fn with_clock(clock: Clock) -> Self {
        Self::new(clock, false)
    }

    /// Creates a scheduler with an elapsed-time source independent of guest observations.
    fn new(clock: Clock, epoch_yields: bool) -> Self {
        Self(Arc::new(Mutex::new(Schedule {
            clock,
            epoch_yields,
            enabled: false,
            frame: 0,
            used: Duration::ZERO,
            credits: Default::default(),
            pending: Default::default(),
        })))
    }

    /// Advances only on the host's frame boundary, never on a guest self-wake.
    pub(crate) fn reset(&self) {
        let mut state = self.0.lock().expect("mod time budget");
        state.frame = state.frame.wrapping_add(1);
        state.used = Duration::ZERO;
    }

    /// Adds equal shares, carries overshoot debt, and removes departed owners.
    pub(crate) fn configure(&self, owners: &[FrameOwner]) {
        let mut state = self.0.lock().expect("mod time budget");
        state.enabled = true;
        state.pending = owners.iter().copied().collect();
        state.credits.retain(|owner, _| owners.contains(owner));
        let share = FRAME_TIME.as_nanos() as i128 / owners.len().max(1) as i128;
        for owner in owners {
            let credit = state.credits.entry(*owner).or_default();
            *credit = (*credit + share).min(FRAME_TIME.as_nanos() as i128);
        }
    }

    /// Removes all scheduling state when an instance leaves this budget.
    pub(crate) fn forget(&self, owner: FrameOwner) {
        let mut state = self.0.lock().expect("mod time budget");
        state.credits.remove(&owner);
        state.pending.remove(&owner);
    }

    /// Whether the production host has installed a frame-wide schedule.
    pub(crate) fn enabled(&self) -> bool {
        self.0.lock().expect("mod time budget").enabled
    }

    /// Whether resumable calls also yield on wall-clock epoch ticks, besides fuel intervals.
    pub(crate) fn epoch_yields(&self) -> bool {
        self.0.lock().expect("mod time budget").epoch_yields
    }

    /// Whether two budget handles account against the same host frame boundaries.
    pub(crate) fn shares_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Samples scheduling time without borrowing a running guest's store.
    pub(crate) fn now(&self) -> Duration {
        let clock = self.0.lock().expect("mod time budget").clock.clone();
        clock()
    }

    /// Accounts synchronous work and cooperative polls against the same total and owner debt.
    pub(crate) fn charge(&self, owner: FrameOwner, elapsed: Duration) {
        let mut state = self.0.lock().expect("mod time budget");
        state.used = state.used.saturating_add(elapsed);
        if let Some(credit) = state.credits.get_mut(&owner) {
            *credit -= elapsed.as_nanos() as i128;
        }
    }

    /// Returns one owner slice only while both its fair share and the total permit work.
    pub(crate) fn slice(&self, owner: FrameOwner) -> Option<Slice> {
        let state = self.0.lock().expect("mod time budget");
        let credit = *state.credits.get(&owner)?;
        if credit <= 0 || state.used >= FRAME_TIME {
            return None;
        }
        let allowance = Duration::from_nanos(credit.min(u64::MAX as i128) as u64)
            .min(FRAME_TIME.saturating_sub(state.used));
        Some(Slice {
            time: self.clone(),
            frame: state.frame,
            allowance,
        })
    }

    /// Redistributes unused shares to owners that have not completed this frame.
    pub(crate) fn completed(&self, owner: FrameOwner) {
        let mut state = self.0.lock().expect("mod time budget");
        state.pending.remove(&owner);
        let Some(credit) = state.credits.get_mut(&owner) else {
            return;
        };
        let unused = (*credit).max(0);
        *credit -= unused;
        let share = unused / state.pending.len().max(1) as i128;
        for owner in state.pending.clone() {
            *state.credits.entry(owner).or_default() += share;
        }
    }
}

/// A single host-authorized poll window; self-wakes cannot create another one.
pub(crate) struct Slice {
    pub time: FrameTime,
    pub frame: u64,
    pub allowance: Duration,
}

#[cfg(test)]
impl FrameTime {
    /// Installs a deterministic elapsed-time source without sleeping or reading real time.
    pub(crate) fn fake(clock: impl Fn() -> Duration + Send + Sync + 'static) -> Self {
        Self::with_clock(Arc::new(clock))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_redistribute_and_overshoot_debt_survives_frame_reset() {
        let time = FrameTime::fake(|| Duration::ZERO);
        let [first, second] = [FrameOwner::new(), FrameOwner::new()];
        time.configure(&[first, second]);
        assert_eq!(time.slice(first).unwrap().allowance, FRAME_TIME / 2);
        time.charge(first, FRAME_TIME / 4);
        time.completed(first);
        assert_eq!(time.slice(second).unwrap().allowance, FRAME_TIME * 3 / 4);
        time.charge(second, FRAME_TIME);
        assert!(time.slice(second).is_none());
        time.reset();
        time.configure(&[first, second]);
        assert_eq!(time.slice(second).unwrap().allowance, FRAME_TIME / 4);
    }

    #[test]
    fn forgetting_an_owner_drops_debt_and_pending_redistribution() {
        let time = FrameTime::fake(|| Duration::ZERO);
        let [first, removed, survivor] = [FrameOwner::new(), FrameOwner::new(), FrameOwner::new()];
        time.configure(&[first, removed, survivor]);
        time.charge(removed, FRAME_TIME * 20);
        time.forget(removed);
        time.reset();
        time.completed(first);
        assert_eq!(time.slice(survivor).unwrap().allowance, FRAME_TIME / 3 * 2);
        assert!(time.slice(removed).is_none());
        time.charge(removed, Duration::ZERO);
        time.completed(removed);
        assert!(time.slice(removed).is_none());
        time.configure(&[removed]);
        assert_eq!(time.slice(removed).unwrap().allowance, FRAME_TIME);
    }
}
