use super::*;

impl<P, J, const L: usize> KeyedJobs<P, J, L> {
    /// Reads the highest cached notification rank across both camera generations.
    pub(in crate::stream) fn peek_dependency_notification(
        &self,
        lane: usize,
    ) -> Option<PendingSchedulerCandidate> {
        self.lanes[lane]
            .notified
            .peek()
            .into_iter()
            .chain(self.refresh.previous[lane].notified.peek())
            .copied()
            .max()
    }

    /// Takes the highest cached notification without refreshing unrelated ready or deferred work.
    pub(in crate::stream) fn pop_dependency_notification(
        &mut self,
        lane: usize,
    ) -> Option<PendingSchedulerCandidate> {
        let current = &mut self.lanes[lane].notified;
        let previous = &mut self.refresh.previous[lane].notified;
        if current
            .peek()
            .is_some_and(|current| previous.peek().is_none_or(|previous| current >= previous))
        {
            current.pop()
        } else {
            previous.pop()
        }
    }

    /// Retains one reranked notification in the current generation, preserving its deferred owner.
    pub(in crate::stream) fn requeue_dependency_notification(
        &mut self,
        lane: usize,
        candidate: PendingSchedulerCandidate,
    ) {
        self.refresh.previous[lane].notified.remove(&candidate.key);
        self.lanes[lane].notified.push(candidate);
    }
}

impl<P: PendingJob, J, const L: usize> KeyedJobs<P, J, L> {
    /// Reports a revision's pending dependency check in either refresh generation.
    pub(in crate::stream) fn has_dependency_notification(
        &self,
        lane: usize,
        key: SubChunkKey,
        revision: u64,
    ) -> bool {
        [&self.lanes[lane], &self.refresh.previous[lane]]
            .into_iter()
            .any(|lane| {
                lane.notified
                    .get(&key)
                    .is_some_and(|queued| queued.revision == revision)
            })
    }

    /// Coalesces dependency changes across generations while preserving the deferred owner.
    /// Readiness is checked only when this notification competes for geometry dispatch.
    pub(in crate::stream) fn notify_deferred(&mut self, lane: usize, key: SubChunkKey) {
        let Some(mut candidate) = self.deferred_candidate(lane, key) else {
            if self.pending.contains_key(&key) && self.lanes[lane].ready.get(&key).is_none() {
                self.unranked_notifications.insert(key, lane);
            }
            return;
        };
        if self.has_dependency_notification(lane, key, candidate.revision) {
            return;
        }
        if let Some(view) = self.refresh.view {
            candidate.refresh_rank(view);
        }
        self.requeue_dependency_notification(lane, candidate);
    }

    /// A direct probe consumes the notification only once it really checks this revision.
    pub(in crate::stream) fn consume_dependency_notification(
        &mut self,
        lane: usize,
        key: SubChunkKey,
    ) {
        self.unranked_notifications.remove(&key);
        self.lanes[lane].notified.remove(&key);
        self.refresh.previous[lane].notified.remove(&key);
    }
}
