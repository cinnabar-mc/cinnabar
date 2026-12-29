use super::*;

impl WorldStream {
    pub(super) fn complete_requested_sub_chunk(
        &mut self,
        key: SubChunkKey,
        mut collision_authoritative: bool,
    ) {
        self.requests.forget_confirmation(key);
        self.requests.cancel_retry(key);
        let chunk = key.chunk();
        if collision_authoritative && self.authority.mark_sub_chunk_loaded(key).is_err() {
            collision_authoritative = false;
            self.record_normalization_error(NormalizationErrorReason::BlockMutationFailure);
        }
        if collision_authoritative {
            if let Some(unencodable) = self.requests.unencodable.get_mut(&chunk) {
                unencodable.remove(&key.y);
                if unencodable.is_empty() {
                    self.requests.unencodable.remove(&chunk);
                }
            }
            if let Some(recoveries) = self.requests.recoveries.get_mut(&chunk) {
                recoveries.remove(&key.y);
                if recoveries.is_empty() {
                    self.requests.recoveries.remove(&chunk);
                }
            }
            self.requests.clear_recovered_collision_failure(chunk);
        } else {
            self.schedule_sub_chunk_recovery(key);
        }
        if !collision_authoritative {
            self.requests.collision_failures.insert(chunk);
            // Vanilla leaves an unfilled slot empty, and an empty slot lights as air.
            if self.authority.terrain().sub_chunk(key).is_none() && self.record_known_air(key) {
                self.mark_changed(key, Instant::now());
            }
        }
        let (removed, completed) =
            self.requests
                .requested
                .get_mut(&chunk)
                .map_or((None, false), |expected| {
                    let removed = expected.remove(&key.y);
                    (removed, expected.is_empty())
                });
        if let Some(attempts) = removed.and_then(PendingSubChunk::unanswered)
            && !self.requests.correlated_attempts.contains_key(&key)
        {
            self.requests.correlated_attempts.insert(key, attempts);
        }
        if completed {
            self.requests.requested.remove(&chunk);
            if self.requests.collision_failures.contains(&chunk) {
                self.unload_column(chunk);
            }
            self.finish_requested_column(chunk);
        }
    }
    pub(super) fn record_sub_chunk_reply_admissions(
        &mut self,
        sequence: u64,
        batch: &SubChunkBatchEvent,
    ) {
        for entry in &batch.entries {
            let [x, y, z] = entry.position;
            let key = SubChunkKey::new(batch.dimension, x, y, z);
            let cache_id = entry
                .diagnostics
                .map_or(0, |metadata| metadata.cache_reply_id);
            if self
                .requests
                .hold_reply(key, sequence, cache_id, entry.result.terrain_payload())
            {
                self.confirm_reply(key);
                continue;
            }
            self.record_sub_chunk_reply_admission_position(sequence, key, cache_id);
        }
    }
    pub(super) fn record_sub_chunk_reply_admission(
        &mut self,
        sequence: u64,
        admission: &SubChunkReplyAdmissionEvent,
    ) {
        for position in &admission.positions {
            let [x, y, z] = *position;
            let key = SubChunkKey::new(admission.dimension, x, y, z);
            if self
                .requests
                .defer_cache_admission(key, sequence, admission.cache_reply_id)
            {
                continue;
            }
            // A retained ingress event may be submitted after dispatch. Its sequence
            // still identifies the original reply as older than that dispatch.
            if admission.cache_reply_id != 0
                && let Some(pending) = self
                    .requests
                    .requested
                    .get_mut(&key.chunk())
                    .and_then(|column| column.get_mut(&key.y))
                && sequence <= pending.reply_after_sequence
            {
                pending.reply_after_cache_id =
                    pending.reply_after_cache_id.max(admission.cache_reply_id);
            }
            self.record_sub_chunk_reply_admission_position(sequence, key, admission.cache_reply_id);
        }
    }
    /// Only one confirmation request per slot can wait for outbound capacity.
    fn confirm_reply(&mut self, key: SubChunkKey) {
        if self.requests.retry_is_queued(key) {
            return;
        }
        if !self.requests.confirmation_exhausted(key) {
            match self.try_schedule_exact_retry(key) {
                RetrySchedule::Scheduled => {
                    self.requests.disarm_deadline(key);
                    self.record_retry_scheduled(key);
                    return;
                }
                RetrySchedule::NotExpected => return,
                RetrySchedule::CapacityFull => {}
            }
        }
        // Direct handoffs have no write receipt to arm normal timeout recovery.
        if let Some(pending) = self
            .requests
            .requested
            .get_mut(&key.chunk())
            .and_then(|column| column.get_mut(&key.y))
            && pending.response_deadline.is_none()
        {
            let due = Instant::now();
            pending.response_deadline = Some(due);
            self.requests.deadlines.insert((due, key));
        }
    }

    fn record_sub_chunk_reply_admission_position(
        &mut self,
        sequence: u64,
        key: SubChunkKey,
        cache_reply_id: u64,
    ) {
        if !self.column_is_data_interesting(key.chunk())
            || self
                .requests
                .reply_predates_dispatch(key, sequence, cache_reply_id)
        {
            return;
        }
        let expected = self.requests.is_expected(key);
        let available = self
            .requests
            .requested
            .get(&key.chunk())
            .and_then(|column| column.get(&key.y))
            .map_or_else(
                || {
                    self.requests
                        .correlated_attempts
                        .get(&key)
                        .map_or(0, |attempts| attempts.confirmed_attempts)
                },
                |pending| pending.confirmed_attempts.max(1),
            );
        let admitted = self
            .requests
            .admitted_replies
            .get(&key)
            .copied()
            .unwrap_or(0);
        if admitted < available {
            self.stats.publication_stages.responses_admitted = self
                .stats
                .publication_stages
                .responses_admitted
                .saturating_add(1);
            if expected {
                self.requests.cancel_retry(key);
            }
            self.requests
                .admitted_replies
                .insert(key, admitted.saturating_add(1));
        }
    }
    pub(super) fn retry_or_complete_sub_chunk(&mut self, key: SubChunkKey) -> bool {
        if self.requests.retry_is_queued(key) {
            return false;
        }
        let attempts = self
            .requests
            .requested
            .get(&key.chunk())
            .and_then(|column| column.get(&key.y))
            .map_or(0, |pending| pending.retry_attempts);
        if attempts >= MAX_SUB_CHUNK_RETRIES {
            self.stats.sub_chunk_retry_exhaustions =
                self.stats.sub_chunk_retry_exhaustions.saturating_add(1);
            return true;
        }
        match self.try_schedule_exact_retry(key) {
            RetrySchedule::Scheduled => {
                self.record_retry_scheduled(key);
                false
            }
            RetrySchedule::CapacityFull => {
                self.requests.waiting_retries.insert(key);
                false
            }
            RetrySchedule::NotExpected => true,
        }
    }
    /// Queues one retry intent; the caller has checked outbound capacity.
    fn push_outbound_retry(&mut self, request: PendingSubChunkRequest) {
        self.stats.publication_stages.requests_constructed = self
            .stats
            .publication_stages
            .requests_constructed
            .saturating_add(1);
        self.requests.queue.push_ready(request, true);
    }
    /// Asks for one expected slot again, sharing its column's unsent retry when there is one.
    pub(super) fn try_schedule_exact_retry(&mut self, key: SubChunkKey) -> RetrySchedule {
        let Some(demand) = self.requests.demand(key) else {
            return RetrySchedule::NotExpected;
        };
        if !self.requests.deferred_retries.is_empty()
            && self.requests.queue.len() < OUTBOUND_REQUEST_CAPACITY
        {
            self.pump_deferred_retries();
        }
        if self.requests.merge_retry(key, demand) {
            return RetrySchedule::Scheduled;
        }
        let request = PendingSubChunkRequest::new(key.chunk(), key.y, 1, demand)
            .expect("one requested slot is a valid range");
        if self.requests.deferred_retries.is_empty()
            && self.requests.queue.len() < OUTBOUND_REQUEST_CAPACITY
        {
            self.push_outbound_retry(request);
        } else if self.requests.deferred_retries.len() < DEFERRED_RETRY_CAPACITY {
            self.requests.deferred_retries.push_back(request);
        } else {
            return RetrySchedule::CapacityFull;
        }
        RetrySchedule::Scheduled
    }
    pub(super) fn record_retry_scheduled(&mut self, key: SubChunkKey) {
        let pending = self
            .requests
            .requested
            .get_mut(&key.chunk())
            .and_then(|column| column.get_mut(&key.y))
            .expect("only an expected SubChunk Y may schedule a retry");
        pending.retry_attempts = pending.retry_attempts.saturating_add(1);
        self.stats.sub_chunk_retries_scheduled =
            self.stats.sub_chunk_retries_scheduled.saturating_add(1);
    }
    pub(super) fn expire_sub_chunk_deadlines(&mut self, now: Instant) {
        // Older deferred retries own newly free outbound slots. Expirations
        // observed in this pass must never bypass that FIFO.
        self.pump_deferred_retries();
        let mut checked = 0;
        while checked == 0 || !self.poll_budget_exhausted() {
            checked += 1;
            if let Some(&key) = self.requests.waiting_retries.first() {
                match self.try_schedule_exact_retry(key) {
                    RetrySchedule::Scheduled => self.record_retry_scheduled(key),
                    RetrySchedule::CapacityFull => break,
                    RetrySchedule::NotExpected => {}
                }
                self.requests.waiting_retries.remove(&key);
                continue;
            }
            let Some(&(deadline, key)) = self.requests.deadlines.first() else {
                break;
            };
            if deadline > now {
                break;
            }
            let Some(pending) = self
                .requests
                .requested
                .get(&key.chunk())
                .and_then(|column| column.get(&key.y))
                .copied()
            else {
                self.requests.deadlines.remove(&(deadline, key));
                continue;
            };
            if pending.response_deadline != Some(deadline) {
                self.requests.deadlines.remove(&(deadline, key));
                continue;
            }

            if pending.retry_attempts >= MAX_SUB_CHUNK_RETRIES {
                self.requests.disarm_deadline(key);
                self.stats.sub_chunk_timeouts = self.stats.sub_chunk_timeouts.saturating_add(1);
                self.stats.publication_outcomes.timed_out =
                    self.stats.publication_outcomes.timed_out.saturating_add(1);
                self.stats.sub_chunk_retry_exhaustions =
                    self.stats.sub_chunk_retry_exhaustions.saturating_add(1);
                self.complete_requested_sub_chunk(key, false);
                continue;
            }

            match self.try_schedule_exact_retry(key) {
                RetrySchedule::Scheduled => {
                    self.requests.disarm_deadline(key);
                    self.stats.sub_chunk_timeouts = self.stats.sub_chunk_timeouts.saturating_add(1);
                    self.record_retry_scheduled(key);
                }
                RetrySchedule::CapacityFull => break,
                RetrySchedule::NotExpected => {
                    self.requests.disarm_deadline(key);
                    self.stats.sub_chunk_timeouts = self.stats.sub_chunk_timeouts.saturating_add(1);
                    self.stats.publication_outcomes.timed_out =
                        self.stats.publication_outcomes.timed_out.saturating_add(1);
                    self.complete_requested_sub_chunk(key, false);
                }
            }
        }
        debug_assert!(self.requests.deadlines.len() <= self.outstanding_sub_chunk_count());
    }
    pub(super) fn pump_deferred_retries(&mut self) {
        self.pump_deferred_recovery_requests();
        let mut checked = 0;
        while self.requests.queue.len() < OUTBOUND_REQUEST_CAPACITY
            && (checked == 0 || !self.poll_budget_exhausted())
        {
            checked += 1;
            let Some(request) = self.requests.deferred_retries.pop_front() else {
                break;
            };
            if self.requests.is_live(&request) {
                self.push_outbound_retry(request);
            }
        }
    }

    /// Marks sub-chunk `key` abandoned; the next recovery pass asks for it again after a delay
    /// that doubles each time it is abandoned, up to [`MAX_SUB_CHUNK_RECOVERY_DELAY`].
    fn schedule_sub_chunk_recovery(&mut self, key: SubChunkKey) {
        let Some(demand) = self.requests.demand(key) else {
            return;
        };
        let recovery = self
            .requests
            .recoveries
            .entry(key.chunk())
            .or_default()
            .entry(key.y)
            .or_default();
        // Supersede the previous round, but keep any older column's conflicting write.
        if self
            .requests
            .correlated_attempts
            .get(&key)
            .is_some_and(|old| old.demand == recovery.demand)
        {
            self.requests.correlated_attempts.remove(&key);
        }
        recovery.demand = demand;
        recovery.rounds = recovery.rounds.saturating_add(1);
        recovery.due = None;
    }

    /// Visits recovery columns under the poll budget, resuming after the last visited column.
    /// Each column has at most one dimension's slots; due slots share exact height masks.
    pub(super) fn request_due_sub_chunk_recoveries(&mut self, now: Instant) {
        use std::ops::Bound::{Excluded, Unbounded};

        let columns = self.requests.recoveries.len();
        let mut checked = 0;
        while checked < columns && (checked == 0 || !self.poll_budget_exhausted()) {
            let next = self
                .requests
                .recovery_cursor
                .and_then(|cursor| {
                    self.requests
                        .recoveries
                        .range((Excluded(cursor), Unbounded))
                        .next()
                })
                .or_else(|| self.requests.recoveries.first_key_value());
            let Some((&chunk, _)) = next else {
                break;
            };
            self.requests.recovery_cursor = Some(chunk);
            checked += 1;
            if !self.column_is_data_interesting(chunk) {
                self.requests.recoveries.remove(&chunk);
                continue;
            }
            let Some(range) = self.authority.dimension_range(chunk.dimension) else {
                continue;
            };
            let expected = self.requests.requested.get(&chunk);
            let recoveries = self.requests.recoveries.get_mut(&chunk).unwrap();
            let mut due = Vec::new();
            for (&y, recovery) in recoveries {
                if expected.is_some_and(|column| column.contains_key(&y))
                    || self
                        .requests
                        .admitted_replies
                        .contains_key(&SubChunkKey::from_chunk(chunk, y))
                {
                    continue;
                }
                let at = *recovery.due.get_or_insert_with(|| {
                    let doublings = recovery.rounds.saturating_sub(1).min(3);
                    now + SUB_CHUNK_RECOVERY_DELAY
                        .saturating_mul(1 << doublings)
                        .min(MAX_SUB_CHUNK_RECOVERY_DELAY)
                });
                if at <= now {
                    due.push(y);
                }
            }
            if !due.is_empty() {
                self.enqueue_exact_recovery_requests(chunk, range, &due, None);
            }
        }
    }

    pub(super) fn pump_deferred_recovery_requests(&mut self) {
        let mut checked = 0;
        while self.requests.queue.len() < OUTBOUND_REQUEST_CAPACITY
            && (checked == 0 || !self.poll_budget_exhausted())
        {
            checked += 1;
            let Some(request) = self.requests.deferred_recovery.pop_front() else {
                break;
            };
            if self.requests.is_live(&request) {
                self.requests.queue.push_ready(request, true);
            }
        }
    }
}
