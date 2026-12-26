use super::*;

#[test]
fn hud_pose_advances_crawling_animation_independently_of_first_person() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/assets/compiled");
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "skipping HUD pose test: missing entity fixture directory {}",
                root.display()
            );
            return;
        }
        Err(error) => panic!("read entity fixture directory {}: {error}", root.display()),
    };
    let Some(path) = entries
        .map(|entry| entry.expect("read entity fixture entry").path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "mcbeent")
        })
    else {
        eprintln!(
            "skipping HUD pose test: missing entity fixture {}/*.mcbeent",
            root.display()
        );
        return;
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "skipping HUD pose test: missing entity fixture {}",
                path.display()
            );
            return;
        }
        Err(error) => panic!("read entity fixture {}: {error}", path.display()),
    };
    let assets = Arc::new(RuntimeEntityAssets::decode(&bytes).unwrap());
    let mut actor = actor_with_metadata(HashMap::from([(
        ActorDataKey::FlagsTwo.wire_value(),
        ActorMetadataValue::FlagsExtended(1 << (ActorFlag::Crawling.wire_value() - u64::BITS)),
    )]));
    actor.kind = ActorKind::Player {
        uuid: [0; 16],
        username: "Offline".into(),
    };
    let mut first = ActorAnimationStore::with_assets(Arc::clone(&assets));
    let mut third = ActorAnimationStore::with_assets(assets);
    first.insert(1, 0, &actor);
    third.insert(1, 0, &actor);
    let mut actors = HashMap::from([(actor.runtime_id, actor)]);
    let mut previous_hud = None;
    for tick in 0..4 {
        // The pinned crawl clip advances from modified_distance_moved, so this
        // fixture must move before comparing successive HUD keyframes.
        actors.get_mut(&1).unwrap().position[0] = tick as f32 * 0.2;
        let local = |is_local_first_person| ActorTickContext {
            is_local: true,
            is_local_player: true,
            is_local_first_person,
            ..Default::default()
        };
        first.advance_tick(&actors, None, Some(1), true, false, |_| local(true));
        third.advance_tick(&actors, None, Some(1), true, false, |_| local(false));
        let hud = first.ui_pose(1).expect("full body pose");
        assert_eq!(hud, third.ui_pose(1).unwrap(), "HUD tick {tick}");
        if let Some(previous) = previous_hud {
            assert_ne!(hud, previous, "the crawling keyframes must advance");
        }
        previous_hud = Some(hud.to_vec());
    }
    let hud = first.ui_pose(1).expect("full body pose");
    assert!(!hud.is_empty());
    assert_eq!(hud, third.ui_pose(1).unwrap());
    assert_ne!(hud, first.get(1).unwrap().current);
}

/// A rig running only these scripts. `query.is_in_ui` is symbol 1, and `variables`, in name order,
/// start at symbol 2.
fn scripted_assets(
    variables: &[&str],
    initialize: Vec<assets::MolangOp>,
    pre_animation: Vec<assets::MolangOp>,
) -> Arc<RuntimeEntityAssets> {
    use assets::{CompiledMolangExpression, MolangSymbol, MolangSymbolKind};
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:test");
    compiled.render.layers[0].color = None;
    compiled.animation_keyframes[0].expressions = [None; 3];
    compiled.molang_symbols = [
        (MolangSymbolKind::Name, "wield"),
        (MolangSymbolKind::Query, "query.is_in_ui"),
    ]
    .into_iter()
    .chain(
        variables
            .iter()
            .map(|&name| (MolangSymbolKind::Variable, name)),
    )
    .map(|(kind, identifier)| MolangSymbol {
        kind,
        identifier: identifier.into(),
    })
    .collect::<Vec<_>>()
    .into();
    let mut ops = Vec::new();
    compiled.molang_expressions = [initialize, pre_animation]
        .map(|program| {
            let expression = CompiledMolangExpression {
                first_op: ops.len() as u32,
                op_count: program.len() as u16,
                max_stack: assets::molang_program_stack(&program).unwrap(),
            };
            ops.extend(program);
            expression
        })
        .into();
    compiled.molang_ops = ops.into();
    compiled.rig_bindings[0].initialize = Some(0);
    compiled.rig_bindings[0].pre_animation = Some(1);
    Arc::new(RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap())
}

/// Runs `check` after each of the local actor's first ticks and again after a view refresh.
fn check_local_ticks(assets: Arc<RuntimeEntityAssets>, check: impl Fn(&ActorAnimationStore, f32)) {
    let mut store = ActorAnimationStore::with_assets(assets);
    let actor = TestActor::default();
    store.insert(1, 0, &actor);
    let actors = HashMap::from([(actor.runtime_id, actor)]);
    let context = |_: &TestActor| ActorTickContext {
        is_local: true,
        is_local_player: true,
        ..Default::default()
    };
    for tick in [1.0, 2.0, 3.0, 4.0] {
        store.advance_tick(&actors, None, Some(1), true, true, context);
        check(&store, tick);
        store.refresh_local_view(&actors, 1, context);
        check(&store, tick);
    }
}

/// The world's and the UI's value of a script variable.
fn world_and_ui(store: &ActorAnimationStore, name: &str) -> [Option<f32>; 2] {
    let slot = store
        .layout
        .named_slot(store.assets.as_ref().unwrap(), name);
    let state = store.rigs.values().next().unwrap();
    let ui = &state.ui_animation.as_ref().unwrap().variables;
    [state.variables.get(slot), ui.get(slot)]
}

/// The UI script starts each tick from the world's writes, and its own initialize never undoes them.
#[test]
fn ui_scripts_read_this_ticks_world_assignments() {
    use assets::MolangOp::*;
    let number = |value| Push(crate::test_support::scalar(value));
    let assets = scripted_assets(
        &[
            "variable.both",
            "variable.own",
            "variable.place",
            "variable.seen",
        ],
        vec![
            number(0.0),
            StoreVariable(3),
            number(0.0),
            StoreVariable(4),
            number(0.0),
        ],
        vec![
            LoadVariable(2),
            number(1.0),
            Add,
            StoreVariable(2),
            LoadQuery(1),
            JumpIfFalse(13),
            LoadVariable(3),
            number(1.0),
            Add,
            StoreVariable(3),
            LoadVariable(4),
            StoreVariable(5),
            Jump(17),
            number(0.0),
            StoreVariable(3),
            number(7.0),
            StoreVariable(4),
            number(0.0),
        ],
    );
    check_local_ticks(assets, |store, tick| {
        let read = |name| world_and_ui(store, name);
        assert_eq!(read("variable.both"), [Some(tick), Some(tick + 1.0)]);
        assert_eq!(read("variable.own"), [Some(0.0), Some(1.0)], "tick {tick}");
        assert_eq!(read("variable.place"), [Some(7.0); 2], "tick {tick}");
        assert_eq!(read("variable.seen")[1], Some(7.0), "tick {tick}");
    });
}

/// A UI script that scales a world position in place must not shrink it again while the player
/// stands still.
#[test]
fn ui_scripts_rescale_an_unchanged_world_assignment_from_its_world_value() {
    use assets::MolangOp::*;
    let number = |value| Push(crate::test_support::scalar(value));
    let assets = scripted_assets(
        &["variable.map_x"],
        vec![number(0.0), StoreVariable(2), number(0.0)],
        vec![
            LoadQuery(1),
            JumpIfFalse(7),
            LoadVariable(2),
            number(16.0),
            Divide,
            StoreVariable(2),
            Jump(9),
            number(100.0),
            StoreVariable(2),
            number(0.0),
        ],
    );
    check_local_ticks(assets, |store, tick| {
        assert_eq!(
            world_and_ui(store, "variable.map_x"),
            [Some(100.0), Some(6.25)],
            "tick {tick}"
        );
    });
}
