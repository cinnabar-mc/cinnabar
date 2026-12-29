//! Ordered frame-budget reservations over disjoint actor samples.
use super::*;

pub(super) mod lod;
mod workers;

/// Minimum costly samples before dispatching to the shared pool.
const MIN_PARALLEL_SAMPLES: usize = 8;

struct Sample<'a> {
    id: u64,
    request: layers::Request,
    layers: Option<SharedRenderLayers<'a>>,
    used: usize,
}

impl<'a> ActorRenderFrame<'a> {
    /// Samples in admission order. Only players may reuse recent remote player poses.
    pub fn sample_remote_players(&mut self, runtime_ids: &[u64]) {
        let actors = self.actors;
        self.sample_batch(runtime_ids, |id| {
            if !actors
                .animated_actor(id)
                .is_some_and(|actor| matches!(actor.kind(), ActorKind::Player { .. }))
            {
                return layers::Request::Layers;
            }
            actors
                .snapshot_revision(id)
                .map_or(layers::Request::Layers, layers::Request::Remote)
        });
    }

    /// Samples the requested actors in order, sharing results with later frame consumers.
    /// Each active worker holds its actor's allowance. The tail spends the exact remainder.
    /// The caller runs unclaimed work and never waits for a helper that has not started.
    pub fn sample_ordered(&mut self, runtime_ids: &[u64]) {
        self.sample_batch(runtime_ids, |_| layers::Request::Layers);
    }

    fn sample_batch(&mut self, runtime_ids: &[u64], request: impl Fn(u64) -> layers::Request) {
        if runtime_ids.len() < MIN_PARALLEL_SAMPLES
            || self.remaining_ops < 2 * MAX_MOLANG_OPS_PER_ACTOR_FRAME
            || rayon::current_num_threads() == 1
            || runtime_ids
                .iter()
                .filter(|&&id| !self.sampled_layers.contains_key(&id) && self.needs_worker(id))
                .take(MIN_PARALLEL_SAMPLES)
                .count()
                < MIN_PARALLEL_SAMPLES
        {
            for &id in runtime_ids {
                self.cached_layers_for(id, request(id));
            }
            return;
        }
        let mut samples = Vec::with_capacity(runtime_ids.len());
        for &id in runtime_ids {
            if self.sampled_layers.contains_key(&id) {
                continue;
            }
            let request = self.pace(id, request(id));
            // A reused pose spends no budget and needs no worker.
            let layers = if request == layers::Request::Held {
                Self::sample(
                    self.store,
                    self.actors,
                    (self.camera_rotation, self.camera_position, self.alpha),
                    id,
                    &mut self.remaining_ops,
                    request,
                    self.fast_math,
                )
            } else {
                samples.push(Sample {
                    id,
                    request,
                    layers: None,
                    used: 0,
                });
                None
            };
            self.sampled_layers.insert(id, layers);
        }
        let parallel = if samples
            .iter()
            .filter(|s| self.needs_worker(s.id))
            .take(MIN_PARALLEL_SAMPLES)
            .count()
            == MIN_PARALLEL_SAMPLES
        {
            workers::sample(&mut samples, self)
        } else {
            0
        };
        for (index, mut sample) in samples.into_iter().enumerate() {
            if index < parallel {
                self.remaining_ops -= sample.used;
            } else {
                sample.layers = Self::sample(
                    self.store,
                    self.actors,
                    (self.camera_rotation, self.camera_position, self.alpha),
                    sample.id,
                    &mut self.remaining_ops,
                    sample.request,
                    self.fast_math,
                );
            }
            self.sampled_layers.insert(sample.id, sample.layers);
        }
    }

    /// Reserves frame replay work for the requested actor's authored scripts.
    fn sample_budget(&self, id: u64) -> usize {
        let state = self
            .store
            .runtime_to_lifetime
            .get(&id)
            .and_then(|lifetime| self.store.rigs.get(lifetime));
        let allowance = state.and_then(|state| {
            let assets = if state.pack {
                self.store.pack.as_ref().map(|pack| &*pack.assets)
            } else {
                self.store.assets.as_deref()
            }?;
            Some(molang_tick_budget(assets, state.rig_binding))
        });
        FRAME_PASSES_PER_ACTOR * allowance.unwrap_or(MAX_MOLANG_OPS_PER_ACTOR_TICK)
    }

    /// Keeps rigs that only return completed tick layers on the caller's inline path.
    fn needs_worker(&self, id: u64) -> bool {
        self.actors.animated_actor(id).is_some_and(|actor| {
            self.store
                .runtime_to_lifetime
                .get(&id)
                .filter(|lifetime| lifetime.spawn_revision == actor.spawn_revision())
                .and_then(|lifetime| self.store.rigs.get(lifetime))
                .filter(|state| !state.reset_pending)
                .is_some_and(|state| {
                    state.render_frame.as_ref().is_some_and(|frame| {
                        state.samples_layers(actor, &frame.motion.context)
                            || state.samples_swing_poses
                            || frame.needs_swell_sampling(actor)
                            || frame.needs_rotation_sampling()
                            || frame.needs_walk_sampling()
                    })
                })
        })
    }
}

#[cfg(test)]
mod tests;
