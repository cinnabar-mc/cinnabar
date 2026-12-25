use super::*;

/// Lists the authored expressions that can affect an actor's rendered layers.
pub(super) fn render_expressions(assets: &RuntimeEntityAssets, binding: usize) -> Vec<u32> {
    let mut expressions = rig_expressions(assets, binding);
    expressions.extend(render_output_expressions(assets, binding));
    expressions
}

/// Lists rig scripts that run before body pose sampling.
pub(super) fn rig_expressions(assets: &RuntimeEntityAssets, binding: usize) -> Vec<u32> {
    let Some(rig) = assets.rig_bindings().get(binding) else {
        return Vec::new();
    };
    let mut expressions = Vec::new();
    expressions.extend(rig.pre_animation);
    expressions.extend(rig.held_item_scale);
    expressions
}

/// Controller and visibility scripts run after body keyframes and before selected geometry sampling.
pub(super) fn render_output_expressions(assets: &RuntimeEntityAssets, binding: usize) -> Vec<u32> {
    assets
        .render_layers(binding)
        .iter()
        .flat_map(|layer| render_layer_expressions(assets, layer).expressions)
        .chain(
            assets
                .rig_bindings()
                .get(binding)
                .and_then(|rig| rig.hide_held_items),
        )
        .collect()
}

/// Separate selection gates preserve dependencies of conditionally executed assignments.
pub(crate) struct RenderExpressions {
    pub expressions: Vec<u32>,
    pub gates: Vec<u32>,
}

/// Layer conditions and choices control which following scripts execute.
pub(crate) fn render_layer_expressions(
    assets: &RuntimeEntityAssets,
    layer: &assets::EntityRenderLayer,
) -> RenderExpressions {
    let data = assets.render_data();
    let mut expressions = Vec::new();
    let mut gates = Vec::new();

    expressions.extend(layer.condition);
    gates.extend(layer.condition);
    let material_expressions: Vec<_> = data
        .material_nodes(layer)
        .filter_map(|node| node.expression())
        .collect();
    expressions.extend(material_expressions.iter().copied());
    gates.extend(material_expressions);
    expressions.extend(layer.light_color_multiplier);
    for channels in [
        layer.color,
        layer.overlay_color,
        layer.hurt_color,
        layer.on_fire_color,
        layer.uv_anim,
    ]
    .into_iter()
    .flatten()
    {
        expressions.extend(channels);
    }
    let first = layer.first_geometry as usize;
    if let Some(choices) = data
        .geometries
        .get(first..first + usize::from(layer.geometry_count))
    {
        expressions.extend(choices.iter().filter_map(|choice| choice.condition));
        gates.extend(choices.iter().filter_map(|choice| choice.condition));
    }
    let first = layer.first_visibility as usize;
    if let Some(rules) = data
        .visibility
        .get(first..first + usize::from(layer.visibility_count))
    {
        expressions.extend(rules.iter().map(|rule| rule.condition));
    }
    let first = layer.first_slot as usize;
    if let Some(slots) = data.slots.get(first..first + usize::from(layer.slot_count)) {
        for slot in slots {
            let first = slot.first_candidate as usize;
            if let Some(choices) = data
                .candidates
                .get(first..first + usize::from(slot.candidate_count))
            {
                expressions.extend(choices.iter().filter_map(|choice| choice.condition));
                gates.extend(choices.iter().filter_map(|choice| choice.condition));
            }
        }
    }
    RenderExpressions { expressions, gates }
}

/// Frame-time queries require fresh rendered-layer evaluation between simulation ticks, as does a
/// hurt colour, which follows the actor's damage state rather than any authored input.
pub(crate) fn needs_frame_sampling(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    binding: usize,
) -> bool {
    assets
        .render_layers(binding)
        .iter()
        .any(|layer| layer.hurt_color.is_some())
        || render_expressions(assets, binding)
            .into_iter()
            .any(|expression| layout.expression_inputs(expression as usize).frame)
}

/// Rendered expressions retain motion endpoints whenever they read interpolated actor inputs.
pub(crate) fn needs_motion_sampling(assets: &RuntimeEntityAssets, binding: usize) -> bool {
    uses_render_query(assets, binding, |symbol| {
        super::rotation::is_query(assets, symbol) || super::rotation::is_walk_query(assets, symbol)
    })
}

/// Finds direct or called query reads among the rig's rendered expressions.
fn uses_render_query(
    assets: &RuntimeEntityAssets,
    binding: usize,
    query: impl Fn(u32) -> bool,
) -> bool {
    render_expressions(assets, binding)
        .into_iter()
        .any(|expression| {
            let Some(expression) = assets.molang_expressions().get(expression as usize) else {
                return false;
            };
            let first = expression.first_op as usize;
            let Some(ops) = assets
                .molang_ops()
                .get(first..first + usize::from(expression.op_count))
            else {
                return false;
            };
            ops.iter().any(|op| {
                let symbol = match op {
                    MolangOp::LoadQuery(symbol) => *symbol,
                    MolangOp::CallQuery(call) => call.symbol,
                    _ => return false,
                };
                query(symbol)
            })
        })
}

/// Collects expressions reachable from a rig's render layers and animation topology.
pub(super) fn pose_expressions(
    assets: &RuntimeEntityAssets,
    rig: usize,
    geometry: usize,
    controllers: &[ControllerState],
    extra_clips: &[usize],
) -> Vec<u32> {
    let mut expressions = render_expressions(assets, rig);
    if let Some(rig) = assets.rig_bindings().get(rig) {
        expressions.extend(rig.initialize);
        expressions.extend(rig.scale_expressions.into_iter().flatten());
    }
    expressions.extend(animation_expressions(
        assets,
        rig,
        geometry,
        controllers,
        extra_clips,
    ));
    expressions.sort_unstable();
    expressions.dedup();
    expressions
}

/// Expressions in clip selection and bone channels, excluding the rig's setup scripts.
pub(super) fn animation_expressions(
    assets: &RuntimeEntityAssets,
    rig: usize,
    geometry: usize,
    controllers: &[ControllerState],
    extra_clips: &[usize],
) -> Vec<u32> {
    let (mut expressions, mut clips) = topology_expressions(assets, geometry, controllers);
    clips.extend(extra_clips.iter().copied());
    let geometries = assets
        .render_layers(rig)
        .iter()
        .flat_map(|layer| {
            let first = layer.first_geometry as usize;
            assets.render_data().geometries[first..first + usize::from(layer.geometry_count)]
                .iter()
                .map(|choice| choice.geometry)
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mapped = clips
        .iter()
        .flat_map(|&clip| {
            let symbol = assets.animation_clips()[clip].symbol;
            geometries
                .iter()
                .filter_map(move |&geometry| assets.clip_for_geometry(symbol, geometry))
        })
        .map(|clip| clip as usize)
        .collect::<Vec<_>>();
    clips.extend(mapped);
    for clip in clips {
        let Some(clip) = assets.animation_clips().get(clip) else {
            continue;
        };
        expressions.extend(clip.anim_time_update);
        let first = clip.first_channel as usize;
        for channel in &assets.animation_channels()[first..first + clip.channel_count as usize] {
            let first = channel.first_keyframe as usize;
            for key in &assets.animation_keyframes()[first..first + channel.keyframe_count as usize]
            {
                expressions.extend(key.expressions.into_iter().flatten());
            }
        }
    }
    expressions.sort_unstable();
    expressions.dedup();
    expressions
}

/// Controller traversal and clocks precede bone channels on one variable stream.
pub(super) fn selection_expressions(
    assets: &RuntimeEntityAssets,
    geometry: usize,
    controllers: &[ControllerState],
) -> Vec<u32> {
    let (mut expressions, clips) = topology_expressions(assets, geometry, controllers);
    expressions.extend(
        clips
            .into_iter()
            .filter_map(|clip| assets.animation_clips()[clip].anim_time_update),
    );
    expressions
}

pub(super) fn topology_expressions(
    assets: &RuntimeEntityAssets,
    geometry: usize,
    controllers: &[ControllerState],
) -> (Vec<u32>, std::collections::BTreeSet<usize>) {
    let mut clips = std::collections::BTreeSet::new();
    let mut expressions = Vec::new();
    if let Some(geometry) = assets.rig_geometries().get(geometry) {
        let first = geometry.first_animation as usize;
        for binding in
            &assets.rig_animations()[first..first + usize::from(geometry.animation_count)]
        {
            expressions.extend(binding.weight);
            clips.insert(binding.clip as usize);
        }
        let first = geometry.first_controller as usize;
        for binding in
            &assets.rig_controllers()[first..first + usize::from(geometry.controller_count)]
        {
            expressions.extend(binding.weight);
        }
    }
    for runtime in controllers {
        let Some(controller) = assets.controllers().get(runtime.controller) else {
            continue;
        };
        let first = controller.first_state as usize;
        for state in &assets.controller_states()[first..first + usize::from(controller.state_count)]
        {
            expressions.extend(state.on_entry);
            expressions.extend(state.on_exit);
            let first = state.first_transition as usize;
            expressions.extend(
                assets.controller_transitions()[first..first + usize::from(state.transition_count)]
                    .iter()
                    .map(|transition| transition.condition),
            );
            let first = state.first_animation as usize;
            for animation in
                &assets.controller_animations()[first..first + usize::from(state.animation_count)]
            {
                expressions.extend(animation.weight);
                if let assets::EntityControllerAnimationTarget::Clip(clip) = animation.target {
                    clips.insert(clip as usize);
                }
            }
        }
    }
    (expressions, clips)
}

/// Inputs that differ from the previous sample whenever the frame fraction does.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Moving {
    /// Unset where the endpoint freezes its clock queries at the tick.
    pub time: bool,
    pub walk: bool,
    pub rotation: bool,
    pub swing: bool,
}

impl Moving {
    /// Whether a script with these reads runs on new inputs every frame.
    fn reaches(self, reads: evaluation::PresentationReads) -> bool {
        (self.time && reads.time)
            || (self.walk && reads.walk)
            || (self.rotation && reads.rotation)
            || (self.swing && reads.swing)
    }
}

/// Runs the rig's setup script. A script that `moving` inputs reach cannot repeat its last
/// result, so it runs without recording its reads and writes for a replay.
pub(super) fn run_setup(
    evaluator: &Evaluator<'_>,
    script: usize,
    moving: Moving,
    variables: &mut MolangVariables,
    budget: &mut EvalBudget<'_>,
) -> Result<(), EvalError> {
    if moving.reaches(evaluator.layout.expression_inputs(script)) {
        variables.without_expression_cache(|variables| {
            evaluator.run(script, variables, 0.0, budget).map(drop)
        })
    } else {
        evaluator.run(script, variables, 0.0, budget).map(drop)
    }
}

/// Replays the frame's shared variable setup before controller selection or pose sampling.
pub(super) fn prepare_variables(
    evaluator: &Evaluator<'_>,
    state: &ActorRigState,
    swing: Option<f32>,
    moving: Moving,
    variables: &mut MolangVariables,
    budget: &mut EvalBudget<'_>,
) -> Result<Option<f32>, EvalError> {
    let engine = &evaluator.layout.engine;
    if let Some(swing) = swing {
        variables.set(engine.attack_time, swing);
    }
    let rig = &evaluator.assets.rig_bindings()[state.rig_binding];
    let held_item_scale = tick::scale::evaluate_held_item(evaluator, rig, variables, budget)?;
    if let Some(script) = rig.pre_animation {
        run_setup(evaluator, script as usize, moving, variables, budget)?;
    }
    apply_spear_variables(evaluator, state, swing, variables);
    tick::set_item_rotation_factor(engine, variables);
    Ok(held_item_scale)
}

/// Applies only the engine's own writes from [`prepare_variables`]: the frame swing and the
/// completed spear pose. Callers must have proven that the skipped setup scripts and the
/// item-rotation copy cannot change anything they read afterwards.
pub(super) fn prepare_engine_variables(
    evaluator: &Evaluator<'_>,
    state: &ActorRigState,
    swing: Option<f32>,
    variables: &mut MolangVariables,
) {
    if let Some(swing) = swing {
        variables.set(evaluator.layout.engine.attack_time, swing);
    }
    apply_spear_variables(evaluator, state, swing, variables);
}

/// Publishes the native spear pose for carriers that read completed spear variables.
fn apply_spear_variables(
    evaluator: &Evaluator<'_>,
    state: &ActorRigState,
    swing: Option<f32>,
    variables: &mut MolangVariables,
) {
    if state.complete_spear_variables {
        evaluator.layout.engine.spear.apply(
            variables,
            evaluator.actor,
            evaluator.context,
            evaluator.input,
            swing.unwrap_or(evaluator.input.attack_time),
        );
    }
}
