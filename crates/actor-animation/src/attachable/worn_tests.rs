//! Attachables worn on the body rather than held.

use super::*;
use crate::test_support::scalar;

#[test]
fn worn_attachables_read_owner_movement_delta_for_glide_wings() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.molang_symbols[1..5].rotate_left(1);
    compiled.molang_symbols[4].identifier = "query.position_delta".into();
    for op in &mut compiled.molang_ops {
        let remap = |index| match index {
            1 => 4,
            2..=4 => index - 1,
            other => other,
        };
        match op {
            MolangOp::LoadQuery(index) => *index = remap(*index),
            MolangOp::CallQuery(call) => call.symbol = remap(call.symbol),
            _ => {}
        }
    }
    let offset = compiled.molang_ops.len() as u32;
    let mut ops = compiled.molang_ops.into_vec();
    ops.extend([
        MolangOp::Push(scalar(1.0)),
        MolangOp::CallQuery(MolangCall {
            symbol: 4,
            arguments: 1,
        }),
    ]);
    compiled.molang_ops = ops.into();
    let mut expressions = compiled.molang_expressions.into_vec();
    compiled.animation_keyframes[0].expressions[1] = Some(expressions.len() as u32);
    expressions.push(CompiledMolangExpression {
        first_op: offset,
        op_count: 2,
        max_stack: 1,
    });
    compiled.molang_expressions = expressions.into();
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut rig = owner_rig();
    rig.animation_variables = ActorAnimationVariables::default().with_input(Some(ActorTickInput {
        position_delta: [0.0, -0.4, 0.0],
        swim_amount: 0.7,
        ..Default::default()
    }));
    let mut runtime = AttachablesRuntime::new(assets);
    let snapshot = runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &rig,
            AttachableAnimationInput {
                worn: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!((snapshot.pose[0].translation_scale[1] + 0.4).abs() < 1e-6);
    runtime
        .evaluate(
            "minecraft:test_item",
            &owner,
            &rig,
            AttachableAnimationInput::default(),
        )
        .unwrap();
    assert_eq!(
        runtime.states.len(),
        2,
        "held and worn controllers retain independent state"
    );
}

#[test]
fn elytra_equipment_hides_and_restores_the_outer_chest_layer() {
    let mut compiled = crate::test_support::compiled_fixture();
    compiled.molang_symbols[7].identifier = "variable.chest_layer_visible".into();
    let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
    let layout = VariableLayout::new(&assets);
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut values = layout.fresh(1);
    let mut context = ActorTickContext::default();
    context.armor[1] = Some(WornArmor {
        item: "minecraft:elytra".into(),
        fact: *assets::facts::ItemFacts::builtin()
            .unwrap()
            .by_identifier("minecraft:elytra")
            .unwrap(),
        dye_rgb: None,
    });
    let refresh = |values: &mut MolangVariables, context: &ActorTickContext| {
        tick::apply_engine_variables(
            &layout.engine,
            values,
            &owner,
            context,
            &ActorTickInput::default(),
            &MotionState::default(),
        );
    };
    refresh(&mut values, &context);
    assert_eq!(values.get(layout.engine.chest_layer_visible), Some(0.0));
    context.armor[1] = None;
    refresh(&mut values, &context);
    assert_eq!(values.get(layout.engine.chest_layer_visible), Some(1.0));
}

/// Worn armour authored as stock armour is: an always playing clip whose offset reads a locator
/// and, here, the trim input. `keyframes` past one make the clip move with time.
fn offset_armour(keyframes: u32) -> Arc<RuntimeEntityAssets> {
    let mut compiled = owner_reference_tests::compiled_fixture(false);
    compiled.rig_animations[0].weight = None;
    let mut symbols = compiled.molang_symbols.into_vec();
    symbols[1].identifier = "query.get_root_locator_offset".into();
    symbols.push(MolangSymbol {
        kind: MolangSymbolKind::Variable,
        identifier: "variable.has_trim".into(),
    });
    compiled.molang_symbols = symbols.into();
    compiled.molang_ops = [
        MolangOp::LoadVariable(4),
        MolangOp::LoadQuery(1),
        MolangOp::Add,
    ]
    .into();
    compiled.molang_expressions[0].op_count = 3;
    let mut frame = compiled.animation_keyframes[0];
    frame.expressions[0] = Some(0);
    compiled.animation_clips[0].length_seconds = scalar(1.0);
    compiled.animation_channels[0].keyframe_count = keyframes;
    compiled.animation_keyframes = (0..keyframes)
        .map(|index| EntityAnimationKeyframe {
            time_seconds: scalar(index as f32),
            ..frame
        })
        .collect();
    Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap())
}

#[test]
fn stock_shaped_armour_evaluates_only_when_an_input_it_reads_changes() {
    let owner = crate::tests::actor_with_metadata(HashMap::new());
    let mut rig = owner_rig();
    let mut draw = |runtime: &mut AttachablesRuntime, trimmed: f32| {
        rig.completed_tick += 1;
        runtime
            .evaluate(
                "minecraft:test_item",
                &owner,
                &rig,
                AttachableAnimationInput {
                    worn: true,
                    frame_alpha: (rig.completed_tick % 4) as f32 * 0.25,
                    delta_seconds: Some(0.01),
                    owner_variables: &[("variable.has_trim", trimmed)],
                    ..Default::default()
                },
            )
            .unwrap()
            .pose[0]
            .translation_scale[0]
    };
    let mut runtime = AttachablesRuntime::new(offset_armour(1));
    let plain = draw(&mut runtime, 0.0);
    for _ in 0..8 {
        assert_eq!(draw(&mut runtime, 0.0), plain);
    }
    assert_eq!(
        runtime.commits, 1,
        "an unchanged piece never reruns its scripts"
    );
    assert_ne!(draw(&mut runtime, 1.0), plain, "a trim reaches the scripts");
    assert_eq!(draw(&mut runtime, 0.0), plain);
    assert_eq!(runtime.commits, 3);

    let mut moving = AttachablesRuntime::new(offset_armour(2));
    for _ in 0..3 {
        draw(&mut moving, 0.0);
    }
    assert_eq!(
        moving.commits, 3,
        "a clip that moves with time keeps its clock"
    );
}
