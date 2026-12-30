//! Serializes handled termination with sentinel writes, never with native driver calls.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, TryLockError, Weak},
    time::{Duration, Instant},
};

/// Releases the OS lock when its owner finishes, including across inherited descriptors.
#[derive(Debug)]
pub(super) struct Lease(pub(super) fs::File);

impl Drop for Lease {
    /// Unlocks before closing so a child awaiting exec cannot retain the parent's lease.
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "could not release renderer startup lease");
        }
    }
}

#[derive(Default)]
pub(super) struct Active {
    terminating: bool,
    leases: Vec<(PathBuf, Weak<Lease>)>,
}

static ACTIVE: Mutex<Active> = Mutex::new(Active {
    terminating: false,
    leases: Vec::new(),
});

impl Active {
    /// Records ownership without extending the OS lease beyond the startup guard.
    pub(super) fn register(&mut self, sentinel: &Path, lease: &Arc<Lease>) {
        self.leases.retain(|(_, lease)| lease.strong_count() != 0);
        self.leases
            .push((sentinel.to_owned(), Arc::downgrade(lease)));
    }

    /// Revokes future writes, cancels only sentinels still leased by this process and gives up
    /// their leases, which no later write here can need.
    fn cancel(&mut self) {
        self.terminating = true;
        for (sentinel, lease) in self.leases.drain(..) {
            let Some(lease) = lease.upgrade() else {
                continue;
            };
            if let Err(error) = fs::remove_file(sentinel)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%error, "could not cancel renderer startup on termination");
            }
            if let Err(error) = lease.0.unlock() {
                tracing::warn!(%error, "could not release renderer startup on termination");
            }
        }
    }
}

/// Holds cancellation off during file mutation and rejects work after handled termination.
pub(super) fn active() -> anyhow::Result<MutexGuard<'static, Active>> {
    let active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
    anyhow::ensure!(!active.terminating, "client is terminating");
    Ok(active)
}

/// Cancels startup on SIGINT/SIGTERM; panic and native-fault paths retain their sentinel.
pub(crate) fn cancel_on_termination() {
    ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .cancel();
}

/// [`cancel_on_termination`] for a client about to start its successor, which needs the leases a
/// stuck main thread may still hold. False when a write outlasts `wait` and keeps them.
pub(crate) fn cancel_within(wait: Duration) -> bool {
    const POLL: Duration = Duration::from_millis(20);
    let deadline = Instant::now() + wait;
    loop {
        match ACTIVE.try_lock() {
            Ok(mut active) => {
                active.cancel();
                return true;
            }
            Err(TryLockError::Poisoned(active)) => {
                active.into_inner().cancel();
                return true;
            }
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(POLL);
            }
            Err(TryLockError::WouldBlock) => return false,
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
