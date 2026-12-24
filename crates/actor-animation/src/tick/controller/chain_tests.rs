use super::*;
use assets::{
    CompiledMolangExpression, EntityAnimationController, EntityAssetKind, EntityAssetSource,
    EntityAssetSymbol, EntityControllerState, EntityControllerTransition,
    EntityRigControllerBinding, MolangOp, MolangSymbol, MolangSymbolKind,
};

/// Controllers that cycle between two states whose transitions always hold.
const CYCLING: u32 = 20;

/// `CYCLING` controllers whose second state counts its entries, and a last one that only moves on
/// to a state that sets a flag.
fn fixture() -> assets::CompiledEntityAssets {
    let mut compiled = test_support::counting_random_compiled("minecraft:test");
    let added = CYCLING + 1;
    let mut sources = compiled.sources.into_vec();
    sources.insert(
        0,
        EntityAssetSource {
            path: "animation_controllers/cycle.json".into(),
            source_bytes: 1,
            source_sha256: [1; 32],
        },
    );
    compiled.sources = sources.into();
    let mut symbols = compiled.symbols.into_vec();
    for symbol in &mut symbols {
        symbol.source_index += 1;
    }
    symbols.splice(
        3..3,
        (0..added).map(|index| EntityAssetSymbol {
            mount_equipment: assets::entity::mount::MountEquipment::Unresolved,
            kind: EntityAssetKind::AnimationController,
            identifier: format!("controller.animation.cycle{index:02}").into(),
            source_index: 0,
            dependencies: Box::new([]),
        }),
    );
    compiled.symbols = symbols.into();
    for geometry in &mut compiled.geometries {
        geometry.source_index += 1;
    }
    for clip in &mut compiled.animation_clips {
        clip.source += 1;
    }
    for candidate in &mut compiled.render.candidates {
        candidate.source += 1;
    }
    compiled.rig_bindings[0].pre_animation = None;
    compiled.render.layers[0].color = None;
    compiled.animation_keyframes[0].expressions = [None; 3];
    *compiled.rig_bindings[0].render_controller.as_mut().unwrap() += added;
    compiled.molang_symbols = [
        (MolangSymbolKind::Name, "default"),
        (MolangSymbolKind::Name, "reset"),
        (MolangSymbolKind::Variable, "variable.entries"),
        (MolangSymbolKind::Variable, "variable.moved"),
    ]
    .map(|(kind, identifier)| MolangSymbol {
        kind,
        identifier: identifier.into(),
    })
    .into();
    let one = || MolangOp::Push(test_support::scalar(1.0));
    let programs = [
        vec![one()],
        vec![
            MolangOp::LoadVariable(2),
            one(),
            MolangOp::Add,
            MolangOp::StoreVariable(2),
            one(),
        ],
        vec![one(), MolangOp::StoreVariable(3), one()],
    ];
    let mut ops = Vec::new();
    compiled.molang_expressions = programs
        .into_iter()
        .map(|program| {
            let expression = CompiledMolangExpression {
                first_op: ops.len() as u32,
                op_count: program.len() as u16,
                max_stack: assets::molang_program_stack(&program).unwrap(),
            };
            ops.extend(program);
            expression
        })
        .collect();
    compiled.molang_ops = ops.into();
    let state = |name, first_transition, transition_count, on_entry| EntityControllerState {
        name,
        first_transition,
        transition_count,
        on_entry,
        ..Default::default()
    };
    let transition = |target_state| EntityControllerTransition {
        target_state,
        condition: 0,
    };
    let mut states = Vec::new();
    let mut transitions = Vec::new();
    for index in 0..added {
        let cycles = index < CYCLING;
        let first = transitions.len() as u32;
        transitions.push(transition(1));
        states.push(state(0, first, 1, None));
        if cycles {
            transitions.push(transition(0));
        }
        states.push(state(
            1,
            first + 1,
            u16::from(cycles),
            Some(if cycles { 1 } else { 2 }),
        ));
    }
    compiled.controller_states = states.into();
    compiled.controller_transitions = transitions.into();
    compiled.controllers = (0..added)
        .map(|index| EntityAnimationController {
            symbol: 3 + index,
            first_state: 2 * index,
            state_count: 2,
            initial_state: 0,
        })
        .collect();
    compiled.rig_controllers = (0..added)
        .map(|controller| EntityRigControllerBinding {
            name: 0,
            controller,
            weight: None,
            order: 0,
        })
        .collect();
    compiled.rig_geometries[0].controller_count = added as u16;
    compiled
}

#[test]
fn cycling_controllers_run_their_scripts_once_a_tick_without_holding_back_others() {
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(fixture().with_unresolved_admissions()).unwrap(),
    );
    let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
    let mut actor = tests::actor_with_metadata(HashMap::new());
    actor.kind = ActorKind::Entity {
        identifier: "minecraft:test".into(),
    };
    store.insert(1, 0, &actor);
    let actors = HashMap::from([(actor.runtime_id, actor.clone())]);
    for tick in 1..=3 {
        store.advance_tick(&actors, None, None, true, true, |_| {
            ActorTickContext::default()
        });
        let state = &store.rigs[&store.runtime_to_lifetime[&actor.runtime_id]];
        let value = |name| state.variables.get(store.layout.named_slot(&assets, name));
        assert_eq!(value("variable.entries"), Some((tick * CYCLING) as f32));
        assert_eq!(value("variable.moved"), Some(1.0));
    }
}
