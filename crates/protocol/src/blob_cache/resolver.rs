use super::*;

mod accounting;
mod helpers;
mod miss_response;
mod ordering;
mod pressure;
mod reconstruction;
mod recovery;
mod replacement;
mod status;
pub use self::status::BlobCacheStatus;
use self::{
    helpers::stable_unique,
    ordering::{pending_packet_columns, ready_value_columns, sub_chunk_column, sub_chunk_position},
    pressure::CachedPressure,
    reconstruction::{projected_reconstruction_bytes, reconstruct},
    recovery::{cached_sub_chunk_admission, pending_packet_recovery, unadmitted_packet_recovery},
    replacement::{answered_terrain, pending_blocks},
};

// Every variant moves through the resolver queue by value; the enum is no larger than the
// world event it must carry.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum BlobCacheReady {
    Packet(Packet),
    WorldEvent(WorldEvent),
}

impl BlobCacheReady {
    pub fn into_packet(self) -> Option<Packet> {
        match self {
            Self::Packet(packet) => Some(packet),
            Self::WorldEvent(_) => None,
        }
    }

    pub fn into_world_event(self) -> Option<WorldEvent> {
        match self {
            Self::Packet(_) => None,
            Self::WorldEvent(event) => Some(event),
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static ORDERING_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl BlobCacheResolver {
    #[must_use]
    pub fn new(cache: ClientBlobCache) -> Self {
        Self {
            cache,
            requested_hashes: Default::default(),
            pending: HashMap::with_capacity(MAX_CLIENT_BLOB_PENDING_TRANSACTIONS),
            pending_order: BTreeSet::new(),
            by_column: BTreeSet::new(),
            retryable_pending: BTreeSet::new(),
            pending_by_hash: HashMap::with_capacity(MAX_CLIENT_BLOB_PENDING_TRANSACTIONS),
            resolved_pending: BTreeSet::new(),
            ready: BTreeMap::new(),
            immediate_ready: BTreeMap::new(),
            recovery_ready: BTreeMap::new(),
            fast_transfer_reset_armed: false,
            ordinary_lane_stalled: false,
            next_ready_sequence: 0,
            stats: BlobCacheStats::default(),
            pending_hash_set_capacity: 0,
            pending_accounted_bytes: 0,
            ready_accounted_bytes: 0,
            retained_column_slots: 0,
            trace_origins: None,
        }
    }

    /// Retains the packet's trace position and capture sequence with each accepted item.
    pub(crate) fn trace_origin(&mut self, origin: crate::packet_tap::PacketOrigin) {
        self.trace_origins
            .get_or_insert_with(Default::default)
            .current = origin;
    }

    /// The last ready item's packet origin; zero fields mean client-generated or untraced work.
    pub(crate) fn popped_trace_origin(&self) -> crate::packet_tap::PacketOrigin {
        self.trace_origins
            .as_ref()
            .map_or(Default::default(), |origins| origins.popped)
    }

    /// Notes `sequence`'s traced origin as its item leaves the resolver.
    fn pop_trace_origin(&mut self, sequence: Option<u64>) {
        if let Some(origins) = &mut self.trace_origins {
            origins.popped = sequence
                .and_then(|sequence| origins.by_sequence.remove(&sequence))
                .unwrap_or_default();
        }
    }

    #[must_use]
    pub fn cache(&self) -> &ClientBlobCache {
        &self.cache
    }

    #[must_use]
    pub fn stats(&self) -> BlobCacheStats {
        let store = self.cache.lock();
        BlobCacheStats {
            cache_pinned_bytes: store.pinned_bytes,
            cache_payload_bytes: store.total_bytes,
            cache_metadata_capacity_bytes: store.entries.capacity()
                * size_of::<(u64, CacheEntry)>()
                + store.pins.capacity() * size_of::<(u64, usize)>(),
            ..self.stats
        }
    }

    /// Arms one bounded, one-shot fast-transfer rotation. No transaction is
    /// changed until a later data-bearing chunk candidate is observed.
    pub fn arm_fast_transfer_reset(&mut self) {
        self.fast_transfer_reset_armed = true;
    }

    /// Clears stale cached work at a confirmed fast-transfer data boundary.
    /// Returns whether an armed rotation was consumed, even when no transactions remained.
    ///
    /// A response from the prior backend is no longer relevant to this session. Exact recovery
    /// rolls back scheduler admissions before the replacement backend's chunk stream proceeds.
    pub fn reset_pending_for_fast_transfer_candidate(&mut self) -> Result<bool, BlobCacheError> {
        if !std::mem::take(&mut self.fast_transfer_reset_armed) {
            return Ok(false);
        }
        self.requested_hashes = Default::default();
        let removed = !self.pending.is_empty() || !self.ready.is_empty();
        if removed {
            self.stats.pending_resets = self.stats.pending_resets.saturating_add(1);
            self.recover_retained_cached_transactions()?;
        }
        Ok(true)
    }

    pub fn accept_cached_packet(
        &mut self,
        packet: Packet,
    ) -> Result<BlobCacheStatus, BlobCacheError> {
        self.accept_cached_packet_with_raw_size(packet, None)
    }

    pub fn accept_cached_packet_with_size(
        &mut self,
        packet: Packet,
        raw_packet_bytes: usize,
    ) -> Result<BlobCacheStatus, BlobCacheError> {
        self.accept_cached_packet_with_raw_size(packet, Some(raw_packet_bytes))
    }

    fn accept_cached_packet_with_raw_size(
        &mut self,
        packet: Packet,
        raw_packet_bytes: Option<usize>,
    ) -> Result<BlobCacheStatus, BlobCacheError> {
        self.accept_cached_packet_inner(packet, raw_packet_bytes)
            .inspect_err(|_| self.reset_pending())
    }

    /// Makes an ordinary packet ready independently of blob-cache pressure.
    pub fn accept_passthrough(
        &mut self,
        packet: Packet,
        accounted_bytes: usize,
    ) -> Result<(), BlobCacheError> {
        self.accept_immediate(ResolverReady::Packet(packet), accounted_bytes)
    }

    /// Makes a normalized hash-free event ready independently of blob-cache pressure.
    pub fn accept_world_event(
        &mut self,
        event: WorldEvent,
        accounted_bytes: usize,
    ) -> Result<(), BlobCacheError> {
        self.accept_immediate(ResolverReady::WorldEvent(event), accounted_bytes)
    }

    pub(crate) fn accept_level_chunk_bytes(
        &mut self,
        event: crate::LevelChunkEvent,
        payload: bytes::Bytes,
        accounted_bytes: usize,
    ) -> Result<(), BlobCacheError> {
        self.accept_immediate(
            ResolverReady::LevelChunkBytes(event, payload),
            accounted_bytes,
        )
    }

    /// Retains one ordinary item. A SubChunk reply gets one record per column while the lane has
    /// room for all of them, and otherwise stays whole.
    fn accept_immediate(
        &mut self,
        value: ResolverReady,
        accounted_bytes: usize,
    ) -> Result<(), BlobCacheError> {
        if !self.can_accept_ordinary(accounted_bytes)? {
            self.stats.ordinary_backpressure = self.stats.ordinary_backpressure.saturating_add(1);
            return Err(BlobCacheError::OrdinaryLaneFull {
                events: self.immediate_ready.len(),
                bytes: self.stats.ordinary_ready_bytes,
                max_events: MAX_CLIENT_BLOB_ORDINARY_READY_EVENTS,
                max_bytes: MAX_CLIENT_BLOB_ORDINARY_READY_BYTES,
            });
        }
        let parts = match value {
            ResolverReady::WorldEvent(WorldEvent::SubChunks(batch)) => {
                self.split_inline_reply(batch, accounted_bytes)?
            }
            value => vec![(value, accounted_bytes)],
        };
        for (value, accounted_bytes) in parts {
            let columns = ready_value_columns(&value);
            let sequence = self.take_ready_sequence()?;
            self.replace_waiting_slots(sequence, answered_terrain(&value))?;
            self.stats.ordinary_ready_bytes += size_of::<(u64, ImmediateReady)>() + accounted_bytes;
            self.index_columns(sequence, &columns);
            self.immediate_ready.insert(
                sequence,
                ImmediateReady {
                    value,
                    columns,
                    accounted_bytes,
                    sequence,
                },
            );
        }
        self.drain_ready()
    }

    fn accept_cached_packet_inner(
        &mut self,
        packet: Packet,
        raw_packet_bytes: Option<usize>,
    ) -> Result<BlobCacheStatus, BlobCacheError> {
        let (packet, hashes) = match *packet.data {
            packets::Packet::LevelChunk(packet) => {
                // The blob hashes are no longer optional; whether the packet
                // is cached is the explicit cache_enabled flag.
                if !packet.cache_enabled {
                    return Err(BlobCacheError::NotCachedPacket);
                }
                let hashes: Vec<u64> = packet
                    .cache_metadata
                    .iter()
                    .map(|metadata| metadata.0)
                    .collect();
                // gophertunnel's packet/level_chunk.go documents BlobHashes
                // as SubChunkCount + 1 entries: one per sub-chunk plus the
                // biome blob. The protocol-1001 request-mode sentinels
                // (-1/-2) that collapsed this to a single hash are gone;
                // 1.26.40 carries a separate optional SubChunkLimit instead.
                let expected = usize::try_from(packet.sub_chunks_count.0)
                    .ok()
                    .and_then(|count| count.checked_add(1))
                    .ok_or(BlobCacheError::ByteCountOverflow)?;
                if hashes.len() != expected {
                    self.stats.skipped_cached_packets =
                        self.stats.skipped_cached_packets.saturating_add(1);
                    self.stats.cached_packet_semantic_shape =
                        self.stats.cached_packet_semantic_shape.saturating_add(1);
                    let packet = PendingPacket::LevelChunk(packet);
                    let recovery = unadmitted_packet_recovery(&packet).pop();
                    return Ok(self.classify_status(&packet, recovery, false));
                }
                (PendingPacket::LevelChunk(packet), hashes)
            }
            packets::Packet::SubChunk(packet) => {
                if !packet.cache_enabled {
                    return Err(BlobCacheError::NotCachedPacket);
                }
                let entries = &packet.sub_chunk_data;
                let mut hashes = Vec::new();
                for entry in entries {
                    // A cached entry carries its blob ID; one without a blob
                    // ID was served inline even on a cache-enabled packet.
                    if entry.sub_chunk_request_result == SubChunkRequestResult::Success
                        && let Some(blob_id) = entry.blob_id
                    {
                        hashes.push(blob_id.0);
                    }
                }
                (PendingPacket::SubChunk(Box::new(packet)), hashes)
            }
            _ => return Err(BlobCacheError::NotCachedPacket),
        };
        let unique_hashes = stable_unique(&hashes);
        if projected_reconstruction_bytes(&self.cache, &packet, &hashes)?
            .is_some_and(|bytes| bytes > MAX_CLIENT_BLOB_RECONSTRUCTED_BYTES)
        {
            self.record_reconstruction_skip();
            self.stats.abandoned_cached_transactions =
                self.stats.abandoned_cached_transactions.saturating_add(1);
            let recovery = self.prepare_recovery(unadmitted_packet_recovery(&packet));
            return Ok(self.classify_status(&packet, recovery, false));
        }
        let columns = pending_packet_columns(&packet);
        let pressure = !self.has_cached_room(columns.len());
        let mut pressure_recovery = None;
        if pressure {
            self.stats.cached_packet_transaction_pressure = self
                .stats
                .cached_packet_transaction_pressure
                .saturating_add(1);
            if self.recovery_ready.len() < MAX_CLIENT_BLOB_RECOVERY_READY_EVENTS {
                pressure_recovery = self.rotate_oldest_pending_transaction()?;
            }
        }
        let pressure_remains = !self.has_cached_room(columns.len());
        let recovery_must_precede_admission = matches!(packet, PendingPacket::SubChunk(_));
        if pressure_recovery.is_some() && (pressure_remains || recovery_must_precede_admission) {
            self.stats.skipped_cached_packets = self.stats.skipped_cached_packets.saturating_add(1);
            self.stats.abandoned_cached_transactions =
                self.stats.abandoned_cached_transactions.saturating_add(1);
            self.enqueue_recoveries(unadmitted_packet_recovery(&packet));
            let recovery = pressure_recovery
                .take()
                .expect("pressure recovery was checked as present");
            self.refresh_pending_accounting()?;
            return Ok(self.classify_status(&packet, Some(recovery), false));
        }
        if !self.has_cached_room(columns.len())
            || self.recovery_ready.len() >= MAX_CLIENT_BLOB_RECOVERY_READY_EVENTS
        {
            self.stats.skipped_cached_packets = self.stats.skipped_cached_packets.saturating_add(1);
            if !pressure {
                self.stats.cached_packet_transaction_pressure = self
                    .stats
                    .cached_packet_transaction_pressure
                    .saturating_add(1);
            }
            self.stats.abandoned_cached_transactions =
                self.stats.abandoned_cached_transactions.saturating_add(1);
            let recovery = self.prepare_recovery(unadmitted_packet_recovery(&packet));
            return Ok(self.classify_status(&packet, recovery, false));
        }
        let mut status = self.classify_status(&packet, pressure_recovery, true);
        let staged_bytes = status.staged_bytes();
        if staged_bytes > MAX_CLIENT_BLOB_STAGED_BYTES_PER_TRANSACTION
            || self.cache.lock().pinned_bytes > MAX_CLIENT_BLOB_PINNED_BYTES
        {
            self.cache.unpin_all(&unique_hashes);
            self.record_staged_skip();
            self.stats.abandoned_cached_transactions =
                self.stats.abandoned_cached_transactions.saturating_add(1);
            let recovery = self.prepare_recovery(unadmitted_packet_recovery(&packet));
            self.merge_status_recovery(&mut status, recovery);
            self.refresh_pending_accounting()?;
            return Ok(status);
        }
        debug_assert!(
            self.retained_recovery_slot_count()
                .saturating_add(columns.len())
                <= MAX_CLIENT_BLOB_RECOVERY_READY_EVENTS
        );
        let retained = self.retain_by_column(
            packet,
            columns,
            (hashes, unique_hashes),
            &status,
            raw_packet_bytes,
        )?;
        self.relieve_cached_ready_pressure(&mut CachedPressure::default(), None)?;
        self.refresh_pending_accounting()?;
        if self.stats.pending_bytes > MAX_CLIENT_BLOB_PENDING_BYTES {
            self.record_pending_skip();
            for (sequence, _) in retained {
                let recovery = self.abandon_pending_transaction_with_recovery(sequence, true)?;
                self.merge_status_recovery(&mut status, recovery);
            }
            self.refresh_pending_accounting()?;
            return Ok(status);
        }
        self.drain_ready()?;
        self.admit_retained(&mut status, retained);
        Ok(status)
    }

    /// Accepts verified blobs, returning false when the response was skipped with recovery.
    pub(crate) fn accept_miss_response(
        &mut self,
        response: ClientCacheMissResponse,
    ) -> Result<bool, BlobCacheError> {
        if response.missing_blobs.is_empty() {
            self.stats.empty_miss_responses = self.stats.empty_miss_responses.saturating_add(1);
            return Ok(true);
        }
        let response_bytes = response.missing_blobs.iter().fold(
            response.missing_blobs.capacity() * size_of::<MissingBlobData>(),
            |bytes, blob| bytes.saturating_add(blob.blob_data.len()),
        );
        self.stats.miss_response_peak_bytes =
            self.stats.miss_response_peak_bytes.max(response_bytes);
        let response_hashes = response
            .missing_blobs
            .iter()
            .map(|blob| blob.blob_id.0)
            .collect::<Vec<_>>();
        let rejected = u64::try_from(response.missing_blobs.len().max(1)).unwrap_or(u64::MAX);
        match self.accept_miss_response_inner(response) {
            Ok(()) => Ok(true),
            Err(BlobCacheError::UnsolicitedBlob(_)) => {
                self.stats.miss_response_unsolicited =
                    self.stats.miss_response_unsolicited.saturating_add(1);
                self.recover_skipped_miss_response(&response_hashes)
                    .map(|()| false)
            }
            Err(BlobCacheError::HashMismatch { .. } | BlobCacheError::ConflictingDuplicate(_)) => {
                self.stats.miss_response_integrity_rejection = self
                    .stats
                    .miss_response_integrity_rejection
                    .saturating_add(1);
                self.stats.rejected_blobs = self.stats.rejected_blobs.saturating_add(rejected);
                self.recover_skipped_miss_response(&response_hashes)
                    .map(|()| false)
            }
            Err(BlobCacheError::PinnedPayloadPressure | BlobCacheError::CacheEntryPressure) => {
                self.stats.miss_response_cache_pressure =
                    self.stats.miss_response_cache_pressure.saturating_add(1);
                self.recover_skipped_miss_response(&response_hashes)
                    .map(|()| false)
            }
            Err(error) => {
                self.stats.rejected_blobs = self.stats.rejected_blobs.saturating_add(rejected);
                self.reset_pending();
                Err(error)
            }
        }
    }

    pub fn pop_ready(&mut self) -> Option<BlobCacheReady> {
        self.pop_ready_ingress()
            .map(|(value, _)| value.into_public())
    }

    /// Returns ready ingress with its original cached reply identity, if any.
    pub(crate) fn pop_ready_ingress(&mut self) -> Option<(ResolverReady, u64)> {
        if let Some(recovery) = self.pop_recovery_ready() {
            self.pop_trace_origin(None);
            return Some((
                ResolverReady::WorldEvent(WorldEvent::ChunkResync(recovery)),
                0,
            ));
        }
        let sequence = self.first_unblocked_sequence()?;
        let result = if let Some(ready) = self.ready.remove(&sequence) {
            self.remove_columns(sequence, &ready.columns);
            self.ready_accounted_bytes -= ready.accounted_bytes;
            self.retained_column_slots -= ready.columns.len();
            (ready.value, ready.cache_reply_id)
        } else {
            self.ordinary_lane_stalled = false;
            let ready = self
                .immediate_ready
                .remove(&sequence)
                .expect("a ready sequence belongs to one lane");
            self.remove_columns(sequence, &ready.columns);
            self.stats.ordinary_ready_bytes -=
                size_of::<(u64, ImmediateReady)>() + ready.accounted_bytes;
            (ready.value, 0)
        };
        self.refresh_pending_accounting()
            .expect("retained ready accounting cannot overflow after a pop");
        self.pop_trace_origin(Some(sequence));
        Some(result)
    }

    /// Merge the lanes in wire order so neither probes candidates past the first deliverable one.
    fn first_unblocked_sequence(&self) -> Option<u64> {
        let mut immediate = self.immediate_ready.values().peekable();
        for ready in self.ready.values() {
            while let Some(earlier) = immediate.next_if(|item| item.sequence < ready.sequence) {
                if self.sequence_is_unblocked(earlier.sequence, &earlier.value, &earlier.columns) {
                    return Some(earlier.sequence);
                }
            }
            if self.sequence_is_unblocked(ready.sequence, &ready.value, &ready.columns) {
                return Some(ready.sequence);
            }
        }
        immediate
            .find(|item| self.sequence_is_unblocked(item.sequence, &item.value, &item.columns))
            .map(|item| item.sequence)
    }

    /// Publishes every resolved transaction, oldest first. Replacement runs before any of them
    /// moves, so an older reply completed together with newer terrain cannot publish first.
    fn drain_ready(&mut self) -> Result<(), BlobCacheError> {
        if let Some(newest) = self.resolved_pending.last().copied() {
            self.replace_waiting_slots(newest + 1, HashMap::new())?;
        }
        let mut pressure = CachedPressure::default();
        while let Some(sequence) = self.resolved_pending.first().copied() {
            self.move_pending_to_ready(sequence, &mut pressure)?;
        }
        self.refresh_pending_accounting()?;
        Ok(())
    }

    fn move_pending_to_ready(
        &mut self,
        sequence: u64,
        pressure: &mut CachedPressure,
    ) -> Result<(), BlobCacheError> {
        let projected_bytes = {
            let transaction = self
                .pending
                .get(&sequence)
                .expect("resolved index references a pending transaction");
            projected_reconstruction_bytes(&self.cache, &transaction.packet, &transaction.hashes)?
                .expect("a resolved transaction has every referenced blob")
        };
        if projected_bytes > MAX_CLIENT_BLOB_RECONSTRUCTED_BYTES {
            self.record_reconstruction_skip();
            self.abandon_pending_transaction(sequence)?;
            return self.refresh_pending_accounting();
        }
        let transaction = self
            .pending
            .get_mut(&sequence)
            .expect("resolved index references a pending transaction");
        reconstruct(&self.cache, transaction, &mut self.stats)?;
        let ready_bytes = transaction.packet.retained_bytes()?;
        if self
            .retained_reconstructed_bytes()?
            .checked_add(ready_bytes)
            .is_none_or(|bytes| bytes > MAX_CLIENT_BLOB_READY_BYTES)
        {
            self.record_ready_skip();
            self.abandon_pending_transaction(sequence)?;
            return self.refresh_pending_accounting();
        }
        let projected_retained_bytes = self
            .retained_cached_bytes()?
            .checked_sub(
                self.pending
                    .get(&sequence)
                    .expect("resolved transaction remains pending")
                    .accounted_bytes,
            )
            .and_then(|bytes| bytes.checked_add(ready_bytes))
            .and_then(|bytes| bytes.checked_add(size_of::<(u64, ReadyTransaction)>()))
            .ok_or(BlobCacheError::ByteCountOverflow)?;
        if projected_retained_bytes > MAX_CLIENT_BLOB_PENDING_BYTES {
            self.record_pending_skip();
            self.abandon_pending_transaction(sequence)?;
            return self.refresh_pending_accounting();
        }
        let transaction = self
            .remove_pending_transaction(sequence)
            .expect("resolved transaction remains pending");
        self.cache.unpin_all(&transaction.unique_hashes);
        self.retained_column_slots += transaction.columns.len();
        self.index_columns(sequence, &transaction.columns);
        self.ready.insert(
            sequence,
            ReadyTransaction {
                value: ResolverReady::Packet(transaction.packet.into_uncached()),
                cache_reply_id: transaction.cache_reply_id,
                columns: transaction.columns,
                accounted_bytes: ready_bytes,
                sequence,
            },
        );
        self.ready_accounted_bytes += ready_bytes;
        self.relieve_cached_ready_pressure(pressure, Some(sequence))?;
        self.refresh_pending_accounting()
    }

    /// Counts `hash` as arrived for its waiters. The caller drains the replies this completes.
    fn resolve_hash(&mut self, hash: u64) {
        let Some(transactions) = self.pending_by_hash.remove(&hash) else {
            return;
        };
        self.pending_hash_set_capacity -= transactions.transactions.capacity();
        for sequence in transactions.transactions {
            let Some(transaction) = self.pending.get_mut(&sequence) else {
                continue;
            };
            transaction.unresolved_hashes = transaction.unresolved_hashes.saturating_sub(1);
            if transaction.unresolved_hashes == 0 {
                self.resolved_pending.insert(sequence);
            }
        }
    }

    fn remove_pending_transaction(&mut self, sequence: u64) -> Option<PendingTransaction> {
        self.pending_order.remove(&sequence);
        self.retryable_pending.remove(&sequence);
        self.resolved_pending.remove(&sequence);
        let transaction = self.pending.remove(&sequence)?;
        self.remove_columns(sequence, &transaction.columns);
        self.pending_accounted_bytes -= transaction.accounted_bytes;
        self.retained_column_slots -= transaction.columns.len();
        for hash in &transaction.unique_hashes {
            self.forget_waiter(*hash, sequence);
        }
        Some(transaction)
    }

    fn abandon_pending_transaction(&mut self, sequence: u64) -> Result<(), BlobCacheError> {
        self.abandon_pending_transaction_with_recovery(sequence, false)
            .map(|_| ())
    }

    fn abandon_pending_transaction_with_recovery(
        &mut self,
        sequence: u64,
        return_first: bool,
    ) -> Result<Option<ChunkResyncEvent>, BlobCacheError> {
        let Some(transaction) = self.release_pending_transaction(sequence)? else {
            return Ok(None);
        };
        self.stats.abandoned_cached_transactions =
            self.stats.abandoned_cached_transactions.saturating_add(1);
        let recoveries = pending_packet_recovery(&transaction.packet);
        if return_first {
            Ok(self.prepare_recovery(recoveries))
        } else {
            self.enqueue_recoveries(recoveries);
            Ok(None)
        }
    }

    /// Removes a transaction that will never publish, passing on its fetches and pins.
    fn release_pending_transaction(
        &mut self,
        sequence: u64,
    ) -> Result<Option<PendingTransaction>, BlobCacheError> {
        self.promote_waiters(sequence)?;
        let transaction = self.remove_pending_transaction(sequence);
        if let Some(transaction) = &transaction {
            self.cache.unpin_all(&transaction.unique_hashes);
        }
        Ok(transaction)
    }

    fn promote_waiters(&mut self, owner: u64) -> Result<(), BlobCacheError> {
        let promotions = self
            .pending
            .get(&owner)
            .into_iter()
            .flat_map(|transaction| transaction.owned_hashes.iter())
            .filter_map(|hash| {
                self.pending_by_hash.get(hash).and_then(|transactions| {
                    transactions
                        .transactions
                        .iter()
                        .filter(|sequence| **sequence != owner)
                        .min()
                        .copied()
                        .map(|waiter| (*hash, waiter))
                })
            })
            .collect::<Vec<_>>();
        for (hash, waiter) in promotions {
            self.add_owned_hash(waiter, hash)?;
        }
        Ok(())
    }

    fn add_owned_hash(&mut self, sequence: u64, hash: u64) -> Result<(), BlobCacheError> {
        let Some(transaction) = self.pending.get_mut(&sequence) else {
            return Ok(());
        };
        if transaction.owned_hashes.contains(&hash) {
            return Ok(());
        }
        let previous_capacity = transaction.owned_hashes.capacity();
        transaction
            .owned_hashes
            .try_reserve(1)
            .map_err(|_| BlobCacheError::ByteCountOverflow)?;
        let added_capacity = transaction
            .owned_hashes
            .capacity()
            .saturating_sub(previous_capacity);
        let added_bytes = added_capacity
            .checked_mul(size_of::<u64>())
            .ok_or(BlobCacheError::ByteCountOverflow)?;
        transaction.accounted_bytes = transaction
            .accounted_bytes
            .checked_add(added_bytes)
            .ok_or(BlobCacheError::ByteCountOverflow)?;
        transaction.owned_hashes.push(hash);
        self.pending_accounted_bytes += added_bytes;
        Ok(())
    }

    fn retained_cached_transaction_count(&self) -> usize {
        self.pending.len().saturating_add(self.ready.len())
    }

    fn retained_recovery_slot_count(&self) -> usize {
        self.debug_assert_running_totals();
        self.recovery_ready
            .len()
            .saturating_add(self.retained_column_slots)
    }

    /// Work for a column waits until every earlier item for that column has been emitted, except
    /// that newer terrain does not wait for earlier SubChunk replies still missing a body. Vanilla
    /// installs SubChunk entries independently and gives each its own deadline. How it orders
    /// block updates and full columns behind missing bodies is unverified, so those waits stay
    /// conservative.
    /// Work naming no column can conflict with nothing, so it skips the retained-work scan.
    fn sequence_is_unblocked(
        &self,
        sequence: u64,
        value: &ResolverReady,
        columns: &[ColumnKey],
    ) -> bool {
        #[cfg(test)]
        ORDERING_VISITS.set(ORDERING_VISITS.get() + 1);
        columns.iter().all(|&column| {
            self.by_column
                .range((column, 0)..(column, sequence))
                .all(|&(_, earlier)| {
                    #[cfg(test)]
                    ORDERING_VISITS.set(ORDERING_VISITS.get() + 1);
                    self.pending
                        .get(&earlier)
                        .is_some_and(|pending| !pending_blocks(pending, value, columns))
                })
        })
    }

    /// Indexes a lane entry once for each column whose publication it may delay.
    fn index_columns(&mut self, sequence: u64, columns: &[ColumnKey]) {
        self.by_column
            .extend(columns.iter().map(|&column| (column, sequence)));
    }

    /// Drops every blocker owned by a retired or reconstructed entry.
    fn remove_columns(&mut self, sequence: u64, columns: &[ColumnKey]) {
        for &column in columns {
            self.by_column.remove(&(column, sequence));
        }
    }

    fn take_ready_sequence(&mut self) -> Result<u64, BlobCacheError> {
        let sequence = self.next_ready_sequence;
        self.next_ready_sequence = sequence
            .checked_add(1)
            .ok_or(BlobCacheError::ByteCountOverflow)?;
        if let Some(origins) = &mut self.trace_origins {
            if origins.by_sequence.len() >= MAX_CLIENT_BLOB_PENDING_TRANSACTIONS {
                // Abandoned and reset items leave entries behind; keep only live sequences.
                let (pending, ready, immediate) =
                    (&self.pending, &self.ready, &self.immediate_ready);
                origins.by_sequence.retain(|sequence, _| {
                    pending.contains_key(sequence)
                        || ready.contains_key(sequence)
                        || immediate.contains_key(sequence)
                });
            }
            origins.by_sequence.insert(sequence, origins.current);
        }
        Ok(sequence)
    }

    fn prepare_recovery(&mut self, recoveries: Vec<ChunkResyncEvent>) -> Option<ChunkResyncEvent> {
        let mut recoveries = recoveries.into_iter();
        let first = recoveries.next();
        self.enqueue_recoveries(recoveries);
        // `first` goes out inline on the status, never through `enqueue_recovery`.
        if first.is_some() {
            self.stats.recovery_requests = self.stats.recovery_requests.saturating_add(1);
        }
        first
    }

    fn enqueue_recoveries(&mut self, recoveries: impl IntoIterator<Item = ChunkResyncEvent>) {
        for recovery in recoveries {
            self.enqueue_recovery(recovery);
        }
    }

    pub(super) fn enqueue_recovery(&mut self, recovery: ChunkResyncEvent) {
        self.enqueue_recovery_inner(recovery, true);
    }

    fn enqueue_precounted_recovery(&mut self, recovery: ChunkResyncEvent) {
        if !self.enqueue_recovery_inner(recovery, false) {
            self.stats.recovery_requests = self.stats.recovery_requests.saturating_sub(1);
        }
    }

    fn enqueue_recovery_inner(&mut self, recovery: ChunkResyncEvent, count_new: bool) -> bool {
        let (key, incoming) = RecoveryReady::from_event(recovery);
        let Some(existing) = self.recovery_ready.get_mut(&key) else {
            self.stats.recovery_ready_bytes += incoming.retained_bytes();
            self.recovery_ready.insert(key, incoming);
            if count_new {
                self.stats.recovery_requests = self.stats.recovery_requests.saturating_add(1);
            }
            return true;
        };

        self.stats.recovery_ready_bytes -= existing.retained_bytes();
        let incoming_is_full = incoming.requested_sub_chunk_ys.is_none();
        let incoming_ys = incoming.requested_sub_chunk_ys;
        match (existing.requested_sub_chunk_ys.as_mut(), incoming_ys) {
            (Some(existing_ys), Some(incoming_ys)) => existing_ys.extend(incoming_ys),
            (Some(_), None) => existing.requested_sub_chunk_ys = None,
            (None, Some(_)) | (None, None) => {}
        }
        self.stats.recovery_ready_bytes += existing.retained_bytes();
        if incoming_is_full {
            existing.requested_sub_chunks = incoming.requested_sub_chunks;
        }
        false
    }

    /// The only constructor for `BlobCacheStatus`: extracts the complete reference set from the
    /// actual cached packet and partitions every unique hash. The private construction marker
    /// prevents callers and future skip paths from fabricating an unclassified status with a
    /// struct literal or `Default`.
    fn classify_status<T: ReferencedBlobHashes>(
        &mut self,
        packet: &T,
        recovery: Option<ChunkResyncEvent>,
        pin: bool,
    ) -> BlobCacheStatus {
        let mut status = BlobCacheStatus::classify(&self.cache, packet, recovery, pin);
        status.omit_outstanding(&mut self.pending_by_hash);
        self.requested_hashes.record(status.missing());
        self.stats.hashes_classified = self
            .stats
            .hashes_classified
            .saturating_add(u64::try_from(status.classified_hashes()).unwrap_or(u64::MAX));
        self.stats.hits = self
            .stats
            .hits
            .saturating_add(u64::try_from(status.have().len()).unwrap_or(u64::MAX));
        self.stats.misses = self.stats.misses.saturating_add(
            u64::try_from(
                status
                    .missing()
                    .len()
                    .saturating_add(status.outstanding().len()),
            )
            .unwrap_or(u64::MAX),
        );
        self.stats.redundant_missing_requests = self
            .stats
            .redundant_missing_requests
            .saturating_add(u64::try_from(status.outstanding().len()).unwrap_or(u64::MAX));
        status
    }

    fn record_staged_skip(&mut self) {
        self.stats.skipped_cached_packets = self.stats.skipped_cached_packets.saturating_add(1);
        self.stats.cached_packet_staged_pressure =
            self.stats.cached_packet_staged_pressure.saturating_add(1);
    }

    fn record_pending_skip(&mut self) {
        self.stats.skipped_cached_packets = self.stats.skipped_cached_packets.saturating_add(1);
        self.stats.cached_packet_pending_pressure =
            self.stats.cached_packet_pending_pressure.saturating_add(1);
    }

    fn record_ready_skip(&mut self) {
        self.stats.skipped_cached_packets = self.stats.skipped_cached_packets.saturating_add(1);
        self.stats.cached_packet_ready_pressure =
            self.stats.cached_packet_ready_pressure.saturating_add(1);
    }

    fn record_reconstruction_skip(&mut self) {
        self.stats.skipped_cached_packets = self.stats.skipped_cached_packets.saturating_add(1);
        self.stats.cached_packet_reconstruction_pressure = self
            .stats
            .cached_packet_reconstruction_pressure
            .saturating_add(1);
    }
}

impl Drop for BlobCacheResolver {
    fn drop(&mut self) {
        self.reset_pending();
    }
}

pub(super) trait ReferencedBlobHashes {
    fn referenced_blob_hashes(&self) -> Vec<u64>;
}

impl ReferencedBlobHashes for Packet {
    fn referenced_blob_hashes(&self) -> Vec<u64> {
        match &*self.data {
            packets::Packet::LevelChunk(packet) => packet
                .cache_metadata
                .iter()
                .map(|metadata| metadata.0)
                .collect(),
            packets::Packet::SubChunk(packet) => subchunk_referenced_blob_hashes(packet),
            _ => Vec::new(),
        }
    }
}

impl ReferencedBlobHashes for PendingPacket {
    fn referenced_blob_hashes(&self) -> Vec<u64> {
        match self {
            Self::LevelChunk(packet) => packet
                .cache_metadata
                .iter()
                .map(|metadata| metadata.0)
                .collect(),
            Self::SubChunk(packet) => subchunk_referenced_blob_hashes(packet),
        }
    }
}

fn subchunk_referenced_blob_hashes(packet: &SubChunk) -> Vec<u64> {
    if !packet.cache_enabled {
        return Vec::new();
    }
    packet
        .sub_chunk_data
        .iter()
        .filter(|entry| entry.sub_chunk_request_result == SubChunkRequestResult::Success)
        .filter_map(|entry| entry.blob_id.map(|blob_id| blob_id.0))
        .collect()
}
