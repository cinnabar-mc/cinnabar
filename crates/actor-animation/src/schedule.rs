//! One tick's rig evaluation, concurrent yet identical to the serial order.
//!
//! Generations and the world budget are settled serially; rigs evaluate together only in a run
//! whose remaining world budget covers each rig's whole actor budget, so none can exhaust it.

use std::sync::{
    Condvar, Mutex, PoisonError,
    atomic::{AtomicUsize, Ordering},
};

use super::store::recycle;
use super::*;

mod offscreen;
use offscreen::{hold_culled, hold_pose_history, initially_admitted, out_of_view};
mod fanout;
mod warmups;
use fanout::current_helpers;

/// What a rig does this tick once its motion has advanced.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    /// Motion only; no pose this tick.
    Hold,
    GeometryOnly,
    Evaluate {
        pack: bool,
    },
    /// Scripts, clocks and scheduled effects beside a held pose.
    Effects {
        pack: bool,
    },
}

pub(super) struct TickJob<'a> {
    lifetime: ActorLifetimeId,
    state: &'a mut ActorRigState,
    actor: &'a dyn AnimatedActor,
    context: ActorTickContext,
    view_changed: bool,
    refresh_view: bool,
    step: Step,
    /// Eligibility captured before warm evaluation can change geometry or culling state.
    warm_candidate: bool,
    /// `None` for an evaluating rig means the world budget was already spent.
    outcome: Option<Evaluation>,
}

struct Evaluation {
    result: Result<EvaluatedState, EvalError>,
    used: usize,
}

/// Catalogs a tick evaluates against.
#[derive(Clone, Copy)]
struct Catalogs<'a> {
    vanilla: (&'a RuntimeEntityAssets, &'a VariableLayout),
    pack: Option<(&'a RuntimeEntityAssets, &'a VariableLayout)>,
    tick: u64,
    exempt: Option<u64>,
}

impl ActorAnimationStore {
    /// Checks admission before allocating jobs or constructing actor contexts for a frame.
    pub fn needs_initial_presentation<A: AnimatedActor>(
        &self,
        actors: &HashMap<u64, A>,
        view: Option<&ActorAnimationView>,
        exempt: Option<u64>,
        admit: impl Fn(&A) -> bool,
    ) -> bool {
        self.rigs.pending().any(|(lifetime, state)| {
            actors.get(&lifetime.runtime_id).is_some_and(|actor| {
                admit(actor)
                    && initially_admitted(
                        state,
                        actor,
                        view,
                        exempt,
                        self.assets.as_deref(),
                        self.pack.as_ref(),
                    )
            })
        })
    }

    /// [`Self::advance_tick`] with each context built in two parts, so a rig outside the view
    /// pays only for the first. `motion` returns a context holding the facts motion, seeding and
    /// culling read, the skin model inputs, and lookups `complete` reuses to fill in the rest.
    /// `motion_revision` is the shared snapshot stamp from advancing the world's motion.
    pub fn advance_tick_in_parts<'a, A: AnimatedActor, S>(
        &mut self,
        actors: &HashMap<u64, A>,
        view: Option<&ActorAnimationView>,
        exempt: Option<u64>,
        evaluate: bool,
        reset_motion_history: bool,
        motion_revision: Option<u64>,
        motion: impl Fn(
            &A,
        ) -> (
            ActorTickContext,
            Option<&'a Arc<render_api::SkinGeometrySource>>,
            S,
        ),
        complete: impl Fn(&A, ActorTickContext, S) -> ActorTickContext,
    ) {
        self.evaluate_in_parts(
            actors,
            view,
            exempt,
            PoseStep::Tick {
                evaluate,
                reset_motion_history,
            },
            motion_revision,
            motion,
            complete,
        );
    }

    /// Evaluates a step whose contexts are built whole.
    pub(super) fn evaluate_tick<A: AnimatedActor>(
        &mut self,
        actors: &HashMap<u64, A>,
        view: Option<&ActorAnimationView>,
        exempt: Option<u64>,
        step: PoseStep,
        context: impl Fn(&A) -> ActorTickContext,
    ) {
        self.evaluate_in_parts(
            actors,
            view,
            exempt,
            step,
            None,
            |actor| (context(actor), None, ()),
            |_, context, ()| context,
        );
    }

    fn evaluate_in_parts<'a, A: AnimatedActor, S>(
        &mut self,
        actors: &HashMap<u64, A>,
        view: Option<&ActorAnimationView>,
        exempt: Option<u64>,
        step: PoseStep,
        motion_revision: Option<u64>,
        motion: impl Fn(
            &A,
        ) -> (
            ActorTickContext,
            Option<&'a Arc<render_api::SkinGeometrySource>>,
            S,
        ),
        complete: impl Fn(&A, ActorTickContext, S) -> ActorTickContext,
    ) {
        let (evaluate, reset_motion_history, refresh_view, initialize_new, refresh_local) =
            match step {
                PoseStep::Tick {
                    evaluate,
                    reset_motion_history,
                } => (evaluate, reset_motion_history, false, false, None),
                PoseStep::Frame {
                    initialize_new,
                    refresh_local,
                } => (true, false, true, initialize_new, refresh_local),
            };
        if !refresh_view {
            self.completed_tick = self.completed_tick.saturating_add(1);
        }
        let Some(assets) = self.assets.clone() else {
            return;
        };
        let parallel = self.parallel();
        let mut world_left = self.world_budget();
        let Self {
            layout,
            pack,
            rigs,
            tick_scratch,
            skin_preparation,
            runtime_to_lifetime,
            first_starved,
            completed_tick,
            next_reset_generation,
            next_rest_reset_generation,
            stats,
            clip_effects,
            ..
        } = self;
        let completed_tick = *completed_tick;
        let mut ordered: Vec<(ActorLifetimeId, &mut ActorRigState)> =
            recycle(std::mem::take(&mut tick_scratch.ordered));
        if refresh_view {
            let local = refresh_local.and_then(|id| runtime_to_lifetime.get(&id).copied());
            if !initialize_new || rigs.pending().next().is_none() {
                ordered.extend(local.and_then(|id| rigs.get_mut(&id).map(|state| (id, state))));
            } else {
                // Only the admitted rigs take a new presentation revision.
                ordered.extend(
                    rigs.iter_mut_where(|lifetime, state| {
                        Some(*lifetime) == local
                            || (!state.initialized
                                && actors.get(&lifetime.runtime_id).is_some_and(|actor| {
                                    initially_admitted(
                                        state,
                                        actor,
                                        view,
                                        exempt,
                                        Some(&assets),
                                        pack.as_ref(),
                                    )
                                }))
                    })
                    .map(|(lifetime, state)| (*lifetime, state)),
                );
            }
        } else {
            ordered.reserve(rigs.len());
            ordered.extend(rigs.iter_mut().map(|(lifetime, state)| (*lifetime, state)));
        }
        // A requested local draw refresh keeps its budget priority over new rigs.
        if refresh_view
            && let Some(index) = ordered
                .iter()
                .position(|(lifetime, _)| Some(lifetime.runtime_id) == refresh_local)
        {
            ordered[..=index].rotate_right(1);
        }
        // Start where the world budget ran out last tick so no actor starves every tick.
        if !refresh_view && let Some(start) = evaluate.then(|| first_starved.take()).flatten() {
            let first = ordered.partition_point(|(lifetime, _)| *lifetime < start);
            ordered.rotate_left(first);
        }
        let mut jobs = recycle(std::mem::take(&mut tick_scratch.visible));
        jobs.reserve(ordered.len());
        let mut offscreen_jobs = recycle(std::mem::take(&mut tick_scratch.offscreen));
        let mut returning = false;
        for (lifetime, state) in ordered.drain(..) {
            let Some(owned) = actors.get(&lifetime.runtime_id) else {
                continue;
            };
            let actor: &dyn AnimatedActor = owned;
            // Fixed ticks observe ownership before any evaluation budget branch.
            // Failed animation cannot starve static publication for later actors.
            if !refresh_view {
                if actor.runtime_id() == lifetime.runtime_id
                    && actor.spawn_revision() == lifetime.spawn_revision
                    && runtime_to_lifetime.get(&lifetime.runtime_id) == Some(&lifetime)
                {
                    if state.rest_reset_pending {
                        if let Some(next) = next_rest_reset_generation.checked_add(1) {
                            state.rest_reset_generation = *next_rest_reset_generation;
                            *next_rest_reset_generation = next;
                            state.rest_reset_pending = false;
                        } else {
                            state.rest_reset_generation = 0;
                        }
                    }
                    state.rest_completed_tick =
                        if state.rest_reset_generation != 0 && !state.rest_reset_pending {
                            completed_tick
                        } else {
                            0
                        };
                } else {
                    state.rest_completed_tick = 0;
                }
            }
            let (context, skin_geometry, found) = motion(owned);
            let initial = !state.initialized;
            if (reset_motion_history || initial)
                && skin::sync_skin(
                    state,
                    skin_geometry.or(context.skin_geometry.as_ref()),
                    skin_preparation,
                )
            {
                stats.invalid_skin_geometries = stats.invalid_skin_geometries.saturating_add(1);
            }
            if !refresh_view {
                state.expect_tick_source(motion_revision);
                advance_motion(state, actor, &context, reset_motion_history);
            } else if initial {
                super::tick::seed_presentation_input(state, actor, &context);
            } else if let Some(ticks) = super::tick::local_use_counter(actor, &context)
                && let Some(input) = state.history.back_mut()
            {
                input.item_use_ticks = ticks;
            }
            let view_changed = state
                .view_context
                .is_some_and(|old| old != context.is_local_first_person);
            let mut queue = &mut jobs;
            let mut visible = None;
            let step = if !evaluate || context.appearance_pending {
                Step::Hold
            } else if state.fallback == EntityRigFallback::GeometryOnly {
                Step::GeometryOnly
            } else {
                let catalog = if state.pack {
                    pack.as_ref().map(|pack| &*pack.assets)
                } else {
                    Some(&*assets)
                };
                match catalog {
                    None => Step::Hold,
                    Some(catalog) if out_of_view(view, exempt, state, actor, catalog) => {
                        match offscreen::step(view, state, actor, catalog).filter(|_| !refresh_view)
                        {
                            Some(step) => {
                                queue = &mut offscreen_jobs;
                                step
                            }
                            // Nothing below reads a held rig, so it settles without a full context.
                            None => {
                                state.clips.held |= !refresh_view;
                                hold_culled(state, &context, !refresh_view, completed_tick);
                                continue;
                            }
                        }
                    }
                    Some(catalog) => {
                        visible = Some(catalog);
                        returning |= state.culled;
                        Step::Evaluate { pack: state.pack }
                    }
                }
            };
            let context = complete(owned, context, found);
            if !refresh_view
                && exempt != Some(lifetime.runtime_id)
                && let Some((view, catalog)) = view.zip(visible)
                && offscreen::pace(state, actor, &context, view, completed_tick, catalog)
            {
                state.query_context = context;
                continue;
            }
            queue.push(TickJob {
                lifetime,
                state,
                actor,
                context,
                view_changed,
                refresh_view: refresh_view && !initial,
                step,
                warm_candidate: false,
                outcome: None,
            });
        }
        // Rigs in view spend the world budget first, and only they warm up.
        let in_view = jobs.len();
        jobs.append(&mut offscreen_jobs);
        let parallel =
            parallel && jobs.len() >= RIGS_PER_HELPER && rayon::current_num_threads() > 1;
        tick_scratch.ordered = recycle(ordered);
        tick_scratch.offscreen = recycle(offscreen_jobs);
        let catalogs = OwnedCatalogs {
            vanilla: (assets, Arc::clone(layout)),
            pack: pack
                .as_ref()
                .map(|pack| (Arc::clone(&pack.assets), Arc::clone(&pack.layout))),
            tick: completed_tick,
            exempt,
        };
        let mut ledger = Ledger {
            tick: completed_tick,
            advance_history: !refresh_view,
            next_reset_generation,
            stats,
            starved: None,
            clip_effects: Vec::new(),
        };
        // A rig back in view first evaluates its previous tick, so its first frame blends. These
        // warm-ups share a capped slice of the world budget, and one that fails is not retried.
        let warm_failed = if refresh_view || !returning {
            Vec::new()
        } else {
            warmups::run(
                &mut jobs[..in_view],
                &catalogs,
                &mut ledger,
                &mut world_left,
                parallel,
            )
        };
        let mut next = 0;
        while next < jobs.len() {
            let (mut end, mut evaluating) = (next, 0);
            let mut reserved = 0;
            if parallel {
                while let Some(job) = jobs.get(end) {
                    if job.evaluates() {
                        let allowance = job.molang_budget(catalogs.view());
                        if allowance > world_left - reserved {
                            break;
                        }
                        reserved += allowance;
                        evaluating += 1;
                    }
                    end += 1;
                }
            }
            if evaluating < RIGS_PER_HELPER {
                let end = end.max(next + 1);
                for job in &mut jobs[next..end] {
                    if job.evaluates() && world_left > 0 {
                        job.outcome = Some(evaluate_job(job, catalogs.view(), &mut world_left));
                    }
                    ledger.apply_current(job);
                }
                next = end;
                continue;
            }
            evaluate_concurrently(&mut jobs[next..end], evaluating, catalogs.clone());
            for job in &mut jobs[next..end] {
                if let Some(outcome) = &job.outcome {
                    world_left = world_left.saturating_sub(outcome.used);
                }
                ledger.apply_current(job);
            }
            next = end;
        }
        for index in warm_failed {
            jobs[index].state.culled = false;
        }
        tick_scratch.visible = recycle(jobs);
        rigs.retire_presented();
        let starved = ledger.starved;
        clip_events::publish(
            &catalogs.vanilla.0,
            pack.as_ref().map(|pack| &*pack.assets),
            ledger.clip_effects,
            clip_effects,
        );
        if evaluate && !refresh_view {
            *first_starved = starved;
        }
    }

    #[cfg(not(any(test, feature = "test-support")))]
    const fn parallel(&self) -> bool {
        true
    }

    #[cfg(not(any(test, feature = "test-support")))]
    const fn world_budget(&self) -> usize {
        MAX_MOLANG_OPS_PER_WORLD_TICK
    }

    #[cfg(any(test, feature = "test-support"))]
    fn parallel(&self) -> bool {
        !self.schedule.serial
    }

    #[cfg(any(test, feature = "test-support"))]
    fn world_budget(&self) -> usize {
        self.schedule.world_budget
    }
}

/// Test-only overrides proving the parallel schedule matches the serial one.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
pub(super) struct TestSchedule {
    pub(super) serial: bool,
    pub(super) world_budget: usize,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for TestSchedule {
    fn default() -> Self {
        Self {
            serial: false,
            world_budget: MAX_MOLANG_OPS_PER_WORLD_TICK,
        }
    }
}

impl TickJob<'_> {
    const fn evaluates(&self) -> bool {
        self.poses() || self.runs_effects_only()
    }

    const fn poses(&self) -> bool {
        matches!(self.step, Step::Evaluate { .. })
    }

    const fn runs_effects_only(&self) -> bool {
        matches!(self.step, Step::Effects { .. })
    }

    /// Returns the full allowance a worker must reserve for this rig's catalog.
    fn molang_budget(&self, catalogs: Catalogs<'_>) -> usize {
        let assets = if self.state.pack {
            catalogs.pack.map(|(assets, _)| assets)
        } else {
            Some(catalogs.vanilla.0)
        };
        // The local rig also poses its menu and paper doll models.
        let evaluations = if catalogs.exempt == Some(self.actor.runtime_id()) {
            3
        } else {
            1
        };
        assets.map_or(MAX_MOLANG_OPS_PER_ACTOR_TICK, |assets| {
            evaluations_budget(assets, self.state.rig_binding, evaluations)
        })
    }
}

/// Returning rigs' warm-ups spend at most this fraction of the tick's remaining world budget.
const RESUME_WARMUP_SHARE: usize = 4;

/// Minimum concurrent run and rigs per warm-up helper.
const RIGS_PER_HELPER: usize = 4;
/// Helpers beside the caller, shared by tick evaluation and render-frame sampling.
pub const MAX_HELPERS: usize = 7;

/// Catalogs a helper holds past the caller's borrow.
#[derive(Clone)]
struct OwnedCatalogs {
    vanilla: (Arc<RuntimeEntityAssets>, Arc<VariableLayout>),
    pack: Option<(Arc<RuntimeEntityAssets>, Arc<VariableLayout>)>,
    tick: u64,
    exempt: Option<u64>,
}

impl OwnedCatalogs {
    fn view(&self) -> Catalogs<'_> {
        Catalogs {
            vanilla: (&self.vanilla.0, &self.vanilla.1),
            pack: self
                .pack
                .as_ref()
                .map(|(assets, layout)| (&**assets, &**layout)),
            tick: self.tick,
            exempt: self.exempt,
        }
    }
}

/// Rigs of one run, claimed one at a time by the caller and any helper that wakes in time.
struct Board {
    claims: Mutex<Claims>,
    next: AtomicUsize,
    settled: Condvar,
    jobs: JobsPtr,
    len: usize,
    catalogs: OwnedCatalogs,
    pass: Pass,
}

struct Claims {
    /// Cleared once the caller stops waiting; a later helper then touches nothing.
    open: bool,
    /// Helpers holding a borrow, including the caller.
    busy: usize,
    panic: Option<Box<dyn std::any::Any + Send>>,
}

struct JobsPtr(*mut TickJob<'static>);

// SAFETY: only helpers admitted while open may dereference a uniquely claimed job. The caller
// keeps all jobs alive and untouched until every admitted helper settles (`evaluate_with_helpers`).
unsafe impl Send for JobsPtr {}
// SAFETY: as above; distinct claims never alias.
unsafe impl Sync for JobsPtr {}

/// The evaluator input and eligibility used by a board.
#[derive(Clone, Copy)]
enum Pass {
    Current,
    PreviousWarmup,
}

impl Pass {
    /// Runs only jobs admitted to this pass, with the caller's allowance.
    fn evaluate(self, job: &mut TickJob<'_>, catalogs: Catalogs<'_>, left: &mut usize) {
        match self {
            Self::Current if job.evaluates() => {
                job.outcome = Some(evaluate_job(job, catalogs, left));
            }
            Self::PreviousWarmup if job.warm_candidate => {
                job.outcome = Some(warmups::evaluate(job, catalogs, left));
            }
            _ => {}
        }
    }
}

impl Board {
    /// Holds a borrowed run until all claimed jobs settle; late helpers see a closed board.
    fn new(jobs: &mut [TickJob<'_>], catalogs: OwnedCatalogs, pass: Pass) -> Self {
        Self {
            next: AtomicUsize::new(0),
            claims: Mutex::new(Claims {
                open: true,
                busy: 0,
                panic: None,
            }),
            settled: Condvar::new(),
            jobs: JobsPtr(jobs.as_mut_ptr().cast()),
            len: jobs.len(),
            catalogs,
            pass,
        }
    }

    /// Recovers the claim lock after a worker panic.
    fn lock(&self) -> std::sync::MutexGuard<'_, Claims> {
        self.claims.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Evaluates claimed rigs until none are left or the caller has stopped waiting.
    fn help(&self) {
        let catalogs = self.catalogs.view();
        self.help_with(|job| {
            let mut own = job.molang_budget(catalogs);
            self.pass.evaluate(job, catalogs, &mut own);
        });
    }

    /// One lifetime lock per helper on entry and exit. The cursor only assigns unique indices.
    fn help_with(&self, evaluate: impl Fn(&mut TickJob<'_>)) {
        let mut index = {
            let mut claims = self.lock();
            if !claims.open {
                return;
            }
            let first = self.next.fetch_add(1, Ordering::Relaxed);
            if first >= self.len {
                return;
            }
            claims.busy += 1;
            first
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while index < self.len {
                // SAFETY: fetch_add grants this index once. The caller waits for busy to reach
                // zero under the same mutex before any job can be read, moved or released.
                evaluate(unsafe { &mut *self.jobs.0.add(index) });
                index = self.next.fetch_add(1, Ordering::Relaxed);
            }
        }));
        let mut claims = self.lock();
        claims.busy -= 1;
        if let Err(panic) = result {
            claims.panic.get_or_insert(panic);
        }
        if !claims.open && claims.busy == 0 {
            self.settled.notify_one();
        }
    }
}

/// Evaluates a run's rigs on the calling thread while pool threads claim rigs beside it. The
/// caller never waits for a helper that has not claimed a rig, so a busy pool costs it nothing.
fn evaluate_concurrently(jobs: &mut [TickJob<'_>], evaluating: usize, catalogs: OwnedCatalogs) {
    let helpers = current_helpers(evaluating, rayon::current_num_threads().saturating_sub(1));
    evaluate_with_helpers(jobs, catalogs, Pass::Current, helpers);
}

/// Bounds warm-up launches across budget-limited runs.
fn helper_count(evaluating: usize, available: usize) -> usize {
    (evaluating / RIGS_PER_HELPER)
        .min(MAX_HELPERS)
        .min(available)
}

/// Lets the caller help, closes claims, and waits only for already claimed jobs before returning.
fn evaluate_with_helpers(
    jobs: &mut [TickJob<'_>],
    catalogs: OwnedCatalogs,
    pass: Pass,
    helpers: usize,
) {
    let board = Arc::new(Board::new(jobs, catalogs, pass));
    for _ in 0..helpers {
        let board = Arc::clone(&board);
        rayon::spawn(move || board.help());
    }
    board.help();
    board.settle();
}

impl Board {
    /// Ends the borrow only after every claim, including panic cleanup, has finished.
    fn settle(&self) {
        let mut claims = self.lock();
        claims.open = false;
        while claims.busy > 0 {
            claims = self
                .settled
                .wait(claims)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if let Some(panic) = claims.panic.take() {
            drop(claims);
            std::panic::resume_unwind(panic);
        }
    }
}

/// Evaluates one rig, touching only its own state.
fn evaluate_job(
    job: &mut TickJob<'_>,
    catalogs: Catalogs<'_>,
    world_left: &mut usize,
) -> Evaluation {
    let (Step::Evaluate { pack } | Step::Effects { pack }) = job.step else {
        unreachable!("only evaluating rigs run");
    };
    let Some((assets, layout)) = (if pack {
        catalogs.pack
    } else {
        Some(catalogs.vanilla)
    }) else {
        unreachable!("an evaluating rig's catalog was present when it was scheduled");
    };
    let actor_left = job.molang_budget(catalogs);
    let pass = if job.runs_effects_only() {
        EvaluationPass::Effects
    } else if job.refresh_view
        // Back in view, a rig poses a tick whose scripts and effects already ran.
        || (job.state.culled && job.state.replay_at(catalogs.tick).is_some())
    {
        EvaluationPass::Replay
    } else {
        EvaluationPass::Tick
    };
    let (state, actor, context) = (&mut *job.state, job.actor, &job.context);
    let mut budget = EvalBudget {
        actor_left,
        world_left,
        work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
        used: 0,
        stack: OperandStack::lease(),
        static_draw: None,
    };
    match pass {
        // The held pose keeps the bones it was made for.
        EvaluationPass::Effects => {}
        EvaluationPass::Replay => geometry::reselect_geometry_replay(
            assets,
            layout,
            state,
            actor,
            context,
            &mut budget,
            catalogs.tick,
        ),
        EvaluationPass::Tick => {
            geometry::reselect_geometry(assets, layout, state, actor, context, &mut budget);
        }
    }
    state.refresh_skin_drivers();
    state.bind_skin_clips(assets, layout);
    let mut scratch = std::mem::take(&mut state.scratch);
    let result = evaluate_state(
        assets,
        layout,
        state,
        actor,
        context,
        catalogs.tick,
        &mut budget,
        pass,
        None,
        hud::Output::Full,
        scratch.get(),
    );
    state.scratch = scratch;
    if catalogs.exempt == Some(actor.runtime_id()) {
        // A refresh replays UI inputs that already hold this tick's world writes.
        let world = result
            .as_ref()
            .ok()
            .filter(|_| !job.refresh_view)
            .map(|world| &world.variables);
        let mut ui_context = ActorTickContext {
            is_local_first_person: false,
            is_in_ui: true,
            ..context.clone()
        };
        let mut menu = None;
        hud::evaluate(
            assets,
            layout,
            state,
            world,
            actor,
            &ui_context,
            catalogs.tick,
            &mut budget,
            !job.refresh_view,
            hud::Output::Menu(&mut menu),
        );
        // HUD paper dolls share the level view, unlike actors drawn inside a menu.
        ui_context.is_in_ui = false;
        ui_context.is_paperdoll = true;
        hud::evaluate(
            assets,
            layout,
            state,
            world,
            actor,
            &ui_context,
            catalogs.tick,
            &mut budget,
            !job.refresh_view,
            hud::Output::PaperDoll(menu.as_deref()),
        );
    } else {
        state.ui_pose = None;
        state.ui_animation = None;
        state.paper_doll_animation = None;
    }
    let used = budget.used;
    Evaluation { result, used }
}

/// Store-wide counters a tick advances, always in the serial order.
struct Ledger<'a> {
    tick: u64,
    advance_history: bool,
    next_reset_generation: &'a mut u64,
    stats: &'a mut ActorAnimationStats,
    starved: Option<ActorLifetimeId>,
    clip_effects: Vec<clip_events::PendingSpan>,
}

impl Ledger<'_> {
    fn take_reset_generation(&mut self) -> u64 {
        let generation = *self.next_reset_generation;
        *self.next_reset_generation = generation.saturating_add(1);
        generation
    }

    fn freeze(&mut self) {
        self.stats.frozen_actors = self.stats.frozen_actors.saturating_add(1);
    }

    fn starve(&mut self, lifetime: ActorLifetimeId) {
        self.stats.world_budget_exhaustions = self.stats.world_budget_exhaustions.saturating_add(1);
        self.freeze();
        self.starved.get_or_insert(lifetime);
    }

    /// Warm-ups need the same context again for the current tick.
    fn apply(&mut self, job: &mut TickJob<'_>) {
        job.state.query_context.clone_from(&job.context);
        self.settle(job);
    }

    /// Transfer the finished context without cloning held items, armor and skin references.
    fn apply_current(&mut self, job: &mut TickJob<'_>) {
        self.settle(job);
        if !job.runs_effects_only() {
            std::mem::swap(&mut job.state.query_context, &mut job.context);
        }
    }

    /// Commits one ordered result, preserving the held item facts of effects-only rigs.
    fn settle(&mut self, job: &mut TickJob<'_>) {
        let effects_only = job.runs_effects_only();
        let state = &mut *job.state;
        if effects_only {
            hold_culled(state, &job.context, true, self.tick);
        }
        match job.step {
            Step::Hold => {}
            Step::GeometryOnly => {
                if self.advance_history {
                    hold_pose_history(state);
                }
                if state.reset_pending {
                    state.reset_pending = false;
                    state.reset_generation = self.take_reset_generation();
                    state.animation_epoch = self.tick;
                }
                state.completed_tick = self.tick;
            }
            Step::Evaluate { .. } | Step::Effects { .. } => {
                let Some(Evaluation { result, used }) = job.outcome.take() else {
                    self.starve(job.lifetime);
                    // A frozen tick holds the pose instead of replaying the last change.
                    if self.advance_history {
                        hold_pose_history(state);
                    }
                    return;
                };
                self.stats.evaluated_molang_ops =
                    self.stats.evaluated_molang_ops.saturating_add(used as u64);
                match result {
                    Ok(evaluated) if effects_only => self.commit_effects(job, evaluated),
                    Ok(evaluated) => self.commit(job, evaluated),
                    Err(error) => {
                        match error {
                            EvalError::ActorBudget => {
                                self.stats.actor_budget_exhaustions =
                                    self.stats.actor_budget_exhaustions.saturating_add(1);
                                self.freeze();
                            }
                            EvalError::WorldBudget => self.starve(job.lifetime),
                            EvalError::Invalid => self.freeze(),
                        }
                        if self.advance_history {
                            hold_pose_history(job.state);
                        }
                    }
                }
            }
        }
    }

    fn commit(&mut self, job: &mut TickJob<'_>, mut evaluated: EvaluatedState) {
        let state = &mut *job.state;
        let view_changed = job.view_changed;
        // A rig back in view starts from its new pose, not the one it held.
        let resumed = std::mem::take(&mut state.culled);
        state.clips.held = false;
        clip_events::commit(
            &mut state.clips,
            (job.lifetime, state.pack, state.rig_binding),
            std::mem::take(&mut evaluated.clip_effects),
            !self.advance_history,
            &mut self.clip_effects,
        );
        replay::Replay::commit(
            state,
            &mut evaluated,
            &job.context,
            self.tick,
            job.refresh_view,
            job.context.is_local,
        );
        state.scale = evaluated.scale;
        state.held_item_scale = evaluated.held_item_scale;
        state.visibility = evaluated.visibility;
        let initial = !state.initialized;
        let restart = initial || state.reset_pending || resumed || view_changed;
        if let Some(next) = evaluated.render_frame.as_mut() {
            if restart {
                next.previous_rotation = next.motion.input;
                next.previous_walk = next.motion.input;
            }
            let previous = state.render_frame.as_mut().filter(|_| !restart);
            super::render_frame::carry_motion_history(previous, next, self.advance_history);
        }
        if let Some(old) = std::mem::replace(&mut state.render_frame, evaluated.render_frame) {
            state.scratch.get().retire(old);
        }
        skin_layers::carry(
            &state.skin.layers,
            &mut evaluated.skin_layers,
            restart,
            self.advance_history,
        );
        state.skin.layers = evaluated.skin_layers;
        state.head_rotation = HeadRotation::carry(
            state.head_rotation,
            evaluated.head_angles,
            restart,
            self.advance_history,
        );
        if let Some(mut render) = evaluated.render {
            render::carry_layer_poses(&state.render, &mut render, restart, self.advance_history);
            state.scratch.get().render = std::mem::replace(&mut state.render, render);
        }
        state.initialized = true;
        let current = std::mem::replace(&mut state.current, evaluated.pose);
        state.scratch.get().pose = if restart {
            state.previous.clone_from(&state.current);
            current
        } else if self.advance_history {
            std::mem::replace(&mut state.previous, current)
        } else {
            current
        };
        if std::mem::take(&mut state.reset_pending) {
            state.reset_generation = self.take_reset_generation();
            state.animation_epoch = self.tick;
        }
        if view_changed {
            state.reset_generation = self.take_reset_generation();
        }
        state.view_context = Some(job.context.is_local_first_person);
        state.completed_tick = self.tick;
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod large_script_tests;
