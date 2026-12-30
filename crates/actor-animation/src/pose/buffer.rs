//! Reusable local-channel scratch for frame samples and motion-history merging.
use super::*;
use std::{
    cell::RefCell,
    ops::{Deref, DerefMut},
};

thread_local! {
    static SPARE: RefCell<Vec<Vec<LocalDelta>>> = const { RefCell::new(Vec::new()) };
}

/// A sampled endpoint returns its local-channel storage after composition and skin mapping.
pub(crate) struct PoseBuffer(Vec<LocalDelta>);

impl PoseBuffer {
    /// Starts a clean endpoint while retaining the previous sample's allocation.
    pub(crate) fn lease(len: usize) -> Self {
        Self::reuse(Vec::new(), len)
    }

    /// Resets a retired tick pose or leases a frame-sized allocation when no pose retired.
    pub(super) fn reuse(mut local: Vec<LocalDelta>, len: usize) -> Self {
        if local.capacity() == 0 {
            local = take();
        }
        local.clear();
        local.resize(len, LocalDelta::default());
        Self(local)
    }

    /// Keeps the sampled prefix and restores bones outside the shared mask span.
    pub(crate) fn restore_tail(&mut self, covered: usize, completed: &[LocalDelta]) {
        self.0.truncate(covered);
        self.0.extend_from_slice(&completed[covered..]);
    }

    /// Transfers storage into a completed tick that must retain its own history.
    pub(crate) fn into_vec(mut self) -> Vec<LocalDelta> {
        std::mem::take(&mut self.0)
    }
}
impl Deref for PoseBuffer {
    type Target = [LocalDelta];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for PoseBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for PoseBuffer {
    fn drop(&mut self) {
        let mut local = std::mem::take(&mut self.0);
        if local.capacity() == 0 {
            return;
        }
        local.clear();
        let _ = SPARE.try_with(|spare| spare.borrow_mut().push(local));
    }
}

/// Takes empty storage released by another endpoint on this sampling thread.
fn take() -> Vec<LocalDelta> {
    SPARE.with(|spare| spare.borrow_mut().pop().unwrap_or_default())
}
