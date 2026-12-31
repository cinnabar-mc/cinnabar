//! Detached evaluation of ordinary remote players. Motion stays on the tick thread.
//! A single outstanding batch owns its inputs. A late batch loses its publication
//! slot before the next tick evaluates the missing poses from the same observations.
use super::*;
use rayon::prelude::*;
use std::sync::OnceLock;

#[derive(Default)]
pub(crate) struct Pending(Option<Batch>);

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pending")
            .field("active", &self.0.is_some())
            .finish()
    }
}

struct Batch {
    catalog: rig_map::Stamp,
    catalogs: OwnedCatalogs,
    owners: Vec<Owner>,
    results: Arc<OnceLock<Vec<Option<Evaluation>>>>,
}

#[derive(Clone)]
struct Owner {
    lifetime: ActorLifetimeId,
    revision: rig_map::Stamp,
    actor: Arc<dyn AnimatedActor>,
    context: Arc<ActorTickContext>,
}

/// The worker reconstructs immutable geometry from the shared plan. It needs
/// only the two latest motion endpoints and committed script state.
struct Input {
    owner: Owner,
    binding: usize,
    geometry: usize,
    epoch: u64,
    born: u64,
    history: VecDeque<ActorTickInput>,
    motion: crate::motion::MotionState,
    variables: MolangVariables,
    controllers: Vec<ControllerState>,
    clocks: crate::clock::ClipClocks,
    visibility: RenderVisibility,
    parents: Option<Arc<evaluation::parent_setup::Setups>>,
}

impl Input {
    /// Keep first poses, resets, custom models and immediate action transitions synchronous.
    fn eligible(job: &TickJob<'_>, catalogs: Catalogs<'_>) -> bool {
        let state = &*job.state;
        let actor = job.actor;
        let context = &job.context;
        job.step == (Step::Evaluate { pack: false })
            && Some(job.lifetime.runtime_id) != catalogs.exempt
            && matches!(actor.kind(), ActorKind::Player { .. })
            && state.initialized
            && !state.reset_pending
            && !state.culled
            && !job.view_changed
            && !context.is_local
            && !context.is_local_player
            && !context.is_local_first_person
            && !context.appearance_pending
            && !state.urgent_pose(actor, context)
            && state.motion.swing_start().is_none()
            && !actor.shows_fire()
            && !actor.is_on_fire()
            && context.main_hand == state.query_context.main_hand
            && context.off_hand == state.query_context.off_hand
            && context.held_variants == state.query_context.held_variants
            && context.armor == state.query_context.armor
            && context.combat_visuals == state.query_context.combat_visuals
            && state.server_animations.is_empty()
            && !state.clips.held
            && state.skin_skeleton().is_none()
            && state.skin.layers.is_empty()
            && skin::skin_identity(state).is_none()
            && context.skin_geometry.is_none()
            && context.block_tags.is_none()
    }

    /// Capture at admission, before the main thread can observe another packet.
    fn capture(job: &mut TickJob<'_>) -> Self {
        let state = &*job.state;
        Self {
            owner: Owner {
                lifetime: job.lifetime,
                revision: state.presentation_revision,
                actor: job.actor.to_shared(),
                context: Arc::new(std::mem::take(&mut job.context)),
            },
            binding: state.rig_binding,
            geometry: state.geometry_binding,
            epoch: state.animation_epoch,
            born: state.lifetime_epoch,
            history: state
                .history
                .iter()
                .skip(state.history.len().saturating_sub(2))
                .copied()
                .collect(),
            motion: state.motion,
            variables: state.variables.clone(),
            controllers: state.controllers.clone(),
            clocks: state.clips.clocks.clone(),
            visibility: state.visibility,
            parents: state.parent_setups.clone(),
        }
    }

    /// Run the same tick evaluator without borrowing the published rig or its scratch.
    fn evaluate(self, catalogs: Catalogs<'_>) -> Option<Evaluation> {
        let (assets, layout) = catalogs.vanilla;
        let mut state =
            geometry::resolve_binding(assets, layout, &*self.owner.actor, self.born, self.binding)?;
        if state.geometry_binding != self.geometry {
            return None;
        }
        state.animation_epoch = self.epoch;
        state.completed_tick = catalogs.tick.saturating_sub(1);
        state.initialized = true;
        state.history = self.history;
        state.motion = self.motion;
        state.variables = self.variables;
        state.controllers = self.controllers;
        state.clips.clocks = self.clocks;
        state.visibility = self.visibility;
        state.parent_setups = self.parents;
        let mut job = self.owner.job(&mut state);
        let mut left = job.molang_budget(catalogs);
        Some(evaluate_job(&mut job, catalogs, &mut left))
    }
}

impl Owner {
    /// Reconstruct the borrowed call only for the duration of evaluation or ordered commit.
    fn job<'a>(&'a self, state: &'a mut ActorRigState) -> TickJob<'a> {
        TickJob {
            lifetime: self.lifetime,
            actor: &*self.actor,
            state,
            context: (*self.context).clone(),
            view_changed: false,
            refresh_view: false,
            step: Step::Evaluate { pack: false },
            warm_candidate: false,
            outcome: None,
        }
    }
}

impl Pending {
    /// The worker drops its only strong reference after publishing the complete vector.
    pub(super) fn ready(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|batch| Arc::strong_count(&batch.results) == 1)
    }

    /// Reserve every evaluating rig in full before removing work from the serial ledger.
    pub(super) fn dispatch(
        &mut self,
        jobs: &mut Vec<TickJob<'_>>,
        catalogs: &OwnedCatalogs,
        mut left: usize,
        catalog: rig_map::Stamp,
    ) {
        let mut count = 0;
        for job in jobs.iter().filter(|job| job.evaluates()) {
            let Some(rest) = left.checked_sub(job.molang_budget(catalogs.view())) else {
                return;
            };
            left = rest;
            count += usize::from(Input::eligible(job, catalogs.view()));
        }
        if count < RIGS_PER_HELPER {
            return;
        }
        let mut inputs = Vec::with_capacity(count);
        jobs.retain_mut(|job| {
            if !Input::eligible(job, catalogs.view()) {
                return true;
            }
            inputs.push(Input::capture(job));
            false
        });
        let results = Arc::new(OnceLock::new());
        self.0 = Some(Batch {
            catalog,
            catalogs: catalogs.clone(),
            owners: inputs.iter().map(|input| input.owner.clone()).collect(),
            results: Arc::clone(&results),
        });
        let catalogs = catalogs.clone();
        background::spawn(move || {
            if Arc::strong_count(&results) == 1 {
                return;
            }
            let evaluated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                inputs
                    .into_par_iter()
                    .map(|input| input.evaluate(catalogs.view()))
                    .collect()
            }));
            match evaluated {
                Ok(outputs) => {
                    let _ = results.set(outputs);
                }
                Err(_) => tracing::error!("remote pose worker failed, retrying synchronously"),
            }
        });
    }
}

impl ActorAnimationStore {
    /// A display frame only takes completed work. A new tick needs the previous clocks,
    /// so it computes late results itself instead of waiting for a queued callback.
    pub(super) fn publish_visuals(&mut self, due: bool) {
        if !due && !self.pending_visuals.ready() {
            return;
        }
        let Some(batch) = self.pending_visuals.0.take() else {
            return;
        };
        if batch.catalog != self.catalog_revision || batch.catalogs.tick != self.completed_tick {
            return;
        }
        let mut outputs = Arc::into_inner(batch.results)
            .and_then(OnceLock::into_inner)
            .unwrap_or_default()
            .into_iter();
        let mut ledger = Ledger {
            tick: self.completed_tick,
            advance_history: true,
            next_reset_generation: &mut self.next_reset_generation,
            stats: &mut self.stats,
            starved: None,
            clip_effects: Vec::new(),
        };
        for owner in batch.owners {
            let result = outputs.next().flatten();
            if !self
                .rigs
                .get(&owner.lifetime)
                .is_some_and(|state| state.presentation_revision == owner.revision)
            {
                continue;
            }
            let state = self.rigs.get_mut(&owner.lifetime).unwrap();
            let mut job = owner.job(state);
            job.outcome = Some(result.unwrap_or_else(|| {
                let mut left = job.molang_budget(batch.catalogs.view());
                evaluate_job(&mut job, batch.catalogs.view(), &mut left)
            }));
            ledger.apply_current(&mut job);
        }
        clip_events::publish(
            &batch.catalogs.vanilla.0,
            None,
            ledger.clip_effects,
            &mut self.clip_effects,
        );
    }
}

#[cfg(test)]
mod tests;
