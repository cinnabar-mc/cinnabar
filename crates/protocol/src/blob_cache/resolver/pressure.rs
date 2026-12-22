use super::*;

impl BlobCacheResolver {
    /// Whether the next terrain packet confirms a backend boundary that bodies must not pass.
    pub(crate) const fn fast_transfer_reset_armed(&self) -> bool {
        self.fast_transfer_reset_armed
    }

    /// Whether ordinary work remains retained, possibly behind an earlier cached column.
    #[must_use]
    pub fn ordinary_lane_needs_drain(&self) -> bool {
        !self.immediate_ready.is_empty()
    }

    /// Checks the next ordinary item's admission against the existing count and byte quotas.
    pub(crate) fn can_accept_ordinary(
        &self,
        accounted_bytes: usize,
    ) -> Result<bool, BlobCacheError> {
        self.can_accept_ordinary_parts(1, accounted_bytes)
    }

    /// Whether the ordinary lane has room for `count` more items of `accounted_bytes` in total.
    pub(super) fn can_accept_ordinary_parts(
        &self,
        count: usize,
        accounted_bytes: usize,
    ) -> Result<bool, BlobCacheError> {
        let retained_bytes = size_of::<(u64, ImmediateReady)>()
            .checked_mul(count)
            .and_then(|bytes| bytes.checked_add(accounted_bytes))
            .and_then(|bytes| bytes.checked_add(self.retained_ordinary_bytes().ok()?))
            .ok_or(BlobCacheError::ByteCountOverflow)?;
        Ok(self.immediate_ready.len().saturating_add(count)
            <= MAX_CLIENT_BLOB_ORDINARY_READY_EVENTS
            && retained_bytes <= MAX_CLIENT_BLOB_ORDINARY_READY_BYTES)
    }

    /// Whether the cached lane can retain a reply as one transaction and one recovery slot per
    /// column. A reply naming no column still takes a transaction.
    pub(super) fn has_cached_room(&self, columns: usize) -> bool {
        self.retained_cached_transaction_count()
            .saturating_add(columns.max(1))
            <= MAX_CLIENT_BLOB_PENDING_TRANSACTIONS
            && self.retained_recovery_slot_count().saturating_add(columns)
                <= MAX_CLIENT_BLOB_RECOVERY_READY_EVENTS
    }

    /// Abandons the cached transactions that block retained ordinary work. Cached work names one
    /// column, so a blocker always shares the ordinary item's own column. Returns whether
    /// anything was abandoned; a lane that cannot be unblocked is counted once.
    pub fn unblock_ordinary_lane(&mut self) -> Result<bool, BlobCacheError> {
        let mut blocked_before = HashMap::<ColumnKey, u64>::new();
        for ready in self.immediate_ready.values() {
            for column in &ready.columns {
                let bound = blocked_before.entry(*column).or_default();
                *bound = (*bound).max(ready.sequence);
            }
        }
        let blockers = self
            .pending
            .iter()
            .filter(|(sequence, transaction)| {
                transaction.columns.iter().any(|column| {
                    blocked_before
                        .get(column)
                        .is_some_and(|bound| *sequence < bound)
                })
            })
            .map(|(sequence, _)| *sequence)
            .collect::<Vec<_>>();
        for sequence in &blockers {
            self.abandon_pending_transaction(*sequence)?;
        }
        if blockers.is_empty() {
            if !std::mem::replace(&mut self.ordinary_lane_stalled, true) {
                self.stats.ordinary_lane_stalls = self.stats.ordinary_lane_stalls.saturating_add(1);
                tracing::warn!(
                    target: "cinnabar::blob_cache",
                    immediate = self.immediate_ready.len(),
                    ready = self.ready.len(),
                    pending = self.pending.len(),
                    "retained ordinary world events have no abandonable cached blocker"
                );
            }
        } else {
            self.ordinary_lane_stalled = false;
        }
        self.refresh_pending_accounting()?;
        Ok(!blockers.is_empty())
    }

    pub(super) fn rotate_oldest_pending_transaction(
        &mut self,
    ) -> Result<Option<ChunkResyncEvent>, BlobCacheError> {
        let Some(sequence) = self.pending_order.first().copied() else {
            return Ok(None);
        };
        self.abandon_pending_transaction_with_recovery(sequence, true)
    }

    pub(super) fn merge_status_recovery(
        &mut self,
        status: &mut BlobCacheStatus,
        recovery: Option<ChunkResyncEvent>,
    ) {
        match (status.take_recovery(), recovery) {
            (Some(retained), Some(recovery)) => {
                self.enqueue_precounted_recovery(recovery);
                status.set_recovery(Some(retained));
            }
            (Some(retained), None) => status.set_recovery(Some(retained)),
            (None, recovery) => status.set_recovery(recovery),
        }
    }

    pub(super) fn relieve_cached_ready_pressure(&mut self) -> Result<bool, BlobCacheError> {
        if self.retained_cached_transaction_count() < MAX_CLIENT_BLOB_PENDING_TRANSACTIONS {
            return Ok(false);
        }
        self.unblock_cached_ready_lane()
    }

    /// Under transaction pressure, abandons only unresolved cached work that prevents an already
    /// reconstructed cached packet from being emitted. This preserves per-column ordering while
    /// ensuring the fixed transaction bound cannot permanently retain a blocked ready packet.
    fn unblock_cached_ready_lane(&mut self) -> Result<bool, BlobCacheError> {
        let blockers = self
            .pending
            .iter()
            .filter(|(pending_sequence, pending)| {
                self.ready.values().any(|ready| {
                    **pending_sequence < ready.sequence
                        && pending_blocks(pending, &ready.value, &ready.columns)
                })
            })
            .map(|(sequence, _)| *sequence)
            .collect::<Vec<_>>();
        for sequence in &blockers {
            self.abandon_pending_transaction(*sequence)?;
        }
        self.refresh_pending_accounting()?;
        Ok(!blockers.is_empty())
    }
}
