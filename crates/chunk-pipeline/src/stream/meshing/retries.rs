use super::super::*;

#[cfg(test)]
thread_local! {
    pub(in crate::stream) static MESH_READINESS_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl WorldStream {
    /// Offers bounded FIFO retries not already probed, without adding heap records.
    pub(in crate::stream) fn mesh_retry_candidates(
        &mut self,
        view: SchedulerView,
        already_probed: &HashSet<SubChunkKey>,
    ) -> Vec<(PendingSchedulerCandidate, PendingMesh, MeshCandidateOrigin)> {
        let mut candidates = Vec::new();
        let budget = self
            .mesh
            .mesh_jobs
            .retries
            .begin_poll()
            .min(MAX_PENDING_SCHEDULER_SCANS_PER_POLL);
        let now = Instant::now();
        for index in 0..budget {
            if index != 0 && self.poll_budget_exhausted() {
                break;
            }
            let Some(retry) = self.mesh.mesh_jobs.retries.pop() else {
                break;
            };
            let Some(pending) = self
                .mesh
                .mesh_jobs
                .pending
                .get(&retry.key)
                .copied()
                .filter(|pending| pending.revision == retry.revision)
            else {
                continue;
            };
            if !self.mesh_requires_geometry(retry.key) {
                continue;
            }
            if already_probed.contains(&retry.key) {
                self.mesh.mesh_jobs.retries.requeue(retry);
                continue;
            }
            if self.mesh.mesh_jobs.has_dependency_notification(
                RESIDENT_MESH_LANE,
                retry.key,
                retry.revision,
            ) {
                self.mesh.mesh_jobs.retries.requeue(retry);
                continue;
            }
            if !self.mesh.mesh_jobs.retries.is_due(&retry) {
                self.mesh.mesh_jobs.retries.requeue(retry);
                continue;
            }
            let candidate =
                PendingSchedulerCandidate::new(retry.key, retry.revision, view, pending.urgent);
            let ready_leads = self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                .ready
                .peek()
                .copied()
                .filter(|ready| {
                    self.mesh
                        .mesh_jobs
                        .pending
                        .get(&ready.key)
                        .is_some_and(|pending| pending.revision == ready.revision)
                })
                .is_some_and(|mut ready| {
                    ready.refresh_rank(view);
                    ready >= candidate
                });
            if ready_leads {
                self.mesh.mesh_jobs.retries.requeue(retry);
                continue;
            }
            // FIFO order must not consume credit ahead of higher-ranked meshes.
            if self
                .mesh_retry_source(retry.key, retry.revision, now)
                .is_some()
            {
                candidates.push((candidate, pending, MeshCandidateOrigin::Retry));
                self.mesh.mesh_jobs.retries.requeue(retry);
            } else {
                self.mesh.mesh_jobs.retries.defer(retry);
            }
        }
        candidates
    }

    /// Returns the source when all deferred inputs are ready.
    pub(in crate::stream) fn mesh_retry_source(
        &mut self,
        key: SubChunkKey,
        revision: u64,
        now: Instant,
    ) -> Option<Arc<SubChunk>> {
        #[cfg(test)]
        MESH_READINESS_CHECKS.with(|checks| checks.set(checks.get() + 1));
        if !self.mesh.revisions.is_current(key, revision)
            || self.mesh.mesh_jobs.in_flight.contains_key(&key)
        {
            return None;
        }
        let terrain_ready = !self.mesh_neighbour_is_due(key, now);
        let source = if terrain_ready && self.mesh_light_halo_is_ready(key) {
            self.authority.terrain().sub_chunk(key)
        } else {
            None
        };
        if let Some(profile) = &mut self.mesh.wait_profile {
            profile.observe(key, now, terrain_ready, source.is_some());
        }
        source
    }

    /// Captures overlays together with the credit that pays for them.
    pub(super) fn admit_mesh(&self, key: SubChunkKey, source: &SubChunk) -> Option<MeshAdmission> {
        let overlays = self.overlay_hosts(key);
        let permit = self.mesh.mesh_memory.try_admit(
            source,
            self.authority.runtime_assets(),
            self.authority.network_id_mode(),
            overlays.count(),
        )?;
        Some(MeshAdmission {
            key,
            overlays,
            permit,
        })
    }
}

pub(in crate::stream) struct MeshAdmission {
    pub(super) key: SubChunkKey,
    pub(super) overlays: super::overlays::OverlayHosts,
    pub(super) permit: super::memory::MeshMemoryPermit,
}
