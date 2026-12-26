//! Per-controller samples owned by a completed animation frame.
use super::{pass::Pass, *};
use crate::render_frame::cache::Inputs;

#[derive(Debug)]
struct Layer {
    inputs: Inputs,
    color: [f32; 4],
    /// The damage state that chose between the overlay and hurt colours.
    hurt: bool,
    /// The fire tint that replaced the overlay colour.
    fire: Option<[f32; 4]>,
    output: Option<LayerOutput>,
    camera_read: bool,
}

/// Keeps pure controller results; rebuilding the owning rig discards its immutable layer plans.
#[derive(Debug, Default)]
pub(crate) struct RenderCache {
    layers: Vec<Layer>,
}

impl RenderCache {
    /// Reuses only pure controllers; side-effecting controllers keep their original execution.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sample(
        &mut self,
        index: usize,
        evaluator: &Evaluator<'_>,
        variables: &mut MolangVariables,
        rig: RenderRig<'_>,
        layer: &assets::EntityRenderLayer,
        color: [f32; 4],
        pass: &mut Pass,
        budget: &mut EvalBudget<'_>,
    ) -> Result<&LayerOutput, EvalError> {
        let hurt = evaluator.actor.shows_damage();
        let fire = fire_overlay(evaluator);
        if index == self.layers.len() {
            self.layers.push(Layer {
                inputs: Inputs::new(
                    evaluator.assets,
                    evaluator
                        .assets
                        .render_data()
                        .layer_expressions(layer)
                        .expressions,
                ),
                color,
                hurt,
                fire,
                output: None,
                camera_read: false,
            });
        }
        let cached = &mut self.layers[index];
        let validator = Evaluator {
            camera_read: None,
            ..*evaluator
        };
        let unchanged = cached.inputs.update(&validator, variables, budget)
            && cached.color.map(f32::to_bits) == color.map(f32::to_bits)
            && cached.hurt == hurt
            && cached.fire == fire;
        let reusable = unchanged
            && cached.inputs.pure()
            && crate::render_frame::cache::enabled()
            && cached.output.is_some();
        if !reusable {
            // A failed evaluation cannot make the previous result valid for the new inputs.
            cached.output = None;
            cached.color = color;
            cached.hurt = hurt;
            cached.fire = fire;
            let camera_read = std::cell::Cell::new(false);
            let output = evaluate_layer(
                &Evaluator {
                    camera_read: Some(&camera_read),
                    ..*evaluator
                },
                variables,
                rig,
                layer,
                color,
                pass,
                budget,
            )?;
            cached.camera_read = camera_read.get();
            cached.output = Some(output);
        }
        if cached.camera_read
            && let Some(read) = evaluator.camera_read
        {
            read.set(true);
        }
        Ok(cached.output.as_ref().expect("sampled output is present"))
    }
}
