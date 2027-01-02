//! UI animation retains its own controller clocks and its own copy of the script variables.

use super::*;

/// Only the world keeps frame replay. A matching menu sample validates paper-doll composition.
pub(super) enum Output<'a> {
    Full,
    Menu(&'a mut Option<pose::PoseBuffer>),
    PaperDoll(Option<&'a [pose::LocalDelta]>),
}

impl Output<'_> {
    /// A different pose still needs composition to reject invalid transforms.
    pub(super) fn compose(
        &self,
        state: &ActorRigState,
        local: &[pose::LocalDelta],
        spare: &mut Vec<BoneTransform>,
    ) -> Result<Vec<BoneTransform>, EvalError> {
        if let Self::PaperDoll(Some(menu)) = self
            && menu.len() == local.len()
            && menu.iter().zip(local).all(|(a, b)| a.same_bits(*b))
        {
            return Ok(Vec::new());
        }
        let mut pose = std::mem::take(spare);
        pose.resize(state.posed_bones().len(), BoneTransform::default());
        state
            .compose_into(local, &mut pose)
            .ok_or(EvalError::Invalid)?;
        Ok(pose)
    }
}

#[derive(Debug)]
pub(super) struct UiAnimationState {
    scratch: tick::Scratch,
    controllers: Vec<ControllerState>,
    pub(super) server_animations: Vec<server_animation::Controller>,
    clip_clocks: clock::ClipClocks,
    pub(super) variables: MolangVariables,
    initialized: bool,
    replay: Option<replay::Replay>,
    pub(super) render: Vec<RenderTextureLayer>,
    pub(super) visibility: RenderVisibility,
    pub(super) skin_layers: Vec<SkinRenderLayer>,
    pub(super) held_item_scale: Option<f32>,
}

impl UiAnimationState {
    /// Lends the HUD's script state to the shared evaluator, preserving the world state.
    fn swap_with(&mut self, state: &mut ActorRigState) {
        std::mem::swap(&mut self.scratch, &mut state.scratch);
        std::mem::swap(&mut self.controllers, &mut state.controllers);
        std::mem::swap(&mut self.server_animations, &mut state.server_animations);
        std::mem::swap(&mut self.clip_clocks, &mut state.clips.clocks);
        std::mem::swap(&mut self.variables, &mut state.variables);
        std::mem::swap(&mut self.initialized, &mut state.initialized);
        std::mem::swap(&mut self.replay, &mut state.replay);
        std::mem::swap(&mut self.visibility, &mut state.visibility);
    }
}

/// Evaluates the UI animation component and retains it independently of world rendering.
/// Vanilla selects that separate component per actor; the HUD forces
/// third person before drawing the same actor in the paper doll.
/// `world` is what the world evaluation of an advancing tick produced, if it succeeded.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    state: &mut ActorRigState,
    world: Option<&MolangVariables>,
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    tick: u64,
    budget: &mut EvalBudget<'_>,
    advance_clocks: bool,
    output: Output<'_>,
) {
    let existing = if context.is_paperdoll {
        state.paper_doll_animation.take()
    } else {
        state.ui_animation.take()
    };
    let original = (!advance_clocks && existing.is_none())
        .then(|| state.replay_at(tick))
        .flatten();
    let replay_context = original.map(|replay| ActorTickContext {
        animation_elapsed_ticks: replay.elapsed,
        ..context.clone()
    });
    let initialize_replay = replay_context.is_some();
    let mut ui = existing.unwrap_or_else(|| UiAnimationState {
        scratch: Default::default(),
        controllers: state.controllers.clone(),
        server_animations: state.server_animations.clone(),
        clip_clocks: original
            .map_or(&state.clips.clocks, |replay| &replay.clocks)
            .clone(),
        variables: world
            .or(original.map(|replay| &replay.variables))
            .unwrap_or(&state.variables)
            .clone(),
        // The initialize script runs once per actor, so the world's run counts for the UI.
        initialized: world.is_some()
            || original.map_or(state.initialized, |replay| replay.initialized),
        replay: None,
        render: Vec::new(),
        visibility: RenderVisibility::default(),
        skin_layers: Vec::new(),
        held_item_scale: None,
    });
    let evaluation_context = replay_context.as_ref().unwrap_or(context);
    if let Some(world) = world {
        ui.variables.import_script_writes(world);
    }
    ui.swap_with(state);
    let mut scratch = std::mem::take(&mut state.scratch);
    let result = evaluate_state(
        assets,
        layout,
        state,
        actor,
        evaluation_context,
        tick,
        budget,
        if advance_clocks || initialize_replay {
            EvaluationPass::Tick
        } else {
            EvaluationPass::Replay
        },
        None,
        output,
        scratch.get(),
    );
    state.scratch = scratch;
    let pose = match result {
        Ok(mut evaluated) => {
            replay::Replay::commit(
                state,
                &mut evaluated,
                evaluation_context,
                tick,
                !advance_clocks,
                true,
            );
            state.initialized = true;
            if let Some(render) = evaluated.render {
                state.scratch.get().render = std::mem::replace(&mut ui.render, render);
            }
            state.visibility = evaluated.visibility;
            ui.skin_layers = evaluated.skin_layers;
            ui.held_item_scale = evaluated.held_item_scale;
            evaluated.pose
        }
        Err(_) => Vec::new(),
    };
    ui.swap_with(state);
    if context.is_paperdoll {
        if !pose.is_empty() {
            ui.scratch.get().pose = pose;
        }
        state.paper_doll_animation = Some(ui);
    } else {
        if let Some(previous) = state.ui_pose.replace(pose) {
            ui.scratch.get().pose = previous;
        }
        state.ui_animation = Some(ui);
    }
}
