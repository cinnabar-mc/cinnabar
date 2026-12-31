//! Ordered frame-budget reservations over disjoint actor samples.
use super::*;

pub(super) mod lod;
mod workers;

/// Minimum costly samples before dispatching to the shared pool.
const MIN_PARALLEL_SAMPLES: usize = 4;

struct Sample<'a> {
    id: u64,
    request: layers::Request,
    layers: Option<SharedRenderLayers<'a>>,
    used: usize,
}

/// How one actor is sampled this frame, decided before its sample is taken.
#[derive(Clone, Copy)]
pub struct PacedSample {
    id: u64,
    request: layers::Request,
}

impl PacedSample {
    /// The scheduler kept the previous native sample in the same display slot.
    pub fn held(self) -> bool {
        self.request == layers::Request::Held
    }
}

impl<'a> ActorRenderFrame<'a> {
    /// Paces an actor whose sample waits for [`Self::sample_paced`]. Pace actors nearest first,
    /// queued or not, so a farther one never takes a nearer one's place in a tier. Only players
    /// may reuse recent remote player poses.
    pub fn pace_remote(&mut self, id: u64) -> PacedSample {
        let actors = self.actors;
        let actor = actors.animated_actor(id);
        let request = if actor.is_some_and(|actor| matches!(actor.kind(), ActorKind::Player { .. }))
        {
            actors
                .snapshot_revision(id)
                .map_or(layers::Request::Layers, layers::Request::Remote)
        } else {
            layers::Request::Layers
        };
        PacedSample {
            id,
            request: self.pacing.as_mut().map_or(request, |pacing| {
                pacing.request(self.store, actors, id, actor, request)
            }),
        }
    }

    /// Samples actors already paced this frame, in order.
    pub fn sample_paced(&mut self, samples: &[PacedSample]) {
        self.sample_batch(
            samples,
            |sample| sample.id,
            |sample| Some(sample.request),
            |_, sample| sample.request,
        );
    }

    /// Paces and samples remote bodies in one step.
    #[cfg(test)]
    pub(super) fn sample_remote_players(&mut self, runtime_ids: &[u64]) {
        let samples: Vec<_> = runtime_ids.iter().map(|&id| self.pace_remote(id)).collect();
        self.sample_paced(&samples);
    }

    /// Samples the requested actors in order, sharing results with later frame consumers.
    /// Each active worker holds its actor's allowance. The tail spends the exact remainder.
    /// The caller runs unclaimed work and never waits for a helper that has not started.
    pub fn sample_ordered(&mut self, runtime_ids: &[u64]) {
        self.sample_batch(
            runtime_ids,
            |&id| id,
            |_| None,
            |frame, &id| frame.pace(id, layers::Request::Layers),
        );
    }

    /// Samples one actor inline against the frame's remaining budget.
    fn sample_now(&mut self, id: u64, request: layers::Request) {
        let layers = Self::sample(
            self.store,
            self.actors,
            (self.camera_rotation, self.camera_position, self.alpha),
            id,
            &mut self.remaining_ops,
            request,
        );
        self.sampled_layers.insert(id, layers);
    }

    /// Samples each item's actor once. `paced` runs only for actors this frame has not sampled.
    fn sample_batch<T>(
        &mut self,
        items: &[T],
        id: impl Fn(&T) -> u64,
        planned: impl Fn(&T) -> Option<layers::Request>,
        paced: impl Fn(&mut Self, &T) -> layers::Request,
    ) {
        if items.len() < MIN_PARALLEL_SAMPLES
            || self.remaining_ops < 2 * MAX_MOLANG_OPS_PER_ACTOR_FRAME
            || rayon::current_num_threads() == 1
            || items
                .iter()
                .filter(|item| {
                    let request = planned(item);
                    !matches!(
                        request,
                        Some(layers::Request::Held | layers::Request::Idle(_))
                    ) && !self.sampled_layers.contains_key(&id(item))
                        && self.needs_worker(id(item))
                })
                .take(MIN_PARALLEL_SAMPLES)
                .count()
                < MIN_PARALLEL_SAMPLES
        {
            for item in items {
                if !self.sampled_layers.contains_key(&id(item)) {
                    let request = paced(self, item);
                    self.sample_now(id(item), request);
                }
            }
            return;
        }
        let mut samples = Vec::new();
        for item in items {
            let id = id(item);
            if self.sampled_layers.contains_key(&id) {
                continue;
            }
            let request = paced(self, item);
            // A reused pose spends no budget and needs no worker.
            if request == layers::Request::Held {
                self.sample_now(id, request);
                continue;
            }
            // A fully held crowd needs no worker list.
            if samples.is_empty() {
                samples.reserve_exact(items.len());
            }
            samples.push(Sample {
                id,
                request,
                layers: None,
                used: 0,
            });
            self.sampled_layers.insert(id, None);
        }
        // Only repeat the worker count if pacing or deduplication removed some actors.
        let parallel = if samples.len() == items.len()
            || (samples.len() >= MIN_PARALLEL_SAMPLES
                && samples
                    .iter()
                    .filter(|s| {
                        !matches!(s.request, layers::Request::Idle(_)) && self.needs_worker(s.id)
                    })
                    .take(MIN_PARALLEL_SAMPLES)
                    .count()
                    == MIN_PARALLEL_SAMPLES)
        {
            workers::sample(&mut samples, self)
        } else {
            0
        };
        for (index, sample) in samples.into_iter().enumerate() {
            if index < parallel {
                self.remaining_ops -= sample.used;
                self.sampled_layers.insert(sample.id, sample.layers);
            } else {
                self.sample_now(sample.id, sample.request);
            }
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

    /// Keep completed ticks and likely cache hits inline. A missed prediction only changes
    /// who runs the normal sampler, so it cannot skip a changing pose or reorder budget use.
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
