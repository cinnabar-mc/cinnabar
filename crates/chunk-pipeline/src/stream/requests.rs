use super::*;

mod dispatch;

/// Outbound sub-chunk requests and the per-slot bookkeeping that answers, retries and
/// eviction reconcile against.
#[derive(Default)]
pub(super) struct SubChunkRequests {
    pub(super) queue: RequestQueue,
    pub(super) requested: BTreeMap<ChunkKey, PendingSubChunkColumn>,
    pub(super) collision_failures: BTreeSet<ChunkKey>,
    /// Retired heights keep a column incomplete until received or replaced.
    pub(super) unencodable: BTreeMap<ChunkKey, BTreeSet<i32>>,
    pub(super) deadlines: BTreeSet<(Instant, SubChunkKey)>,
    pub(super) correlated_attempts: ColumnRecords<SubChunkKey, CorrelatedSubChunkAttempts>,
    pub(super) admitted_replies: ColumnRecords<SubChunkKey, u8>,
    pub(super) deferred_retries: ColumnQueue<PendingSubChunkRequest>,
    /// Refusals waiting for retry capacity, at most one per live slot.
    pub(super) waiting_retries: BTreeSet<SubChunkKey>,
    pub(super) deferred_recovery: ColumnQueue<PendingSubChunkRequest>,
    pub(super) recoveries: BTreeMap<ChunkKey, BTreeMap<i32, SubChunkRecovery>>,
    /// The last recovery column visited, so spent polls resume past it.
    pub(super) recovery_cursor: Option<ChunkKey>,
    pub(super) transport: BTreeMap<u64, SubChunkRequestReceipt>,
    pub(super) latest_cache_reply_id: u64,
    next_identity: u64,
    retired: RetiredWrites,
    confirming: ColumnRecords<SubChunkKey, ReplyConfirmation>,
}

/// Unanswered writes have no wire ID. Remember only the most recent outbound
/// window of section identities, without retaining any terrain or packet data.
#[derive(Default)]
struct RetiredWrites {
    by_key: HashMap<SubChunkKey, (u64, u8)>,
    by_age: BTreeSet<(u64, SubChunkKey)>,
}

impl RetiredWrites {
    const LIMIT: usize = OUTBOUND_REQUEST_CAPACITY * MAX_SUB_CHUNK_COLUMN_HEIGHT;

    /// Carries unanswered attempts across eviction, excluding replies already in decode.
    fn remember(&mut self, key: SubChunkKey, demand: u64, attempts: u8, answered: u8) {
        let count = attempts.saturating_sub(answered);
        if count == 0 {
            return;
        }
        let mut id = demand;
        let mut total = count;
        if let Some((old, outstanding)) = self.by_key.remove(&key) {
            self.by_age.remove(&(old, key));
            total = total.saturating_add(outstanding);
            id = id.max(old);
        }
        self.by_key.insert(key, (id, total));
        self.by_age.insert((id, key));
        if self.by_key.len() > Self::LIMIT
            && let Some((_, oldest)) = self.by_age.pop_first()
        {
            self.by_key.remove(&oldest);
        }
    }

    /// Retires one possible answer, including replies received while the column is away.
    fn consume(&mut self, key: SubChunkKey) -> bool {
        let Some((id, count)) = self.by_key.get_mut(&key) else {
            return false;
        };
        *count -= 1;
        if *count == 0 {
            self.by_age.remove(&(*id, key));
            self.by_key.remove(&key);
        }
        true
    }

    /// Starts a slot fenced when any previous demand for it can still answer.
    fn new_pending(&self, key: SubChunkKey, demand: u64) -> PendingSubChunk {
        PendingSubChunk {
            demand,
            reply_after_sequence: if self.by_key.contains_key(&key) {
                u64::MAX
            } else {
                0
            },
            ..Default::default()
        }
    }
}

/// Only reused slots with a reply in flight need confirmation. With N unanswered
/// writes, N + 1 matching bodies must include a reply to the current request.
struct ReplyConfirmation {
    retired: u8,
    matches: u16,
    body: Option<[u8; 32]>,
}

impl ReplyConfirmation {
    /// Compare only terrain. Transport metadata can differ on a cache hit.
    fn observe(
        &mut self,
        result: Result<Option<&[u8]>, client_world::ingestion::SubChunkUnavailable>,
    ) -> bool {
        use sha2::{Digest, Sha256};
        let Ok(payload) = result else {
            return false;
        };
        let body = payload.map(|bytes| Sha256::digest(bytes).into());
        if self.body != body {
            self.matches = 0;
            self.body = body;
        }
        self.matches += 1;
        self.matches > u16::from(self.retired)
    }
}

impl SubChunkRequests {
    /// A replacement needs a new dispatch fence when a previous snapshot could still answer.
    pub(super) fn has_dispatched_demand(&self, chunk: ChunkKey) -> bool {
        self.requested.get(&chunk).is_some_and(|column| {
            column
                .values()
                .any(|pending| pending.direct_attempts != 0 || pending.latest_transport_packet != 0)
        }) || self.correlated_attempts.contains_column(chunk)
            || self.admitted_replies.contains_column(chunk)
    }

    /// A response during backoff cannot establish which visit it belongs to.
    fn backing_off(&self, key: SubChunkKey) -> bool {
        !self.is_expected(key)
            && self
                .recoveries
                .get(&key.chunk())
                .is_some_and(|slots| slots.contains_key(&key.y))
    }

    /// Cached admission has no terrain to compare. Keep its request active until
    /// the resolver delivers the body with the same identity.
    fn awaits_confirmation(&self, key: SubChunkKey) -> bool {
        self.retired.by_key.contains_key(&key) || self.confirming.contains_key(&key)
    }

    /// Reject ambiguous terrain before decode can commit it. A pre-dispatch
    /// reply can only belong to a previous visit and needs no confirmation.
    pub(super) fn hold_reply(
        &mut self,
        key: SubChunkKey,
        sequence: u64,
        cache_id: u64,
        result: Result<Option<&[u8]>, client_world::ingestion::SubChunkUnavailable>,
    ) -> bool {
        if !self.awaits_confirmation(key) {
            return false;
        }
        if !self.is_expected(key) || self.reply_predates_dispatch(key, sequence, cache_id) {
            if cache_id == 0 && !self.confirming.contains_key(&key) && !self.backing_off(key) {
                self.retired.consume(key);
            }
            return false;
        }
        if let Some(&(_, retired)) = self.retired.by_key.get(&key)
            && !self.confirming.contains_key(&key)
        {
            self.confirming.insert(
                key,
                ReplyConfirmation {
                    retired,
                    matches: 0,
                    body: None,
                },
            );
        }
        let retired = self.retired.consume(key);
        if self
            .confirming
            .get_mut(&key)
            .expect("ambiguous reply")
            .observe(result)
        {
            self.confirming.remove(&key);
            return false;
        }
        if !retired {
            self.consume_confirmed_attempt(key);
        }
        let pending = self
            .requested
            .get_mut(&key.chunk())
            .and_then(|column| column.get_mut(&key.y))
            .expect("only an expected reply can need confirmation");
        pending.reply_after_sequence = sequence;
        pending.reply_after_cache_id = pending.reply_after_cache_id.max(cache_id);
        true
    }

    /// A cached response received before dispatch accounts for an old write
    /// even if the resolver produces its body much later.
    pub(super) fn defer_cache_admission(
        &mut self,
        key: SubChunkKey,
        sequence: u64,
        cache_id: u64,
    ) -> bool {
        if !self.awaits_confirmation(key) {
            return false;
        }
        if !self.is_expected(key) || self.reply_predates_dispatch(key, sequence, cache_id) {
            if !self.backing_off(key) {
                self.retired.consume(key);
            }
            return false;
        }
        true
    }

    /// Bound immediate confirmation traffic. Interleaving N old replies among
    /// fresh ones can break a run of matching terrain up to N times.
    pub(super) fn confirmation_exhausted(&self, key: SubChunkKey) -> bool {
        self.confirming.get(&key).is_some_and(|confirmation| {
            let limit = confirmation
                .retired
                .saturating_mul(2)
                .saturating_add(MAX_SUB_CHUNK_RETRIES);
            self.requested
                .get(&key.chunk())
                .and_then(|column| column.get(&key.y))
                .is_some_and(|pending| pending.retry_attempts >= limit)
        })
    }

    /// A completed or abandoned slot no longer owns a candidate body.
    pub(super) fn forget_confirmation(&mut self, key: SubChunkKey) {
        self.confirming.remove(&key);
    }

    /// Clears the column failure only when no missing heights remain.
    pub(super) fn clear_recovered_collision_failure(&mut self, chunk: ChunkKey) {
        if !self.recoveries.contains_key(&chunk) && !self.unencodable.contains_key(&chunk) {
            self.collision_failures.remove(&chunk);
        }
    }

    /// Allocates identities that are never reused after a column or dimension retires.
    pub(super) fn allocate_identity(&mut self) -> u64 {
        self.next_identity = self
            .next_identity
            .checked_add(1)
            .expect("request identity space exhausted");
        self.next_identity
    }
    pub(super) fn consume_confirmed_attempt(&mut self, key: SubChunkKey) {
        let Some(pending) = self
            .requested
            .get_mut(&key.chunk())
            .and_then(|column| column.get_mut(&key.y))
        else {
            return;
        };
        if pending.direct_attempts != 0 {
            pending.direct_attempts -= 1;
        } else if pending.confirmed_attempts != 0 {
            pending.confirmed_attempts -= 1;
        } else if pending.pending_transport_attempts != 0 {
            // Responses can commit before the successful-write event reaches the app.
            pending.answered_transport_packet = pending.latest_transport_packet;
        }
    }
    pub(super) fn clear_admitted_replies(&mut self, key: SubChunkKey) -> bool {
        self.admitted_replies.remove(&key).is_some()
    }
    pub(super) fn consume_admitted_reply(&mut self, key: SubChunkKey) -> bool {
        let Some(admitted) = self.admitted_replies.get_mut(&key) else {
            return false;
        };
        *admitted = admitted.saturating_sub(1);
        if *admitted == 0 {
            self.admitted_replies.remove(&key);
        }
        true
    }
    pub(super) fn consume_correlated_attempt(&mut self, key: SubChunkKey) -> bool {
        let Some(attempts) = self.correlated_attempts.get_mut(&key) else {
            return false;
        };
        if attempts.confirmed_attempts == 0 {
            return false;
        }
        attempts.confirmed_attempts = attempts.confirmed_attempts.saturating_sub(1);
        if attempts.confirmed_attempts == 0 && attempts.pending_transport_attempts == 0 {
            self.correlated_attempts.remove(&key);
        }
        true
    }
    /// Reopens a missing slot for a confirmed reply while the same demand is backing off.
    pub(super) fn resume_late_reply(&mut self, key: SubChunkKey) -> bool {
        let Some(recovery) = self
            .recoveries
            .get(&key.chunk())
            .and_then(|column| column.get(&key.y))
        else {
            return false;
        };
        let Some(attempts) = self.correlated_attempts.get(&key) else {
            return false;
        };
        if self.awaits_confirmation(key)
            || attempts.demand != recovery.demand
            || attempts.confirmed_attempts == 0
        {
            return false;
        }
        self.requested.entry(key.chunk()).or_default().insert(
            key.y,
            PendingSubChunk {
                demand: attempts.demand,
                answered_transport_packet: attempts.answered_transport_packet,
                pending_transport_attempts: attempts.pending_transport_attempts,
                confirmed_attempts: attempts.confirmed_attempts,
                ..Default::default()
            },
        );
        self.correlated_attempts.remove(&key);
        true
    }
    /// Returns the demand that owns an expected slot.
    pub(super) fn demand(&self, key: SubChunkKey) -> Option<u64> {
        self.requested
            .get(&key.chunk())?
            .get(&key.y)
            .map(|pending| pending.demand)
    }
    /// Tests the demand generation as well as its coordinates after retirement or reuse.
    pub(super) fn matches_demand(&self, key: SubChunkKey, demand: u64) -> bool {
        self.demand(key) == Some(demand)
    }
    /// Whether any height of the intent still belongs to its demand.
    pub(super) fn is_live(&self, request: &PendingSubChunkRequest) -> bool {
        request
            .keys()
            .any(|key| self.matches_demand(key, request.demand))
    }
    /// Whether an unsent intent will already ask for the slot under its current demand.
    pub(super) fn retry_is_queued(&self, key: SubChunkKey) -> bool {
        let Some(demand) = self.demand(key) else {
            return false;
        };
        self.queue.is_queued(key, demand)
            || self.waiting_retries.contains(&key)
            || self
                .deferred_retries
                .column(key.chunk())
                .chain(self.deferred_recovery.column(key.chunk()))
                .any(|request| request.demand == demand && request.contains(key.y))
    }
    /// Adds a height to its demand's unsent retry, outbound first; false when none is waiting.
    pub(super) fn merge_retry(&mut self, key: SubChunkKey, demand: u64) -> bool {
        self.queue.merge_retry(key, demand)
            || self.deferred_retries.update_column(key.chunk(), |request| {
                request.demand == demand && request.insert(key.y)
            })
    }
    /// Disarms a slot's deadline and drops its height from every unsent intent.
    pub(super) fn cancel_retry(&mut self, key: SubChunkKey) {
        self.disarm_deadline(key);
        self.waiting_retries.remove(&key);
        self.deferred_recovery
            .retain_column(key.chunk(), |request| request.remove(key.y));
        self.deferred_retries
            .retain_column(key.chunk(), |request| request.remove(key.y));
        self.queue.cancel_height(key);
    }
    pub(super) fn disarm_deadline(&mut self, key: SubChunkKey) {
        let deadline = self
            .requested
            .get_mut(&key.chunk())
            .and_then(|column| column.get_mut(&key.y))
            .and_then(|pending| pending.response_deadline.take());
        if let Some(deadline) = deadline {
            self.deadlines.remove(&(deadline, key));
        }
    }
    /// Removes request bookkeeping by column, preserving unrelated queue order.
    pub(super) fn purge_columns(&mut self, chunks: &BTreeSet<ChunkKey>) {
        for &chunk in chunks {
            let pending_column = self.requested.remove(&chunk);
            if let Some(pending) = &pending_column {
                for (&y, pending) in pending {
                    let key = SubChunkKey::from_chunk(chunk, y);
                    self.waiting_retries.remove(&key);
                    let admitted = self.admitted_replies.get(&key).copied().unwrap_or(0);
                    let answered = u8::from(
                        self.transport
                            .contains_key(&pending.answered_transport_packet),
                    );
                    let attempts = pending
                        .confirmed_attempts
                        .saturating_add(pending.pending_transport_attempts)
                        .saturating_add(pending.direct_attempts);
                    self.retired.remember(
                        key,
                        pending.demand,
                        attempts,
                        admitted.saturating_add(answered),
                    );
                    if let Some(deadline) = pending.response_deadline {
                        self.deadlines.remove(&(deadline, key));
                    }
                }
            }
            for (key, attempts) in self.correlated_attempts.remove_column(chunk) {
                let admitted = if pending_column
                    .as_ref()
                    .is_some_and(|column| column.contains_key(&key.y))
                {
                    0
                } else {
                    self.admitted_replies.get(&key).copied().unwrap_or(0)
                };
                let answered = u8::from(
                    self.transport
                        .contains_key(&attempts.answered_transport_packet),
                );
                let count = attempts
                    .confirmed_attempts
                    .saturating_add(attempts.pending_transport_attempts);
                self.retired.remember(
                    key,
                    attempts.demand,
                    count,
                    admitted.saturating_add(answered),
                );
            }
            self.confirming.remove_column(chunk);
            self.admitted_replies.remove_column(chunk);
            self.recoveries.remove(&chunk);
            self.unencodable.remove(&chunk);
        }
        self.queue.cancel_columns(chunks);
        for &chunk in chunks {
            self.deferred_retries.remove_column(chunk);
            self.deferred_recovery.remove_column(chunk);
        }
    }
    /// Reads and resets record visits made by the shared column cleanup helpers.
    #[cfg(test)]
    fn take_cleanup_visits(&mut self) -> usize {
        self.queue.take_cleanup_visits()
            + self.deferred_retries.take_cleanup_visits()
            + self.deferred_recovery.take_cleanup_visits()
            + self.correlated_attempts.take_cleanup_visits()
            + self.admitted_replies.take_cleanup_visits()
    }
    /// Counts waiting retry and recovery intents, each covering one column's heights.
    pub(super) fn queued_retry_count(&self) -> usize {
        self.queue
            .retry_count()
            .saturating_add(self.deferred_retries.len())
            .saturating_add(self.deferred_recovery.len())
    }
    pub(super) fn is_expected(&self, key: SubChunkKey) -> bool {
        self.requested
            .get(&key.chunk())
            .is_some_and(|expected| expected.contains_key(&key.y))
    }

    /// Tests the ingress fence for an announcement that may replace an older demand.
    pub(super) fn reply_predates_dispatch(
        &self,
        key: SubChunkKey,
        sequence: u64,
        cache_reply_id: u64,
    ) -> bool {
        self.requested
            .get(&key.chunk())
            .and_then(|column| column.get(&key.y))
            .is_some_and(|pending| {
                (pending.reply_after_sequence != 0 && sequence <= pending.reply_after_sequence)
                    || (cache_reply_id != 0 && cache_reply_id <= pending.reply_after_cache_id)
            })
    }

    /// Requires a new handoff before a reply can answer the column's new demand.
    pub(super) fn fence_unsent_column(&mut self, chunk: ChunkKey) {
        if let Some(column) = self.requested.get_mut(&chunk) {
            for pending in column.values_mut() {
                pending.reply_after_sequence = u64::MAX;
            }
        }
    }
}

impl WorldStream {
    pub fn take_requests(&mut self) -> Vec<PendingSubChunkRequest> {
        let mut ready = Vec::new();
        loop {
            self.pump_deferred_recovery_requests();
            let before = ready.len();
            while let Some(request) = self.requests.queue.pop_next() {
                self.record_direct_request_handoff(&request);
                self.requests.queue.confirm_popped(&request);
                ready.push(request);
            }
            if ready.len() == before {
                break;
            }
        }
        ready
    }
    /// Hands an intent directly to the caller, without a transport receipt.
    pub fn pop_next_request(&mut self) -> Option<PendingSubChunkRequest> {
        self.pump_deferred_recovery_requests();
        let request = self.requests.queue.pop_next()?;
        self.record_direct_request_handoff(&request);
        Some(request)
    }

    /// Direct handoff fences replies already admitted to this stream.
    fn record_direct_request_handoff(&mut self, request: &PendingSubChunkRequest) {
        if let Some(column) = self.requests.requested.get_mut(&request.chunk) {
            let sequence = self.order.last_admitted_sequence();
            for key in request.keys() {
                if let Some(pending) = column.get_mut(&key.y)
                    && pending.demand == request.demand
                {
                    pending.record_dispatch(sequence, self.requests.latest_cache_reply_id);
                    pending.direct_attempts = pending.direct_attempts.saturating_add(1);
                }
            }
        }
    }

    pub fn retry_request_front(
        &mut self,
        request: PendingSubChunkRequest,
    ) -> Result<(), Box<PendingSubChunkRequest>> {
        if self.requests.queue.len() >= OUTBOUND_REQUEST_CAPACITY {
            return Err(Box::new(request));
        }
        if let Some(column) = self.requests.requested.get_mut(&request.chunk) {
            for key in request.keys() {
                if let Some(pending) = column.get_mut(&key.y)
                    && pending.demand == request.demand
                {
                    pending.direct_attempts = pending.direct_attempts.saturating_sub(1);
                    if pending.latest_transport_packet == 0
                        && pending.direct_attempts == 0
                        && pending.reply_after_sequence != 0
                    {
                        pending.reply_after_sequence = u64::MAX;
                    }
                }
            }
        }
        self.requests.queue.retry_front(request);
        Ok(())
    }
    pub fn pending_request_count(&self) -> usize {
        self.requests.queue.ready_requests().count()
    }
    pub fn pending_request_work_count(&self) -> usize {
        self.requests.queue.len()
    }
    pub fn outstanding_sub_chunk_count(&self) -> usize {
        self.requests
            .requested
            .values()
            .fold(0, |total, pending| total.saturating_add(pending.len()))
    }

    /// Publishes a requested column after every slot has been accounted for.
    pub(super) fn finish_requested_column(&mut self, key: ChunkKey) {
        if !self.requests.collision_failures.contains(&key) {
            if self.authority.mark_chunk_loaded(key).is_err() {
                self.unload_column(key);
                self.record_normalization_error(NormalizationErrorReason::BlockMutationFailure);
                return;
            }
            self.residency.loaded_columns.insert(key);
            self.note_far_column_complete(key);
        }
        self.settle_light_column(key);
    }

    pub(super) fn enqueue_request(
        &mut self,
        key: ChunkKey,
        base_sub_chunk_y: i32,
        count: usize,
        sequence: Option<u64>,
    ) {
        self.requests.clear_recovered_collision_failure(key);
        if count == 0 {
            if let Some(sequence) = sequence {
                self.cancel_request_reservation(sequence);
            }
            self.finish_requested_column(key);
            return;
        }
        if count > world::MAX_COLUMN_SUB_CHUNKS
            || base_sub_chunk_y.checked_add((count - 1) as i32).is_none()
        {
            self.record_normalization_error(NormalizationErrorReason::RequestEncodingFailure);
            return;
        }

        let demand = self.requests.allocate_identity();
        let mut expected = PendingSubChunkColumn::new();
        for offset in (0..count).step_by(MAX_SUB_CHUNK_COLUMN_HEIGHT) {
            let request = PendingSubChunkRequest::new(
                key,
                base_sub_chunk_y + offset as i32,
                (count - offset).min(MAX_SUB_CHUNK_COLUMN_HEIGHT),
                demand,
            )
            .expect("validated column segment");
            if offset == 0 {
                if !self.place_outbound_request(sequence, request) {
                    self.record_normalization_error(
                        NormalizationErrorReason::OutboundRequestPlacementFailure,
                    );
                    return;
                }
            } else {
                self.queue_continuation(request);
            }
            self.stats.publication_stages.requests_constructed = self
                .stats
                .publication_stages
                .requests_constructed
                .saturating_add(1);
            expected.extend(
                request
                    .keys()
                    .map(|slot| (slot.y, self.requests.retired.new_pending(slot, demand))),
            );
        }
        self.requests.requested.insert(key, expected);
    }

    /// The first segment owns the reservation. Further segments wait for queue space.
    fn queue_continuation(&mut self, request: PendingSubChunkRequest) {
        if self.requests.queue.len() >= OUTBOUND_REQUEST_CAPACITY {
            self.requests.deferred_recovery.push_back(request);
        } else {
            self.requests.queue.push_ready(request, false);
        }
    }

    pub(super) fn enqueue_exact_recovery_requests(
        &mut self,
        key: ChunkKey,
        range: DimensionRange,
        ys: &[i32],
        sequence: Option<u64>,
    ) {
        self.requests.clear_recovered_collision_failure(key);
        let range_end = range
            .base_sub_chunk_y
            .saturating_add(i32::try_from(range.sub_chunk_count).unwrap_or(i32::MAX));
        let mut missing = BTreeSet::new();
        for y in ys
            .iter()
            .copied()
            .filter(|y| *y >= range.base_sub_chunk_y && *y < range_end)
        {
            let sub_chunk = SubChunkKey::from_chunk(key, y);
            let admitted = self.requests.clear_admitted_replies(sub_chunk);
            if self.requests.is_expected(sub_chunk) {
                if admitted && self.retry_or_complete_sub_chunk(sub_chunk) {
                    self.complete_requested_sub_chunk(sub_chunk, false);
                }
            } else {
                missing.insert(y);
            }
        }

        if missing.is_empty() {
            if let Some(sequence) = sequence {
                self.cancel_request_reservation(sequence);
            }
            return;
        }
        let mut requests: Vec<PendingSubChunkRequest> = Vec::new();
        let demand = self.requests.allocate_identity();
        for y in missing {
            if requests.last_mut().is_some_and(|request| request.insert(y)) {
                continue;
            }
            requests.push(
                PendingSubChunkRequest::new(key, y, 1, demand)
                    .expect("one missing slot is a valid range"),
            );
        }

        self.stats.publication_stages.requests_constructed = self
            .stats
            .publication_stages
            .requests_constructed
            .saturating_add(requests.len() as u64);
        let expected = self.requests.requested.entry(key).or_default();
        for request in &requests {
            for sub_chunk in request.keys() {
                expected.entry(sub_chunk.y).or_insert_with(|| {
                    self.requests.retired.new_pending(sub_chunk, request.demand)
                });
            }
        }

        let mut reservation = sequence;
        for request in requests {
            if reservation
                .take()
                .is_some_and(|sequence| self.requests.queue.replace_reservation(sequence, request))
            {
                continue;
            }
            self.queue_continuation(request);
        }
    }

    pub(super) fn place_outbound_request(
        &mut self,
        sequence: Option<u64>,
        request: PendingSubChunkRequest,
    ) -> bool {
        if let Some(sequence) = sequence {
            return self.requests.queue.replace_reservation(sequence, request);
        }
        // A landing column released its original reservation before the teleport.
        // Later announcements may already own every slot.
        if self.requests.queue.len() >= OUTBOUND_REQUEST_CAPACITY {
            self.requests.deferred_recovery.push_back(request);
        } else {
            self.requests.queue.push_ready(request, false);
        }
        true
    }
    pub(super) fn cancel_request_reservation(&mut self, sequence: u64) {
        self.requests.queue.cancel_reservation(sequence);
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    /// Builds one valid request identity for the populated retirement fixture.
    fn request(chunk: ChunkKey) -> PendingSubChunkRequest {
        PendingSubChunkRequest::new(chunk, 0, 1, 0).unwrap()
    }

    /// Saturating the history retires the oldest identities and keeps no resolved writes.
    #[test]
    fn retired_writes_are_bounded_and_count_only_unanswered_attempts() {
        let mut retired = RetiredWrites::default();
        let key = |x| SubChunkKey::new(0, x, 0, 0);
        for x in 0..=RetiredWrites::LIMIT {
            retired.remember(key(x as i32), x as u64, 2, 1);
        }
        assert_eq!(retired.by_key.len(), RetiredWrites::LIMIT);
        assert_eq!(retired.by_age.len(), RetiredWrites::LIMIT);
        assert!(!retired.consume(key(0)));
        assert!(retired.consume(key(1)));
        assert!(!retired.consume(key(1)));
        assert_eq!(retired.by_age.len(), RetiredWrites::LIMIT - 1);
    }

    /// A disjoint populated retirement visits only records owned by each retired column.
    #[test]
    fn column_retirement_visits_only_its_request_records() {
        let columns = 4096;
        let mut requests = SubChunkRequests::default();
        let deadline = Instant::now();
        for x in 0..columns {
            let column = ChunkKey::new(0, x, 0);
            let key = SubChunkKey::from_chunk(column, 0);
            requests.requested.insert(
                column,
                BTreeMap::from([(
                    0,
                    PendingSubChunk {
                        response_deadline: Some(deadline),
                        ..Default::default()
                    },
                )]),
            );
            requests.deadlines.insert((deadline, key));
            requests.correlated_attempts.insert(
                key,
                CorrelatedSubChunkAttempts {
                    confirmed_attempts: 1,
                    ..Default::default()
                },
            );
            requests.admitted_replies.insert(key, 1);
            requests
                .recoveries
                .insert(column, BTreeMap::from([(0, SubChunkRecovery::default())]));
            requests.deferred_recovery.push_back(request(column));
            if x < OUTBOUND_REQUEST_CAPACITY as i32 {
                requests.queue.push_ready(request(column), false);
                requests.queue.pop_next().unwrap();
            }
        }
        for x in 0..OUTBOUND_REQUEST_CAPACITY as i32 {
            let column = ChunkKey::new(0, x, 0);
            requests.deferred_retries.push_back(request(column));
            requests.queue.push_ready(request(column), true);
        }
        let survivor = ChunkKey::new(1, 0, 0);
        requests.queue.reserve(7);
        requests.queue.push_ready(request(survivor), false);
        let (mut total, mut max) = (0, 0);
        for x in 0..columns {
            requests.purge_columns(&BTreeSet::from([ChunkKey::new(0, x, 0)]));
            let visits = requests.take_cleanup_visits();
            total += visits;
            max = max.max(visits);
        }
        assert!(requests.requested.is_empty());
        assert!(requests.deadlines.is_empty());
        assert!(requests.recoveries.is_empty());
        assert!(requests.deferred_retries.is_empty());
        assert!(requests.deferred_recovery.is_empty());
        assert_eq!(requests.correlated_attempts.len(), 0);
        assert_eq!(requests.admitted_replies.len(), 0);
        assert!(
            requests.queue.pop_next().is_none(),
            "the reservation survives retirement"
        );
        assert!(requests.queue.replace_reservation(7, request(survivor)));
        for _ in 0..2 {
            assert_eq!(requests.queue.pop_next().unwrap().chunk, survivor);
        }
        eprintln!("request retirement: columns={columns} total_visits={total} max_visits={max}");
        assert_eq!(max, 6, "retirement visits only its own request records");
        assert_eq!(total, columns as usize * 3 + OUTBOUND_REQUEST_CAPACITY * 3);
    }
}
