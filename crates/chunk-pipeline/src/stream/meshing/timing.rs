//! Optional mesh wait attribution. Worker jobs and scheduler records carry no profiling state.

use super::super::*;

/// A coalesced revision can lose its halo and become ready more than once.
struct PendingWait {
    changed: Instant,
    ready: bool,
    dependency_wait: Duration,
}

impl PendingWait {
    /// Starts the first interval at the same instant as the existing queue timer.
    fn new(queued: Instant, ready: bool) -> Self {
        Self {
            changed: queued,
            ready,
            dependency_wait: Duration::ZERO,
        }
    }

    /// Charges only intervals with missing inputs, preserving earlier ready time across retries.
    fn observe(&mut self, now: Instant, ready: bool) {
        if self.ready == ready {
            return;
        }
        if !self.ready {
            self.dependency_wait += now.saturating_duration_since(self.changed);
        }
        self.changed = self.changed.max(now);
        self.ready = ready;
    }
}

/// Pending entries follow dirty keys. Dispatched entries survive cancellation until completion.
pub(in crate::stream) struct MeshWaitProfile {
    pending: HashMap<SubChunkKey, PendingWait>,
    dispatched: HashMap<(SubChunkKey, u64), Duration>,
    record: Box<dyn FnMut(Duration, Duration, Duration) + Send + Sync>,
}

impl MeshWaitProfile {
    /// Starts a fresh clock even when a stale completion requeues the same revision.
    fn enqueue(&mut self, key: SubChunkKey, queued: Instant, ready: bool) {
        self.pending.insert(key, PendingWait::new(queued, ready));
    }

    #[cfg(test)]
    pub(in crate::stream) fn ready(&self, key: SubChunkKey) -> bool {
        self.pending[&key].ready
    }

    /// A removal never reaches a worker.
    pub(in crate::stream) fn remove(&mut self, key: SubChunkKey) {
        self.pending.remove(&key);
    }

    /// Records an observed transition before checking output credit.
    pub(in crate::stream) fn observe(&mut self, key: SubChunkKey, now: Instant, ready: bool) {
        if let Some(wait) = self.pending.get_mut(&key) {
            wait.observe(now, ready);
        }
    }

    /// Seals pre-dispatch time for the worker result, independent of any pending successor.
    pub(in crate::stream) fn dispatch(&mut self, key: SubChunkKey, revision: u64, now: Instant) {
        if let Some(mut wait) = self.pending.remove(&key) {
            wait.observe(now, true);
            self.dispatched
                .insert((key, revision), wait.dependency_wait);
        }
    }

    /// Partitions this job's queue wait before any aggregation or percentile calculation.
    pub(in crate::stream) fn complete(
        &mut self,
        key: SubChunkKey,
        revision: u64,
        total: Duration,
        worker: Duration,
    ) {
        if let Some(dependency) = self.dispatched.remove(&(key, revision)) {
            let worker = worker.min(total);
            let pre_dispatch = total - worker;
            let dependency = dependency.min(pre_dispatch);
            (self.record)(dependency, pre_dispatch - dependency, worker);
        }
    }
}

impl WorldStream {
    /// Reports each completed job's dependency, ready-queue and dispatch-to-start waits, in order.
    pub fn observe_mesh_waits(
        &mut self,
        record: impl FnMut(Duration, Duration, Duration) + Send + Sync + 'static,
    ) {
        self.mesh.wait_profile = Some(Box::new(MeshWaitProfile {
            pending: HashMap::new(),
            dispatched: HashMap::new(),
            record: Box::new(record),
        }));
    }

    /// Reads dispatch's input predicates without taking a permit or changing the scheduler.
    fn mesh_inputs_ready(&self, key: SubChunkKey, now: Instant) -> bool {
        #[cfg(test)]
        meshing::MESH_READINESS_CHECKS.with(|checks| checks.set(checks.get() + 1));
        self.authority.terrain().contains_sub_chunk(key)
            && self.mesh_light_halo_is_ready(key)
            && !self.mesh_neighbour_is_due(key, now)
    }

    /// Air can become geometry before removal. Keep its queue origin without probing its halo.
    pub(in crate::stream) fn start_mesh_wait(
        &mut self,
        key: SubChunkKey,
        queued: Instant,
        geometry: bool,
    ) {
        if self.mesh.wait_profile.is_none() {
            return;
        }
        let ready = geometry && self.mesh_inputs_ready(key, queued);
        if let Some(profile) = &mut self.mesh.wait_profile {
            profile.enqueue(key, queued, ready);
        }
    }

    /// Wakes can arrive while all worker slots are occupied, before any scheduler probe.
    pub(in crate::stream) fn observe_mesh_inputs(&mut self, key: SubChunkKey, now: Instant) {
        if self.mesh.wait_profile.is_none() {
            return;
        }
        let ready = self.mesh_inputs_ready(key, now);
        if let Some(profile) = &mut self.mesh.wait_profile {
            profile.observe(key, now, ready);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Repeated probes and a second relight must not erase time already spent ready.
    #[test]
    fn waits_partition_each_job_even_with_a_pending_successor() {
        let (tx, rx) = mpsc::channel();
        let mut profile = MeshWaitProfile {
            pending: HashMap::new(),
            dispatched: HashMap::new(),
            record: Box::new(move |dependency, ready, worker| {
                tx.send([dependency, ready, worker]).unwrap()
            }),
        };
        let key = SubChunkKey::new(0, 1, 2, 3);
        let ms = Duration::from_millis;
        let start = Instant::now();
        profile.enqueue(key, start, false);
        profile.observe(key, start + ms(10), true);
        profile.observe(key, start + ms(15), true);
        profile.observe(key, start + ms(20), false);
        profile.observe(key, start + ms(25), true);
        profile.dispatch(key, 1, start + ms(37));
        profile.enqueue(key, start + ms(38), true);
        profile.complete(key, 1, ms(40), ms(3));
        assert_eq!(rx.try_recv().unwrap(), [ms(15), ms(22), ms(3)]);
        profile.dispatch(key, 2, start + ms(48));
        profile.complete(key, 2, ms(12), ms(2));
        assert_eq!(rx.try_recv().unwrap(), [ms(0), ms(10), ms(2)]);
        assert!(profile.pending.is_empty() && profile.dispatched.is_empty());
    }

    /// An older notification cannot move a boundary backward or overcharge the total.
    #[test]
    fn reversed_observations_saturate_at_the_job_boundaries() {
        let now = Instant::now();
        let mut wait = PendingWait::new(now, true);
        wait.observe(now + Duration::from_millis(8), false);
        wait.observe(now, true);
        assert_eq!(wait.changed, now + Duration::from_millis(8));
        assert_eq!(wait.dependency_wait, Duration::ZERO);
    }
}
