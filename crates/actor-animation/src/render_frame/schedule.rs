//! Ordered frame-budget reservations over disjoint actor samples.
use super::*;

mod workers;

/// The caller and one helper can each process a full chunk.
const MIN_PARALLEL_SAMPLES: usize = 2 * workers::CHUNK_SAMPLES;

struct Sample<'a, 'body> {
    id: u64,
    actor: &'a dyn AnimatedActor,
    request: layers::Request,
    body: Option<&'body mut dyn FrameBody>,
    layers: Option<ActorRenderLayers<'a>>,
    allowance: usize,
    used: usize,
}

/// Keep enough work for the caller and each helper, counting only rigs that need replay.
fn helper_count(costly: usize, threads: usize) -> usize {
    if costly < MIN_PARALLEL_SAMPLES {
        return 0;
    }
    // Dispatch a first helper for two chunks, then keep two chunks per lane.
    let lanes = (costly / MIN_PARALLEL_SAMPLES).max(2);
    lanes.min(threads).saturating_sub(1)
}

impl<'a> ActorRenderFrame<'a> {
    /// Samples the requested actors in order, sharing results with later frame consumers.
    /// Workers receive full actor allowances only when their whole run fits the frame budget;
    /// the remaining tail uses the serial allowance, including its exact exhaustion point.
    /// The caller runs unclaimed work and never waits for a helper that has not started.
    pub fn sample_ordered(&mut self, runtime_ids: &[u64]) {
        self.sample_ordered_iter(runtime_ids.iter().copied());
    }

    /// Resolve each missing actor once and drain reservations in submission order.
    pub fn sample_ordered_iter(&mut self, runtime_ids: impl Iterator<Item = u64>) {
        self.sample_requests(runtime_ids.map(|id| (id, None)), false);
    }

    /// Applies each available frame sample directly to its body on the sampling lane.
    /// Missing samples leave the body's completed tick pose intact.
    pub fn sample_bodies(&mut self, bodies: &mut [impl FrameBody]) {
        self.sample_body_batch(bodies, false);
    }

    /// Permits short distance-based sampling intervals for admitted remote bodies.
    pub fn sample_remote_bodies(&mut self, bodies: &mut [impl FrameBody]) {
        self.sample_body_batch(bodies, true);
    }

    /// Samples remote layers without attaching a body consumer.
    #[cfg(test)]
    pub(super) fn sample_remote_players(&mut self, runtime_ids: &[u64]) {
        self.sample_requests(runtime_ids.iter().map(|&id| (id, None)), true);
    }

    fn sample_body_batch(&mut self, bodies: &mut [impl FrameBody], reuse_remote: bool) {
        self.sample_requests(
            bodies
                .iter_mut()
                .map(|body| (body.runtime_id(), Some(body as &mut dyn FrameBody))),
            reuse_remote,
        );
    }

    /// Full reservations and the serial tail use the same ordered cache and budget.
    fn sample_requests<'body>(
        &mut self,
        requests: impl Iterator<Item = (u64, Option<&'body mut dyn FrameBody>)>,
        reuse_remote: bool,
    ) {
        let actors = self.actors;
        let request = |id| {
            if reuse_remote && let Some(revision) = actors.snapshot_revision(id) {
                layers::Request::Remote(revision)
            } else {
                layers::Request::Layers
            }
        };
        let count = requests.size_hint().0;
        if count < MIN_PARALLEL_SAMPLES
            || self.remaining_ops / MAX_MOLANG_OPS_PER_ACTOR_FRAME < MIN_PARALLEL_SAMPLES
            || rayon::current_num_threads() == 1
        {
            for (id, body) in requests {
                if let (Some(body), Some(layers)) = (body, self.cached_layers_for(id, request(id)))
                {
                    body.apply_layers(layers);
                }
            }
            return;
        }

        let capacity = count.min(self.remaining_ops / MAX_MOLANG_OPS_PER_ACTOR_FRAME);
        let mut run = Vec::new();
        let mut reserved = 0;
        let mut costly = 0;
        for (id, body) in requests {
            let std::collections::hash_map::Entry::Vacant(entry) = self.sampled_layers.entry(id)
            else {
                if let Some(body) = body {
                    // A duplicate may refer to a still-pending slot in this run.
                    if !run.is_empty() && self.sampled_layers[&id].is_none() {
                        self.finish_run(&mut run, costly);
                        reserved = 0;
                        costly = 0;
                    }
                    if let Some(layers) = self.sampled_layers[&id].as_ref() {
                        body.apply_layers(layers);
                    }
                }
                continue;
            };
            // A placeholder suppresses duplicates both within a batch and across batches.
            entry.insert(None);
            let Some(actor) = self.actors.animated_actor(id) else {
                continue;
            };
            let (allowance, replay) = self.reservation(actor);
            if !run.is_empty() && allowance > self.remaining_ops - reserved {
                self.finish_run(&mut run, costly);
                reserved = 0;
                costly = 0;
            }
            if run.is_empty() && (!replay || allowance > self.remaining_ops) {
                let layers = self.store.render_layers_reusing(
                    actor,
                    self.alpha,
                    self.camera_rotation,
                    self.camera_position,
                    &mut self.remaining_ops,
                    true,
                    request(id),
                    &mut Vec::new(),
                );
                if let (Some(body), Some(layers)) = (body, &layers) {
                    body.apply_layers(layers);
                }
                self.sampled_layers.insert(id, layers);
                continue;
            }
            if run.capacity() == 0 {
                run.reserve_exact(capacity);
            }
            reserved += allowance;
            costly += usize::from(replay);
            run.push(Sample {
                id,
                actor,
                request: request(id),
                body,
                layers: None,
                allowance,
                used: 0,
            });
        }
        if !run.is_empty() {
            self.finish_run(&mut run, costly);
        }
    }

    /// Each sample has its full per-actor budget. Return unused operations to the next batch.
    fn finish_run(&mut self, run: &mut Vec<Sample<'a, '_>>, costly: usize) {
        let helpers = helper_count(costly, rayon::current_num_threads());
        workers::sample(run, self, helpers);
        for sample in run.drain(..) {
            self.remaining_ops -= sample.used;
            self.sampled_layers.insert(sample.id, sample.layers);
        }
    }

    /// Resolve the script allowance and replay eligibility from the same rig generation.
    fn reservation(&self, actor: &dyn AnimatedActor) -> (usize, bool) {
        let Some(state) = self
            .store
            .runtime_to_lifetime
            .get(&actor.runtime_id())
            .filter(|lifetime| lifetime.spawn_revision == actor.spawn_revision())
            .and_then(|lifetime| self.store.rigs.get(lifetime))
        else {
            return (MAX_MOLANG_OPS_PER_ACTOR_FRAME, false);
        };
        let assets = if state.pack {
            self.store.pack.as_ref().map(|pack| &*pack.assets)
        } else {
            self.store.assets.as_deref()
        };
        let allowance = assets.map_or(MAX_MOLANG_OPS_PER_ACTOR_TICK, |assets| {
            molang_tick_budget(assets, state.rig_binding)
        });
        let replay = !state.reset_pending
            && state.render_frame.as_ref().is_some_and(|frame| {
                state.samples_render_frames
                    || state.samples_swing_poses
                    || frame.needs_swell_sampling(actor)
                    || frame.needs_rotation_sampling()
                    || frame.needs_walk_sampling()
            });
        (FRAME_PASSES_PER_ACTOR * allowance, replay)
    }
}

#[cfg(test)]
mod tests;
