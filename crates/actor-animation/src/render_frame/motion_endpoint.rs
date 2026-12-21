use super::*;

/// Ordinary inputs stay at their tick endpoints while selected motion queries sample the frame.
#[derive(Clone, Debug, Default)]
pub(crate) struct MotionEndpointState {
    pub variables: MolangVariables,
    pub sampling: Option<Arc<super::motion_sampling::MotionSampling>>,
    pub queries: Vec<(u32, MolangValue)>,
    pub actor: Option<Arc<dyn AnimatedActor>>,
    pub context: ActorTickContext,
    pub input: ActorTickInput,
    pub anim_tick: u64,
    pub life_tick: u64,
    pub clips: Vec<tick::WeightedClip>,
    pub clocks: super::super::clock::ClipClocks,
    pub controllers: Vec<ControllerState>,
    pub journal: tick::controller::ControllerJournal,
    pub server_effects: evaluation::MolangEffects,
}

pub(super) struct MotionEndpoint<'a> {
    pub evaluator: evaluation::Evaluator<'a>,
    pub variables: evaluation::variables::frame::FrameVariableLease<'a>,
    pub clips: Cow<'a, [tick::WeightedClip]>,
    pub scale: Option<[f32; 4]>,
}

/// Selection belongs to exactly one endpoint of one completed actor tick.
#[derive(Debug, Default)]
pub(super) struct Scratch {
    variables: evaluation::variables::frame::FrameVariables,
    player: Option<Box<evaluation::player::Setup>>,
    selected: Option<Box<Selection>>,
}

#[derive(Debug)]
struct Selection {
    stamp: (u64, PresentationRevision),
    inputs: evaluation::frame_cache::ClipInputs,
    clips: Vec<tick::WeightedClip>,
}

impl Scratch {
    /// Frozen clocks, controllers, queries and history are replaced together.
    pub(super) fn rebase(&mut self, variables: &MolangVariables) {
        self.variables.rebase(variables);
        if let Some(player) = &mut self.player {
            player.invalidate();
        }
        self.selected = None;
    }
}

impl MotionEndpointState {
    /// Replays an endpoint with frame rotation, swelling and swing, retaining its other inputs.
    /// A `camera` context replaces the tick's camera and resamples camera-weighted clips.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sample<'a>(
        &'a self,
        base: evaluation::Evaluator<'a>,
        state: &ActorRigState,
        live: &MolangVariables,
        stamp: Option<(u64, PresentationRevision)>,
        (amount, swing): (f32, Option<f32>),
        camera: Option<&'a ActorTickContext>,
        publish: bool,
        budget: &mut EvalBudget<'_>,
        scratch: &'a mut Scratch,
    ) -> Result<MotionEndpoint<'a>, EvalError> {
        let evaluator = evaluation::Evaluator {
            context: camera.unwrap_or(&self.context),
            anim_tick: self.anim_tick,
            life_tick: self.life_tick,
            swell_amount: Some(amount),
            presentation_alpha: Some(base.context.frame_alpha),
            query_history: Some(&self.queries),
            actor: match self.actor.as_deref() {
                Some(actor) => actor,
                None => base.actor,
            },
            ..base
        };
        let mut variables = if let Some(key) = stamp
            && evaluation::player::Setup::eligible(&evaluator, state)
        {
            scratch.player.get_or_insert_with(Default::default).sample(
                key,
                &evaluator,
                &self.variables,
                swing,
                budget,
            )?
        } else {
            let mut variables = scratch.variables.lease(&self.variables);
            if let Some(swing) = swing {
                variables.set(evaluator.layout.engine.attack_time, swing);
            }
            // Replay held-expression effects before this endpoint's downstream scripts.
            tick::scale::evaluate_held_item(
                &evaluator,
                &evaluator.assets.rig_bindings()[state.rig_binding],
                &mut variables,
                budget,
            )?;
            if let Some(script) = evaluator.assets.rig_bindings()[state.rig_binding].pre_animation {
                if evaluator.actor.runtime_id() == base.actor.runtime_id()
                    && let Some(effects) =
                        live.matching_setup(script as usize, &evaluator, &variables, budget)
                {
                    variables.clear_temporaries();
                    effects.apply(&mut variables)?;
                } else {
                    evaluator.run(script as usize, &mut variables, 0.0, budget)?;
                }
            }
            if state.complete_spear_variables {
                evaluator.layout.engine.spear.apply(
                    &mut variables,
                    evaluator.actor,
                    evaluator.context,
                    evaluator.input,
                    swing.unwrap_or(evaluator.input.attack_time),
                );
            }
            variables
        };
        if publish {
            variables.capture_writes();
        }
        let scale = tick::scale::evaluate_model(
            &evaluator,
            &evaluator.assets.rig_bindings()[state.rig_binding],
            &mut variables,
            budget,
        )?;
        tick::set_item_rotation_factor(&evaluator.layout.engine, &mut variables);
        let clips = if camera.is_some() || self.sampling.as_ref().is_some_and(|s| s.samples_clips())
        {
            let stamp =
                stamp.filter(|_| self.server_effects.is_empty() && !self.journal.has_effects());
            if stamp.is_some_and(|key| {
                scratch.selected.as_ref().is_some_and(|selection| {
                    selection.stamp == key && selection.inputs.matches(&variables, budget)
                })
            }) {
                Cow::Borrowed(scratch.selected.as_ref().unwrap().clips.as_slice())
            } else {
                let start = variables.invocation_count();
                let clips = clips::sample(
                    &evaluator,
                    &mut variables,
                    state,
                    clips::ClipHistory {
                        clips: &self.clips,
                        clocks: &self.clocks,
                        controllers: &self.controllers,
                        journal: &self.journal,
                        server_effects: &self.server_effects,
                    },
                    self.sampling.as_deref(),
                    false,
                    budget,
                )?;
                if let (Some(stamp), Some(start)) = (stamp, start)
                    && let Some(inputs) = variables.clip_inputs(start, &evaluator, budget)
                {
                    let selection = scratch.selected.insert(Box::new(Selection {
                        stamp,
                        inputs,
                        clips,
                    }));
                    Cow::Borrowed(selection.clips.as_slice())
                } else {
                    Cow::Owned(clips)
                }
            }
        } else {
            self.journal.apply(&mut variables)?;
            self.server_effects.apply(&mut variables)?;
            Cow::Borrowed(self.clips.as_slice())
        };
        Ok(MotionEndpoint {
            evaluator,
            variables,
            clips,
            scale,
        })
    }
}
