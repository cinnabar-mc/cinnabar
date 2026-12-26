//! Optional mesh wait attribution. Worker jobs and scheduler records carry no profiling state.

use super::super::*;

/// A coalesced revision can lose its halo and become ready more than once.
struct PendingWait {
    changed: Instant,
    ready: bool,
    terrain_ready: bool,
    stale_light: u32,
    dependency_wait: Duration,
}

impl PendingWait {
    /// Starts the first interval at the same instant as the existing queue timer.
    fn new(queued: Instant, terrain_ready: bool, stale_light: u32) -> Self {
        Self {
            changed: queued,
            ready: terrain_ready && stale_light == 0,
            terrain_ready,
            stale_light,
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
    fn enqueue(
        &mut self,
        key: SubChunkKey,
        queued: Instant,
        terrain_ready: bool,
        stale_light: u32,
    ) {
        self.pending
            .insert(key, PendingWait::new(queued, terrain_ready, stale_light));
    }

    /// A single stale slot ends ready time even when several changes share one revision.
    pub(in crate::stream) fn invalidate_light(
        &mut self,
        key: SubChunkKey,
        source: SubChunkKey,
        now: Instant,
    ) {
        if let Some(wait) = self.pending.get_mut(&key) {
            wait.stale_light |= light_bit(key, source);
            wait.observe(now, false);
        }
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
    pub(in crate::stream) fn observe(
        &mut self,
        key: SubChunkKey,
        now: Instant,
        terrain_ready: bool,
        ready: bool,
    ) {
        if let Some(wait) = self.pending.get_mut(&key) {
            wait.terrain_ready = terrain_ready;
            if ready {
                wait.stale_light = 0;
            }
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

/// One of the 27 slots in the mesh's light halo, including its center.
fn light_bit(center: SubChunkKey, source: SubChunkKey) -> u32 {
    1 << mesh_offset_index([
        (source.x - center.x) as i8,
        (source.y - center.y) as i8,
        (source.z - center.z) as i8,
    ])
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
        // Classify once per revision. Light notifications then update one bit per mesh.
        let mut stale_light = 0;
        if geometry {
            #[cfg(test)]
            meshing::MESH_READINESS_CHECKS.with(|checks| checks.set(checks.get() + 1));
            for source in key.mesh_neighbourhood_dependents() {
                if matches!(self.light_source_state(source), LightSourceState::Stale) {
                    stale_light |= light_bit(key, source);
                }
            }
        }
        let terrain_ready = geometry && !self.mesh_neighbour_is_due(key, queued);
        if let Some(profile) = &mut self.mesh.wait_profile {
            profile.enqueue(key, queued, terrain_ready, stale_light);
        }
    }

    /// A merged terrain arrival or the last stale light can unblock a mesh before dispatch.
    pub(in crate::stream) fn observe_mesh_arrival(
        &mut self,
        key: SubChunkKey,
        now: Instant,
        settled_light: Option<SubChunkKey>,
    ) {
        let Some(wait) = self
            .mesh
            .wait_profile
            .as_mut()
            .and_then(|p| p.pending.get_mut(&key))
        else {
            return;
        };
        if let Some(source) = settled_light {
            let bit = light_bit(key, source);
            if wait.stale_light & bit == 0 {
                return;
            }
            wait.stale_light &= !bit;
            if wait.stale_light != 0 {
                return;
            }
        }
        let light_ready = wait.stale_light == 0;
        if wait.terrain_ready {
            wait.observe(now, light_ready);
        } else if self.authority.terrain().contains_sub_chunk(key)
            && !self.mesh_neighbour_is_due(key, now)
            && let Some(profile) = &mut self.mesh.wait_profile
        {
            profile.observe(key, now, true, light_ready);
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
        profile.enqueue(key, start, false, 0);
        profile.observe(key, start + ms(10), true, true);
        profile.observe(key, start + ms(15), true, true);
        profile.observe(key, start + ms(20), false, false);
        profile.observe(key, start + ms(25), true, true);
        profile.dispatch(key, 1, start + ms(37));
        profile.enqueue(key, start + ms(38), true, 0);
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
        let mut wait = PendingWait::new(now, true, 0);
        wait.observe(now + Duration::from_millis(8), false);
        wait.observe(now, true);
        assert_eq!(wait.changed, now + Duration::from_millis(8));
        assert_eq!(wait.dependency_wait, Duration::ZERO);
    }
}
