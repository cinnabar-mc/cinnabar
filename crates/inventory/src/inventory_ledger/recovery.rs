//! Bounds how long gestures wait for an authoritative restatement that a server may never send.

use super::{CellSurface, PlayerInventoryLedger};

/// How long an unverified surface refuses gestures before its retained values are trusted
/// again. Vanilla's request manager keeps no response deadline and refuses nothing meanwhile.
pub const INVENTORY_RECOVERY_WINDOW_MILLIS: u64 = 1_500;

impl PlayerInventoryLedger {
    /// Whether polling starts, ends or forgets any surface's recovery window.
    pub(super) fn recovery_work_due(&self, now_millis: u64) -> bool {
        CellSurface::ALL.into_iter().any(|surface| {
            let since = self.recovery_since_millis[surface as usize];
            match (self.surface_flagged(surface), since) {
                (true, Some(since)) => window_passed(since, now_millis),
                (flagged, since) => flagged || since.is_some(),
            }
        })
    }

    /// Lifts the gates a missing restatement left on each surface once its own window passes.
    /// Retained values, timed-out predictions and late answers keep their meaning; only the
    /// refusal ends.
    pub(super) fn poll_recovery(&mut self, now_millis: u64) {
        self.forget_settled_recovery();
        for surface in CellSurface::ALL {
            if !self.surface_flagged(surface) {
                continue;
            }
            let since = *self.recovery_since_millis[surface as usize].get_or_insert(now_millis);
            if !window_passed(since, now_millis) {
                continue;
            }
            tracing::debug!(target: "cinnabar::inventory_requests", ?surface,
                "no authoritative restatement arrived; trusting retained inventory");
            self.recovery_since_millis[surface as usize] = None;
            self.set_surface_recovering(surface, false);
            self.release_surface_gates(surface);
        }
    }

    /// Drops the window of every surface that no longer refuses gestures, so a later
    /// invalidation starts a full one.
    pub(super) fn forget_settled_recovery(&mut self) {
        for surface in CellSurface::ALL {
            if !self.surface_flagged(surface) {
                self.recovery_since_millis[surface as usize] = None;
            }
        }
    }
}

/// Whether a recovery window opened at `since` has run out.
const fn window_passed(since: u64, now_millis: u64) -> bool {
    now_millis.saturating_sub(since) >= INVENTORY_RECOVERY_WINDOW_MILLIS
}
