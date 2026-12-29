//! Process-wide bounds for copied work and undelivered results.

use std::{
    mem::size_of,
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use far_terrain::{SurfaceScan, SurfaceSlice};

const JOBS: usize = 16;
const SLICE_BYTES: usize = 256 * 1024;

/// Flight can evict columns indefinitely. Even empty snapshots cost metadata.
pub(super) const RETIRED_COLUMNS: usize = 1024;
pub(super) const RETIRED_BYTES: usize = 32 << 20;

/// One policy for all active and retiring sessions. Source snapshots and immutable asset
/// registries stay with producers; workers receive bounded copies of relevant terrain only.
/// Reservations include closure/context handles, scan/output storage, compressed-result
/// headroom and copied palettes/biomes. They cover queued, running and undrained work.
/// Algorithm-local temporary scratch is not retained across jobs. Shared source registries
/// (including prepared colours) are not claimed to fit this copied-work budget.
pub(super) const POLICY: Policy = Policy {
    jobs: JOBS,
    bytes: JOBS * (SLICE_BYTES + JOB_OVERHEAD),
    slice_bytes: SLICE_BYTES,
};

#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub(super) jobs: usize,
    pub(super) bytes: usize,
    pub(super) slice_bytes: usize,
}

/// Fixed reservation also covers the summary and its encoding, channel nodes, Arc headers and
/// context/continuation metadata, with conservative padding.
pub(super) const JOB_OVERHEAD: usize = size_of::<SurfaceScan>() + SurfaceScan::OUTPUT_BYTES + 4096;

const _: () = assert!(POLICY.slice_bytes >= SurfaceSlice::MIN_BYTES);
const _: () = assert!(POLICY.bytes >= POLICY.slice_bytes + JOB_OVERHEAD);

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Usage {
    pub(super) jobs: usize,
    pub(super) bytes: usize,
    retired_jobs: usize,
    pub(super) retired_columns: usize,
    pub(super) retired_bytes: usize,
}

pub(super) struct Admission {
    policy: Policy,
    usage: Mutex<Usage>,
    waiting: Mutex<Vec<Weak<Wake>>>,
}

pub(super) static GLOBAL: LazyLock<Arc<Admission>> =
    LazyLock::new(|| Arc::new(Admission::new(POLICY)));

impl Admission {
    /// Creates an independent owner for deterministic tests; production uses only GLOBAL.
    pub(super) fn new(policy: Policy) -> Self {
        Self {
            policy,
            usage: Mutex::default(),
            waiting: Mutex::default(),
        }
    }

    /// Wakes a live inbox when another producer releases global capacity.
    pub(super) fn subscribe(&self, tx: crossbeam_channel::Sender<super::Event>) -> Arc<Wake> {
        let wake = Arc::new(Wake {
            tx,
            signalled: AtomicBool::new(false),
        });
        let mut waiting = self
            .waiting
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        waiting.retain(|entry| entry.strong_count() != 0);
        waiting.push(Arc::downgrade(&wake));
        wake
    }

    /// Charges an eviction until its result is delivered or cancelled.
    pub(super) fn retain(self: &Arc<Self>, bytes: usize) -> Option<Retention> {
        let mut usage = self
            .usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if usage.retired_columns >= RETIRED_COLUMNS || bytes > RETIRED_BYTES - usage.retired_bytes {
            return None;
        }
        usage.retired_columns += 1;
        usage.retired_bytes += bytes;
        Some(Retention::Eviction {
            owner: Arc::clone(self),
            bytes,
        })
    }

    /// Reserves shared capacity for preparation or live work.
    pub(super) fn acquire(self: &Arc<Self>, bytes: usize) -> Option<Permit> {
        self.reserve(bytes, false)
    }

    /// Eviction and disconnected sessions together may occupy at most half the slots.
    pub(super) fn reserve(self: &Arc<Self>, bytes: usize, retiring: bool) -> Option<Permit> {
        let mut usage = self
            .usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if usage.jobs >= self.policy.jobs
            || bytes > self.policy.bytes.saturating_sub(usage.bytes)
            || (retiring && usage.retired_jobs >= self.policy.jobs.div_ceil(2))
        {
            return None;
        }
        usage.jobs += 1;
        usage.retired_jobs += usize::from(retiring);
        usage.bytes += bytes;
        Some(Permit {
            owner: Arc::clone(self),
            bytes,
            retiring,
        })
    }

    /// Largest compact slice that can be admitted by this owner.
    pub(super) fn slice_bytes(&self) -> usize {
        self.policy.slice_bytes
    }

    /// The capture window follows the same policy as copied work.
    pub(super) fn policy(&self) -> Policy {
        self.policy
    }

    /// Observes reservations without clocks or worker execution.
    #[cfg(any(test, feature = "publication-test-support"))]
    pub(super) fn usage(&self) -> Usage {
        *self
            .usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Both use retirement slots, but only evictions compete for snapshot space.
pub(super) enum Retention {
    Eviction { owner: Arc<Admission>, bytes: usize },
    Disconnect,
}

impl Drop for Retention {
    fn drop(&mut self) {
        let Self::Eviction { owner, bytes } = self else {
            return;
        };
        let mut usage = owner
            .usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        usage.retired_columns -= 1;
        usage.retired_bytes -= *bytes;
    }
}

/// Ownership follows a job into its result, including a deferred or stale result.
pub(super) struct Permit {
    retiring: bool,
    owner: Arc<Admission>,
    bytes: usize,
}

impl Permit {
    /// Returns unused conservative input reservation after the exact compact copy is known.
    pub(super) fn shrink(&mut self, bytes: usize) {
        assert!(bytes <= self.bytes);
        let mut usage = self
            .owner
            .usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        usage.bytes -= self.bytes - bytes;
        self.bytes = bytes;
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut usage = self
            .owner
            .usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        usage.jobs -= 1;
        usage.retired_jobs -= usize::from(self.retiring);
        usage.bytes -= self.bytes;
        drop(usage);
        let mut waiting = self
            .owner
            .waiting
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        waiting.retain(|entry| {
            let Some(wake) = entry.upgrade() else {
                return false;
            };
            if !wake.signalled.swap(true, Ordering::AcqRel) {
                super::workers::send_result(&wake.tx, super::Event::Prepared);
            }
            true
        });
    }
}

/// Coalesces capacity notices so an idle receiver cannot accumulate an unbounded notice queue.
pub(super) struct Wake {
    tx: crossbeam_channel::Sender<super::Event>,
    signalled: AtomicBool,
}

impl Wake {
    /// Allows the next capacity transition to notify this inbox again.
    pub(super) fn acknowledge(&self) {
        self.signalled.store(false, Ordering::Release);
    }
}
