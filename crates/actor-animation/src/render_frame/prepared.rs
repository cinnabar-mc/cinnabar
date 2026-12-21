//! Exact setup reuse for stationary remote players within one completed tick.
use super::*;
use evaluation::frame_cache::FrameGuards;
use evaluation::variables::frame::{FrameVariableLease, FrameVariables};

#[derive(Debug, Default)]
pub(super) struct Setup {
    valid: Option<((u64, PresentationRevision), u64, FrameGuards)>,
    variables: FrameVariables,
    held_scale: Option<f32>,
    clips: Vec<tick::WeightedClip>,
}

pub(super) struct Prepared<'a> {
    pub variables: FrameVariableLease<'a>,
    pub held_scale: Option<f32>,
    pub clips: Cow<'a, [tick::WeightedClip]>,
}

impl Setup {
    /// Tick history can change independently of the actor snapshot.
    pub(super) fn invalidate(&mut self) {
        self.valid = None;
    }

    /// Reuse only the prefix before bone channels. Every sample still runs the pose,
    /// material and attachment passes with its live camera and fractional time.
    pub(super) fn sample<'a>(
        &'a mut self,
        stamp: (u64, PresentationRevision),
        evaluator: &evaluation::Evaluator<'_>,
        state: &ActorRigState,
        frame: &FrameState,
        scratch: &'a mut FrameVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Result<Prepared<'a>, EvalError> {
        if !self
            .valid
            .as_ref()
            .is_some_and(|(snapshot, life_tick, guards)| {
                *snapshot == stamp
                    && *life_tick == evaluator.life_tick
                    && guards.matches(evaluator, budget)
            })
        {
            self.invalidate();
            let mut variables = scratch.lease(&frame.motion.variables);
            let scale =
                sampling::prepare_variables(evaluator, state, None, &mut variables, budget)?;
            let clips = clips::sample(
                evaluator,
                &mut variables,
                state,
                clips::ClipHistory::current(frame, state),
                None,
                true,
                budget,
            )?;
            let Some(guards) = variables.setup_guards(evaluator.assets) else {
                return Ok(Prepared {
                    variables,
                    held_scale: scale,
                    clips: Cow::Owned(clips),
                });
            };
            variables.clear_temporaries();
            self.variables.seed(&variables);
            self.held_scale = scale;
            self.clips = clips;
            self.valid = Some((stamp, evaluator.life_tick, guards));
        }
        Ok(Prepared {
            variables: self.variables.lease(&frame.motion.variables),
            held_scale: self.held_scale,
            clips: Cow::Borrowed(&self.clips),
        })
    }
}
