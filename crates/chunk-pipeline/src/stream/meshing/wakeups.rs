use super::super::*;

impl WorldStream {
    /// Checks only dependency changes that can lead the next geometry dispatch. Blocked keys
    /// keep their deferred owner; one ready promotion returns control to actual dispatch.
    pub(in crate::stream) fn promote_mesh_dependency_wakeups(
        &mut self,
        view: SchedulerView,
        already_probed: &HashSet<SubChunkKey>,
        other_best: Option<PendingSchedulerCandidate>,
        budget: &mut usize,
    ) -> Option<super::retries::MeshAdmission> {
        let other_best = other_best.map(|mut candidate| {
            candidate.refresh_rank(view);
            candidate
        });
        let mut examined = false;
        let now = Instant::now();
        while *budget != 0 {
            if examined && self.poll_budget_exhausted() {
                break;
            }
            let Some(mut notification) = self
                .mesh
                .mesh_jobs
                .pop_dependency_notification(RESIDENT_MESH_LANE)
            else {
                break;
            };
            *budget -= 1;
            let Some(candidate) = self
                .mesh
                .mesh_jobs
                .deferred_candidate(RESIDENT_MESH_LANE, notification.key)
                .filter(|candidate| candidate.revision == notification.revision)
            else {
                continue;
            };
            notification.refresh_rank(view);
            if self
                .mesh
                .mesh_jobs
                .peek_dependency_notification(RESIDENT_MESH_LANE)
                .is_some_and(|next| next > notification)
            {
                self.mesh
                    .mesh_jobs
                    .requeue_dependency_notification(RESIDENT_MESH_LANE, notification);
                continue;
            }
            // A selected probe can still run out of worker slots before it checks readiness.
            if already_probed.contains(&notification.key)
                || other_best.is_some_and(|ready| ready >= notification)
            {
                self.mesh
                    .mesh_jobs
                    .requeue_dependency_notification(RESIDENT_MESH_LANE, notification);
                break;
            }
            examined = true;
            if let Some(source) = self.mesh_retry_source(candidate.key, candidate.revision, now)
                && let Some(admission) = self.admit_mesh(candidate.key, &source)
            {
                self.mesh
                    .mesh_jobs
                    .wake_deferred(RESIDENT_MESH_LANE, candidate.key, view);
                return Some(admission);
            }
        }
        None
    }
}
