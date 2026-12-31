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
                inputs: Inputs::controller(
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
            let layers = cached
                .output
                .take()
                .map(|old| old.layers)
                .unwrap_or_default();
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
                layers,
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

#[test]
fn literal_camera_calls_reuse_the_controller_until_the_argument_result_changes() {
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    compiled.molang_symbols[1].identifier = "query.camera_rotation".into();
    let mut ops = compiled.molang_ops.into_vec();
    ops[11] = MolangOp::Push(crate::test_support::scalar(1.0));
    ops.push(MolangOp::CallQuery(assets::MolangCall {
        symbol: 1,
        arguments: 1,
    }));
    compiled.molang_ops = ops.into();
    compiled.molang_expressions[3].op_count = 2;
    compiled.render.layers[0].color = Some([3; 4]);
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let layout = VariableLayout::new(&assets);
    let actor = TestActor::default();
    let context = ActorTickContext::default();
    let mut cache = RenderCache::default();
    let mut variables = layout.fresh(1);
    let mut draw = |rotation| {
        let read = std::cell::Cell::new(false);
        let evaluator = Evaluator {
            assets: &assets,
            pack: false,
            layout: &layout,
            program: None,
            actor: &actor,
            input: &ActorTickInput::default(),
            context: &context,
            frame: Some(query::FrameInputs {
                camera_rotation: rotation,
                ..query::FrameInputs::from(&context)
            }),
            anim_tick: 0,
            anim_time: None,
            swell_amount: None,
            presentation_alpha: None,
            query_history: None,
            life_tick: 0,
            finished: (false, false),
            state_time: 0.0,
            rest_pivots: None,
            bones: &[],
            bone_names: &[],
            camera_read: Some(&read),
        };
        let mut budget = EvalBudget {
            actor_left: 100,
            world_left: &mut 100,
            work_left: 100,
            used: 0,
            stack: Default::default(),
            static_draw: None,
        };
        let output = cache
            .sample(
                0,
                &evaluator,
                &mut variables,
                RenderRig {
                    binding: 0,
                    geometry: 0,
                    bone_names: &["rightitem".into()],
                    skeletons: &BTreeMap::new(),
                },
                &assets.render_layers(0)[0],
                [1.0; 4],
                &mut Pass::default(),
                &mut budget,
            )
            .unwrap();
        assert!(read.get());
        (output.layers[0].color, budget.used)
    };
    let first = draw([0.0, 0.25]);
    assert!(first.1 > 0);
    assert_eq!(draw([0.75, 0.25]), ([0.25; 4], 0));
    assert_eq!(draw([0.75, 0.5]), ([0.5; 4], first.1));
}
