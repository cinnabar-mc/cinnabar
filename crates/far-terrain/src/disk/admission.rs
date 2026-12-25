//! Admission covers commands and their completed results until the owner consumes them.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use super::{Command, DiskEvent};
use crate::{
    Versioned,
    region::{MAX_REGION_BYTES, REGION_SIDE},
    summary::MAX_ENCODED_BYTES,
};

/// The most columns one read can hold, as its size is unknown until then. The file buffer is
/// not charged: the only worker holds one at a time.
const LOAD_BYTES: usize = MAX_REGION_BYTES;
/// A column's fixed size, with room for its key and allocation header.
const COLUMN_BYTES: usize = size_of::<Versioned>() + 32;
const _: () = assert!(
    (REGION_SIDE * REGION_SIDE) as usize * (COLUMN_BYTES + MAX_ENCODED_BYTES) <= LOAD_BYTES,
    "a full region's columns must fit the charge for reading or writing it"
);
/// Largest reads that may wait at once.
const PENDING_LOADS: usize = 8;
/// Disk work retained outside the resident summary store: the waiting reads and one more
/// region's worth of writes.
pub(super) const MAX_PENDING_BYTES: usize =
    (PENDING_LOADS + 1) * (size_of::<Command>() + LOAD_BYTES);
pub(crate) const MAX_PENDING_OPERATIONS: usize = 64;

#[derive(Default)]
pub(super) struct Admission {
    bytes: AtomicUsize,
    operations: AtomicUsize,
}

pub(super) struct Permit {
    admission: Arc<Admission>,
    bytes: usize,
}

pub(super) struct Envelope<T> {
    pub value: T,
    pub permit: Option<Permit>,
}

impl Admission {
    /// Reserves both payload bytes and an operation slot without waiting for the worker.
    pub fn acquire(self: &Arc<Self>, bytes: usize) -> Option<Permit> {
        self.operations
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < MAX_PENDING_OPERATIONS).then_some(count + 1)
            })
            .ok()?;
        let mut permit = Permit {
            admission: Arc::clone(self),
            bytes: 0,
        };
        self.bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes)
                    .filter(|total| *total <= MAX_PENDING_BYTES)
            })
            .ok()?;
        permit.bytes = bytes;
        Some(permit)
    }
}

impl Permit {
    /// Releases all but `bytes`, never growing the reservation; the operation slot stays held.
    pub fn shrink_to(&mut self, bytes: usize) {
        let kept = self.bytes.min(bytes);
        self.admission
            .bytes
            .fetch_sub(self.bytes - kept, Ordering::Relaxed);
        self.bytes = kept;
    }
}

impl Drop for Permit {
    /// Releases admission after work is discarded or its result is consumed.
    fn drop(&mut self) {
        self.admission
            .bytes
            .fetch_sub(self.bytes, Ordering::Relaxed);
        self.admission.operations.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Memory held by a batch of encoded columns.
fn column_bytes<K>(columns: &[(K, Versioned)]) -> usize {
    columns
        .iter()
        .map(|(_, column)| column.summary.bytes.len() + COLUMN_BYTES)
        .sum()
}

impl Command {
    /// Charges the largest read before IO, and actual retained write/probe payloads.
    pub(super) fn retained_bytes(&self) -> usize {
        let probes = |probes: &[(crate::ColumnPos, crate::ColumnSummary)]| {
            probes
                .iter()
                .map(|(_, column)| column.heap_bytes() + 64)
                .sum::<usize>()
        };
        size_of::<Self>()
            + match self {
                Self::Write { columns, .. } => column_bytes(columns),
                Self::Load { .. } => LOAD_BYTES,
                Self::Resolve { probes: data, .. } => probes(data),
                Self::ResolveWrite {
                    columns,
                    probes: data,
                    ..
                } => probes(data) + column_bytes(columns),
                Self::Sync(_) => 0,
            }
    }
}

impl DiskEvent {
    /// Memory the result holds until its owner consumes it.
    pub(super) fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + match self {
                Self::Loaded { columns, .. } => column_bytes(columns),
                Self::Written { columns, .. } => size_of_val(columns.as_slice()),
                Self::Resolved { .. } => 0,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ColumnPos, EncodedSummary, NamespaceKey, RegionPos, ServerKey, WorldKey};

    const REGION: RegionPos = RegionPos { x: 0, z: 0 };

    fn namespace() -> NamespaceKey {
        WorldKey {
            server: ServerKey::from_destination("remote:cache.example:1"),
            dimension: 0,
            level: 1,
        }
        .namespace(0)
    }

    fn load_bytes() -> usize {
        Command::Load {
            namespace: namespace(),
            region: REGION,
        }
        .retained_bytes()
    }

    /// A column of the largest encoded size.
    fn largest_column() -> Versioned {
        Versioned {
            version: 1,
            summary: EncodedSummary {
                hash: 1,
                bytes: vec![0; MAX_ENCODED_BYTES].into(),
            },
        }
    }

    /// A paused producer/consumer cannot exceed either budget, and dropping work restores it.
    #[test]
    fn admission_stays_bounded_until_results_are_consumed() {
        let admission = Arc::new(Admission::default());
        let full = admission.acquire(MAX_PENDING_BYTES).unwrap();
        assert!(admission.acquire(1).is_none());
        drop(full);
        let slots: Vec<_> = (0..MAX_PENDING_OPERATIONS)
            .map(|_| admission.acquire(1).unwrap())
            .collect();
        assert!(admission.acquire(0).is_none());
        drop(slots);
        assert!(admission.acquire(MAX_PENDING_BYTES).is_some());
    }

    /// Unread results must not hold the worst-case charge of the reads that produced them.
    #[test]
    fn finished_reads_keep_their_slot_but_only_the_bytes_they_hold() {
        let admission = Arc::new(Admission::default());
        let held = DiskEvent::Loaded {
            namespace: namespace(),
            region: REGION,
            columns: vec![(ColumnPos::new(0, 0), largest_column())],
        }
        .retained_bytes();
        assert!((MAX_ENCODED_BYTES..load_bytes()).contains(&held));
        let mut finished: Vec<_> = (0..MAX_PENDING_OPERATIONS)
            .map(|_| {
                let mut permit = admission.acquire(load_bytes()).unwrap();
                permit.shrink_to(held);
                permit
            })
            .collect();
        finished[0].shrink_to(usize::MAX);
        let used = || admission.bytes.load(Ordering::Relaxed);
        assert_eq!(used(), held * MAX_PENDING_OPERATIONS);
        assert!(admission.acquire(0).is_none());
        drop(finished);
        assert_eq!(used(), 0);
        assert!(admission.acquire(MAX_PENDING_BYTES).is_some());
    }

    /// A burst of reads and a full region's write fit before the worker starts any of them.
    #[test]
    fn queued_reads_leave_room_for_a_full_region_write() {
        let admission = Arc::new(Admission::default());
        let write = Command::Write {
            namespace: namespace(),
            region: REGION,
            columns: (0..(REGION_SIDE * REGION_SIDE) as u16)
                .map(|slot| (slot, largest_column()))
                .collect(),
        };
        let _reads: Vec<_> = (0..PENDING_LOADS)
            .map(|_| admission.acquire(load_bytes()).unwrap())
            .collect();
        let _write = admission.acquire(write.retained_bytes()).unwrap();
        assert!(admission.acquire(load_bytes()).is_none());
    }
}
