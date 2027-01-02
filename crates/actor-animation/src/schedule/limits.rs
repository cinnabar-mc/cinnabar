//! Serial and budget overrides for deterministic schedule fixtures.
use super::*;
impl ActorAnimationStore {
    /// Test harnesses step synchronously unless explicitly exercising deferred publication.
    pub(super) fn background_enabled(&self) -> bool {
        #[cfg(test)]
        {
            self.schedule.deferred
        }
        #[cfg(not(test))]
        {
            !cfg!(any(feature = "test-support", target_arch = "wasm32"))
        }
    }

    #[cfg(not(any(test, feature = "test-support")))]
    pub(super) const fn parallel(&self) -> bool {
        true
    }

    #[cfg(not(any(test, feature = "test-support")))]
    pub(super) const fn world_budget(&self) -> usize {
        MAX_MOLANG_OPS_PER_WORLD_TICK
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn parallel(&self) -> bool {
        !self.schedule.serial
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn world_budget(&self) -> usize {
        self.schedule.world_budget
    }
}

/// Test-only overrides proving the parallel schedule matches the serial one.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
pub(crate) struct TestSchedule {
    pub(crate) serial: bool,
    #[cfg(test)]
    pub(crate) deferred: bool,
    pub(crate) world_budget: usize,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for TestSchedule {
    fn default() -> Self {
        Self {
            serial: false,
            #[cfg(test)]
            deferred: false,
            world_budget: MAX_MOLANG_OPS_PER_WORLD_TICK,
        }
    }
}
