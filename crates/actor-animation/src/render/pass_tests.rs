use super::super::*;
use super::visibility_tests::{advance, expression, fixture, mark, store};
use assets::{EntityRenderVisibility, MolangFunction, MolangSymbol, MolangSymbolKind};
use protocol_ids::ActorDataKey;

/// Gives the fixture `layers` layers that each hide its bone through their own copy of `rules`.
fn layered(
    compiled: &mut assets::CompiledEntityAssets,
    layers: u32,
    rules: &[EntityRenderVisibility],
) {
    let mut layer = compiled.render.layers[0];
    layer.condition = None;
    let slot = compiled.render.slots[0];
    let candidate = compiled.render.candidates[0];
    compiled.render.layers = (0..layers)
        .map(|index| {
            let mut layer = layer;
            layer.first_slot = index;
            layer.first_visibility = index * rules.len() as u32;
            layer.visibility_count = rules.len() as u16;
            layer
        })
        .collect();
    compiled.render.slots = (0..layers)
        .map(|index| {
            let mut slot = slot;
            slot.first_candidate = index;
            slot
        })
        .collect();
    compiled.render.candidates = vec![candidate; layers as usize].into();
    compiled.render.visibility = (0..layers).flat_map(|_| rules.to_vec()).collect();
}

/// `count` rules of one condition, of which only the last names the fixture's bone.
fn rules(condition: u32, count: usize) -> Vec<EntityRenderVisibility> {
    (0..count)
        .map(|index| EntityRenderVisibility {
            pattern: if index + 1 == count {
                "rightitem".into()
            } else {
                format!("other{index}").into()
            },
            condition,
            hide_only: false,
        })
        .collect()
}

#[test]
fn layers_of_a_controller_run_each_shared_visibility_condition_once() {
    let mut runs = Vec::new();
    for (layers, count) in [(1, 3), (12, 3), (12, 40)] {
        let mut compiled = fixture(false);
        let gate = expression(
            &mut compiled,
            vec![
                MolangOp::LoadQuery(4),
                MolangOp::Push(crate::test_support::scalar(41.0)),
                MolangOp::GreaterEqual,
            ],
        );
        layered(&mut compiled, layers, &rules(gate, count));
        let (mut store, mut actor) = store(compiled);
        for (value, hidden) in [(40, &[0_u32][..]), (41, &[])] {
            mark(&mut actor, value);
            crate::evaluation::take_expression_work();
            advance(&mut store, &actor, false);
            runs.push(crate::evaluation::take_expression_work()[gate as usize]);
            let render = &store.get(actor.runtime_id).unwrap().render;
            assert_eq!(render.len(), layers as usize);
            assert!(render.iter().all(|layer| *layer.hidden_bones == *hidden));
        }
    }
    assert!(runs[0] > 0);
    assert!(runs.iter().all(|run| *run == runs[0]), "{runs:?}");
}

#[test]
fn a_layer_that_writes_a_variable_reruns_the_conditions_after_it() {
    let mut compiled = fixture(false);
    let mut symbols = compiled.molang_symbols.to_vec();
    let count = symbols.len() as u32;
    symbols.push(MolangSymbol {
        kind: MolangSymbolKind::Variable,
        identifier: "variable.zz_count".into(),
    });
    compiled.molang_symbols = symbols.into();
    let gate = expression(
        &mut compiled,
        vec![
            MolangOp::LoadVariable(count),
            MolangOp::Push(crate::test_support::scalar(8.0)),
            MolangOp::GreaterEqual,
        ],
    );
    let increment = expression(
        &mut compiled,
        vec![
            MolangOp::LoadVariable(count),
            MolangOp::Push(crate::test_support::scalar(1.0)),
            MolangOp::Add,
            MolangOp::StoreVariable(count),
            MolangOp::Push(crate::test_support::scalar(1.0)),
        ],
    );
    layered(&mut compiled, 4, &rules(gate, 20));
    for layer in &mut compiled.render.layers {
        layer.color = Some([increment; 4]);
    }
    let (mut store, actor) = store(compiled);
    advance(&mut store, &actor, false);
    let hidden = store
        .get(actor.runtime_id)
        .unwrap()
        .render
        .iter()
        .map(|layer| layer.hidden_bones.len())
        .collect::<Vec<_>>();
    assert_eq!(hidden, [1, 1, 0, 0]);
}

#[test]
fn a_rig_reserves_what_its_render_controllers_need_with_shared_conditions_counted_once() {
    let mut compiled = fixture(false);
    let mut program = vec![MolangOp::LoadQuery(4)];
    for _ in 0..3_000 {
        program.extend([
            MolangOp::Push(crate::test_support::scalar(0.0)),
            MolangOp::Add,
        ]);
    }
    let gate = expression(&mut compiled, program);
    layered(&mut compiled, 6, &rules(gate, 2));
    let (mut store, mut actor) = store(compiled);
    let budget = crate::state::molang_tick_budget(store.assets.as_ref().unwrap(), 0);
    assert!(budget > 6_001 + MAX_MOLANG_OPS_PER_ACTOR_TICK, "{budget}");
    assert!(
        budget < 2 * 6_001 + MAX_MOLANG_OPS_PER_ACTOR_TICK,
        "{budget}"
    );
    actor.metadata.insert(
        ActorDataKey::MarkVariant.wire_value(),
        ActorMetadataValue::Int(1),
    );
    advance(&mut store, &actor, false);
    let stats = store.stats();
    assert_eq!(stats.actor_budget_exhaustions, 0);
    assert_eq!(store.get(actor.runtime_id).unwrap().render.len(), 6);
}

/// A costly program that leaves `last` as its value.
fn costly(ops: usize, last: impl IntoIterator<Item = MolangOp>) -> Vec<MolangOp> {
    let mut program = vec![MolangOp::Push(crate::test_support::scalar(0.0))];
    for _ in 0..ops / 2 {
        program.extend([
            MolangOp::Push(crate::test_support::scalar(0.0)),
            MolangOp::Add,
        ]);
    }
    program.push(MolangOp::Pop);
    program.extend(last);
    program
}

#[test]
fn a_rig_reserves_every_run_of_a_script_its_render_controllers_repeat() {
    let one = MolangOp::Push(crate::test_support::scalar(1.0));
    let random = [one, one, MolangOp::Call(MolangFunction::Random)];
    let check = |layers, visibility: &[EntityRenderVisibility], color, mut compiled| {
        layered(&mut compiled, layers, visibility);
        for layer in &mut compiled.render.layers {
            layer.color = Some([color; 4]);
        }
        let (mut store, actor) = store(compiled);
        advance(&mut store, &actor, false);
        assert_eq!(store.stats().actor_budget_exhaustions, 0);
        let rig = store.get(actor.runtime_id).unwrap();
        assert!(rig.pose_evaluated);
        assert_eq!(rig.render.len(), layers as usize);
        assert!(rig.render.iter().all(|layer| layer.color == [1.0; 4]));
    };
    // One tint read for all four components.
    let mut compiled = fixture(false);
    let tint = expression(&mut compiled, costly(1_500, [one]));
    check(1, &[], tint, compiled);
    // One condition each layer asks again after a random tint.
    let mut compiled = fixture(false);
    let gate = expression(&mut compiled, costly(1_500, [one]));
    let tint = expression(&mut compiled, random.to_vec());
    check(4, &rules(gate, 1), tint, compiled);
}
