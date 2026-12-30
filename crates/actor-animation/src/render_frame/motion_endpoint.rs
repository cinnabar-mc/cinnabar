use super::*;

/// Ordinary inputs stay at their tick endpoints while selected motion queries sample the frame.
#[derive(Clone, Debug, Default)]
pub(crate) struct MotionEndpointState {
    pub samples_camera_poses: bool,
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
    /// Writes of the scripts this tick's animations scheduled, which only the tick runs.
    pub clip_event_effects: evaluation::MolangEffects,
}

pub(super) struct MotionEndpoint<'a> {
    pub evaluator: evaluation::Evaluator<'a>,
    pub variables: evaluation::variables::frame::FrameVariableLease<'a>,
    pub clips: &'a [tick::WeightedClip],
    pub scale: Option<[f32; 4]>,
}

impl MotionEndpointState {
    /// Whether scripts beyond the rig's own wrote variables that the baseline lacks.
    pub(super) fn has_script_writes(&self) -> bool {
        !self.server_effects.is_empty() || !self.clip_event_effects.is_empty()
    }

    /// Replays an endpoint with frame rotation, swelling and swing, retaining its other inputs.
    /// Camera replay keeps the endpoint clock for ordinary time reads.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sample<'a>(
        &'a self,
        base: evaluation::Evaluator<'a>,
        state: &ActorRigState,
        (amount, swing, moving): (f32, Option<f32>, super::sampling::Moving),
        camera: bool,
        publish: bool,
        budget: &mut EvalBudget<'_>,
        scratch: &'a mut evaluation::variables::frame::FrameVariables,
        replay: &'a mut clips::Replay,
    ) -> Result<MotionEndpoint<'a>, EvalError> {
        let evaluator = evaluation::Evaluator {
            context: &self.context,
            anim_tick: self.anim_tick,
            life_tick: self.life_tick,
            swell_amount: Some(amount),
            frame: camera.then(|| query::FrameInputs {
                alpha: self.context.frame_alpha,
                ..base.frame_inputs()
            }),
            presentation_alpha: Some(base.frame_inputs().alpha),
            query_history: Some(&self.queries),
            actor: match self.actor.as_deref() {
                Some(actor) => actor,
                None => base.actor,
            },
            ..base
        };
        let mut variables = scratch.lease(&self.variables);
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
            super::sampling::run_setup(
                &evaluator,
                script as usize,
                moving,
                &mut variables,
                budget,
            )?;
        }
        if state.complete_spear_variables {
            evaluator.layout.engine.spear.apply(
                &mut variables,
                evaluator.actor,
                evaluator.context,
                evaluator.input,
                swing.unwrap_or(evaluator.input.attack_time),
                evaluator.frame_inputs().alpha,
            );
        }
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
        let clips = if camera || self.sampling.as_ref().is_some_and(|s| s.samples_clips()) {
            clips::sample(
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
                replay,
            )?
        } else {
            self.journal.apply(&mut variables)?;
            self.server_effects.apply(&mut variables)?;
            self.clips.as_slice()
        };
        Ok(MotionEndpoint {
            evaluator,
            variables,
            clips,
            scale,
        })
    }
}
