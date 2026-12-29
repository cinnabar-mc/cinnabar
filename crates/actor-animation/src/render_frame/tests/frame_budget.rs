use super::*;

const PLAYERS: u64 = 9;
const LOCAL: u64 = 1;

/// Nine skinned, sword-holding players walk, turn and swing while the camera moves every
/// frame; returns the most frame ops any one player sample used.
fn heaviest_player_sample(assets: &Arc<RuntimeEntityAssets>) -> (usize, ActorAnimationStore) {
    let skin = crate::test_support::skin_source(crate::test_support::SKIN_MODEL);
    let mut actors: HashMap<u64, TestActor> = (1..=PLAYERS)
        .map(|id| {
            let actor = TestActor {
                unique_id: id as i64,
                runtime_id: id,
                kind: ActorKind::Player {
                    uuid: [id as u8; 16],
                    username: format!("p{id}").into(),
                },
                on_ground: Some(true),
                ..Default::default()
            };
            (id, actor)
        })
        .collect();
    let mut store = ActorAnimationStore::with_assets(Arc::clone(assets));
    for id in 1..=PLAYERS {
        store.insert(1, 0, &actors[&id]);
    }
    let mut heaviest = 0;
    for tick in 0..30_u32 {
        for (id, actor) in &mut actors {
            actor.previous_position = actor.position;
            actor.position[0] += 0.2;
            actor.yaw += 7.0 * *id as f32;
            actor.head_yaw = actor.yaw + 20.0;
        }
        if tick % 2 == 0 {
            for id in 2..=PLAYERS {
                store.start_swing(id, 6, 6);
            }
        }
        let progress = (tick % 6) as f32 / 6.0;
        store.sync_local_swing(
            LOCAL,
            LocalSwingProgress {
                bedrock: [progress, ((tick + 1) % 6) as f32 / 6.0],
                java: [progress, progress],
                frame_alpha: None,
            },
        );
        let camera = [tick as f32, tick as f32 * 3.0];
        store.advance_tick(&actors, None, Some(LOCAL), true, tick == 0, |actor| {
            ActorTickContext {
                is_local: actor.runtime_id == LOCAL,
                is_local_player: actor.runtime_id == LOCAL,
                main_hand: Some("minecraft:diamond_sword".into()),
                skin_geometry: Some(Arc::clone(&skin)),
                camera_rotation: camera,
                camera_position: [0.0, 1.6, -4.0],
                ..Default::default()
            }
        });
        for step in 0..4 {
            let frame_camera = [camera[0] + step as f32, camera[1] + 2.0 * step as f32];
            let mut sampler = ActorRenderFrame::new(
                &store,
                &actors,
                frame_camera,
                [0.0, 1.6, -4.0],
                step as f32 / 4.0,
            );
            for id in 1..=PLAYERS {
                let before = sampler.remaining_ops();
                sampler.layers_with_skin(id);
                heaviest = heaviest.max(before - sampler.remaining_ops());
            }
        }
    }
    (heaviest, store)
}

/// Ordinary players never exhaust their frame budget and fall back to the tick pair.
#[test]
fn installed_players_fit_their_frame_budget() {
    let Some(assets) = crate::test_support::installed_entity_assets("player frame budget") else {
        return;
    };
    let (heaviest, store) = heaviest_player_sample(&assets);
    eprintln!("heaviest player frame sample: {heaviest} ops");
    assert_eq!(
        store.frame_fallbacks(),
        0,
        "heaviest sample used {heaviest} ops"
    );
}

/// A rig whose tick evaluation fits the actor budget also fits every frame sample, which
/// replays pre-animation for both endpoints besides its own pass.
#[test]
fn rigs_within_the_tick_budget_never_fall_back_between_ticks() {
    use assets::{CompiledMolangExpression, EntityAnimationProperty, MolangOp, MolangSymbol};
    let scalar = crate::test_support::scalar;
    let mut compiled = crate::test_support::counting_random_compiled("minecraft:player");
    compiled.rig_bindings[0].initialize = None;
    compiled.render.layers[0].color = None;
    compiled.molang_symbols = [
        (assets::MolangSymbolKind::Name, "wield"),
        (assets::MolangSymbolKind::Query, "query.body_y_rotation"),
    ]
    .map(|(kind, identifier)| MolangSymbol {
        kind,
        identifier: identifier.into(),
    })
    .into();
    // Two bounded loops make pre-animation cost about 1,400 ops.
    compiled.molang_ops = vec![
        MolangOp::Push(scalar(1000.0)),
        MolangOp::LoopStart(3),
        MolangOp::LoopNext(2),
        MolangOp::Push(scalar(400.0)),
        MolangOp::LoopStart(6),
        MolangOp::LoopNext(5),
        MolangOp::Push(scalar(0.0)),
        MolangOp::LoadQuery(1),
        MolangOp::Push(scalar(0.0)),
        MolangOp::Push(scalar(0.0)),
    ]
    .into();
    compiled.molang_expressions = [(0, 7, 1), (7, 1, 1), (8, 1, 1), (9, 1, 1)]
        .map(|(first_op, op_count, max_stack)| CompiledMolangExpression {
            first_op,
            op_count,
            max_stack,
        })
        .into();
    compiled.rig_bindings[0].pre_animation = Some(0);
    compiled.animation_channels[0].property = EntityAnimationProperty::Rotation;
    compiled.animation_keyframes[0].expressions = [None, Some(1), None];
    let assets = Arc::new(
        RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap(),
    );
    let mut actor = TestActor {
        kind: ActorKind::Player {
            uuid: [1; 16],
            username: "p".into(),
        },
        ..Default::default()
    };
    let mut store = ActorAnimationStore::with_assets(assets);
    store.insert(1, 0, &actor);
    for _ in 0..3 {
        actor.yaw += 10.0;
        actor.head_yaw = actor.yaw;
        let actors = HashMap::from([(1, actor.clone())]);
        let before = store.stats().evaluated_molang_ops;
        store.advance_tick(&actors, None, None, true, true, |_| {
            ActorTickContext::default()
        });
        let used = store.stats().evaluated_molang_ops - before;
        assert!(
            (1_400..MAX_MOLANG_OPS_PER_ACTOR_TICK as u64).contains(&used),
            "tick used {used} ops"
        );
    }
    let actors = HashMap::from([(1, actor)]);
    let mut frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.5);
    let layers = frame.layers(1).unwrap();
    assert_eq!(store.frame_fallbacks(), 0);
    assert!(
        matches!(layers, Cow::Owned(_)),
        "the frame samples the turn"
    );
}

/// Advances remote players until walking changes both native pose endpoints.
fn walkers(
    assets: Arc<RuntimeEntityAssets>,
    ids: &[u64],
) -> (ActorAnimationStore, HashMap<u64, TestActor>) {
    let mut store = ActorAnimationStore::with_assets(assets);
    store.schedule.world_budget = usize::MAX / 4;
    let mut actors: HashMap<_, _> = ids
        .iter()
        .map(|&id| {
            let actor = TestActor {
                runtime_id: id,
                unique_id: id as i64,
                kind: ActorKind::Player {
                    uuid: (id as u128).to_le_bytes(),
                    username: "walker".into(),
                },
                on_ground: Some(true),
                position: [40.0, 0.0, 0.0],
                ..Default::default()
            };
            store.insert(1, 0, &actor);
            (id, actor)
        })
        .collect();
    for _ in 0..4 {
        for actor in actors.values_mut() {
            actor.previous_position = actor.position;
            actor.position[0] += 0.15;
        }
        store.advance_tick(&actors, None, None, true, false, |_| {
            ActorTickContext::default()
        });
    }
    (store, actors)
}

#[test]
fn installed_armored_sprinter_holds_a_swinging_pose_without_replaying_molang() {
    use protocol_ids::{ActorDataKey, ActorFlag};

    let Some(assets) = crate::test_support::installed_entity_assets("paced player combat") else {
        return;
    };
    let (mut store, mut actors) = walkers(assets, &[1]);
    store.start_swing(1, ACTOR_SWING_TICKS, ACTOR_SWING_TICKS);
    for _ in 0..3 {
        let actor = actors.get_mut(&1).unwrap();
        actor.previous_position = actor.position;
        actor.position[0] += 0.25;
        actor.status.hurt_time = 3;
        actor.status.overlay_alpha = 0.5;
        actor.metadata.insert(
            ActorDataKey::Flags.wire_value(),
            ActorMetadataValue::Flags(1 << ActorFlag::Sprinting.wire_value()),
        );
        store.advance_tick(&actors, None, None, true, false, |_| {
            let mut context = ActorTickContext {
                main_hand: Some("minecraft:diamond_sword".into()),
                ..Default::default()
            };
            context.armor[1] = Some(crate::WornArmor {
                item: "minecraft:diamond_chestplate".into(),
                fact: Default::default(),
                dye_rgb: None,
            });
            context
        });
    }
    let actors = Snapshots(&actors, 1);
    let sample = |index, alpha| {
        let mut frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], alpha);
        frame.set_animation_lod(AnimationLod::at_fps(index, 1, 1_200));
        frame.sample_remote_players(&[1]);
        assert_eq!(frame.animation_work().high, 1);
        frame
    };
    let first = sample(0, 0.1);
    assert!(first.remaining_ops() < MAX_MOLANG_OPS_PER_RENDER_FRAME);
    let held = sample(1, 0.12);
    assert_eq!(held.animation_work().held, 1);
    assert_eq!(held.remaining_ops(), MAX_MOLANG_OPS_PER_RENDER_FRAME);
    assert!(std::ptr::eq(
        &**first.sampled_layers(1).unwrap(),
        &**held.sampled_layers(1).unwrap()
    ));
    assert_eq!(store.frame_fallbacks(), 0);
}

#[test]
fn installed_walking_player_reuses_the_exact_native_pose_without_a_revision() {
    let Some(assets) = crate::test_support::installed_entity_assets("retained player pose") else {
        return;
    };
    let (store, actors) = walkers(assets, &[1]);
    let frame = || ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.5);
    let expected = cache::uncached(|| frame().layers_with_skin(1).unwrap());
    assert!(!expected.render[0].pose.is_empty());
    let first = frame().layers_with_skin(1).unwrap();
    let mut repeated = frame();
    let budget = repeated.remaining_ops();
    let hit = repeated.layers_with_skin(1).unwrap();
    assert!(std::ptr::eq(&*first, &*hit));
    assert_eq!(hit.render, expected.render);
    assert_eq!(repeated.remaining_ops(), budget);
    assert_eq!(store.frame_fallbacks(), 0);
}

#[test]
fn installed_java_players_skip_native_frame_poses() {
    let Some(assets) = crate::test_support::installed_entity_assets("Java player frame work")
    else {
        return;
    };
    let (store, actors) = walkers(assets, &[1]);
    let frame = || ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.5);
    pose::work::take();
    let native = frame().layers_with_skin(1).unwrap();
    assert!(pose::work::take().0 > 0);
    assert!(!native.render[0].pose.is_empty());
    let java = frame().java_layers(1).unwrap();
    assert_eq!(pose::work::take(), (0, 0));
    assert_java_style(&native, &java);
    assert_eq!(store.frame_fallbacks(), 0);
}

#[test]
fn distant_players_reuse_animation_layers_between_frames() {
    let Some(assets) = crate::test_support::installed_entity_assets("remote animation reuse")
    else {
        return;
    };
    let ids = (1..=128).collect::<Vec<u64>>();
    let (store, actors) = walkers(assets, &ids);
    for state in store.rigs.values() {
        assert!(!state.render_frame.as_ref().unwrap().samples_camera_poses());
    }
    let actors = Snapshots(&actors, 1);
    let sample = |alpha, yaw, reuse| {
        let mut frame = ActorRenderFrame::new(&store, &actors, [0.0, yaw], [0.0; 3], alpha);
        let before = frame.remaining_ops();
        if reuse {
            frame.sample_remote_players(&ids);
        } else {
            frame.sample_ordered(&ids);
        }
        for &id in &ids {
            let layers = frame.layers_with_skin(id).unwrap();
            assert!(!layers.render[0].pose.is_empty());
        }
        before - frame.remaining_ops()
    };
    let series = |reuse| {
        (1..=9)
            .map(|step| sample(step as f32 / 10.0, 0.0, reuse))
            .collect::<Vec<_>>()
    };
    let exact = series(false);
    let held = series(true);
    eprintln!("128 walking players, frame operations: exact {exact:?}, reused {held:?}");
    assert!(exact.iter().all(|ops| *ops > 0));
    assert!(held[0] > 0 && held[4] > 0 && held[8] > 0);
    assert_eq!(held[1..4], [0; 3]);
    assert_eq!(held[5..8], [0; 3]);
    assert_eq!(sample(0.95, 5.0, true), 0);
    assert!(sample(0.95, 5.0, false) > 0);
    for index in 0..2 {
        let mut frame = ActorRenderFrame::new(&store, &actors, [0.0, 10.0], [0.0; 3], 0.95);
        frame.set_animation_lod(AnimationLod::at_fps(index, ids.len(), 60));
        frame.sample_remote_players(&ids);
        assert_eq!(frame.animation_work().low_frequency, ids.len());
        assert_eq!(frame.animation_work().held > 0, index > 0);
    }
    assert_eq!(store.frame_fallbacks(), 0);
}
