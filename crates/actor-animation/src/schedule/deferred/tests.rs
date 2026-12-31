use super::*;

type Crowd = HashMap<u64, TestActor>;

/// The random script exposes missed and duplicate commits in both poses and variables.
fn crowd() -> (ActorAnimationStore, Crowd) {
    let assets = crate::test_support::counting_random_assets_for("minecraft:player");
    let mut store = ActorAnimationStore::with_assets(assets);
    let mut actors = HashMap::new();
    for id in 1..=8 {
        let actor = TestActor {
            runtime_id: id,
            unique_id: id as i64,
            kind: ActorKind::Player {
                uuid: [id as u8; 16],
                username: "fixture".into(),
            },
            ..Default::default()
        };
        store.insert(1, 0, &actor);
        actors.insert(id, actor);
    }
    tick(&mut store, &actors);
    (store, actors)
}

/// Use the split-context path that receives the bulk motion revision.
fn tick(store: &mut ActorAnimationStore, actors: &Crowd) {
    store.advance_tick_in_parts(
        actors,
        Some(&super::super::tests::near_view()),
        Some(1),
        true,
        true,
        Some(1),
        |actor| {
            (
                ActorTickContext {
                    is_local: actor.runtime_id == 1,
                    ..Default::default()
                },
                None,
                (),
            )
        },
        |_, context, ()| context,
    );
}

/// Compare visible endpoints and script counters, independently of allocation history.
fn same(left: &ActorAnimationStore, right: &ActorAnimationStore) {
    assert_eq!(left.stats(), right.stats());
    for id in 1..=8 {
        let (a, b) = (left.get(id).unwrap(), right.get(id).unwrap());
        assert_eq!(
            (a.completed_tick, a.previous, a.current),
            (b.completed_tick, b.previous, b.current)
        );
        assert_eq!(a.render, b.render);
    }
}

#[test]
fn completed_crowd_commits_in_tick_order_and_combat_stays_live() {
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap()
        .install(|| {
            let (mut serial, actors) = crowd();
            let (mut worker, _) = crowd();
            worker.schedule.deferred = true;
            for _ in 0..3 {
                for store in [&mut serial, &mut worker] {
                    store.start_swing(2, 6, 6);
                    tick(store, &actors);
                }
                assert_eq!(worker.get(1).unwrap().completed_tick, serial.completed_tick);
                assert_eq!(worker.get(2).unwrap().completed_tick, serial.completed_tick);
                assert!(worker.pending_visuals.0.is_some());
                test_time::eventually("remote tick worker", || worker.pending_visuals.ready());
                worker.prepare_frame(&actors, None, Some(1), false, |_| Default::default());
                same(&serial, &worker);
            }
        });
}

#[test]
fn unavailable_result_does_not_block_and_clear_cancels_old_dimension() {
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap()
        .install(|| {
            let (mut serial, actors) = crowd();
            let (mut worker, _) = crowd();
            worker.schedule.deferred = true;
            tick(&mut serial, &actors);
            tick(&mut worker, &actors);
            let busy = Arc::clone(&worker.pending_visuals.0.as_ref().unwrap().results);
            worker.publish_visuals(false);
            assert!(worker.pending_visuals.0.is_some());
            worker.publish_visuals(true);
            same(&serial, &worker);
            drop(busy);
            tick(&mut worker, &actors);
            let old = Arc::clone(&worker.pending_visuals.0.as_ref().unwrap().results);
            worker.clear();
            worker.insert(2, 1, &actors[&3]);
            drop(old);
            worker.publish_visuals(true);
            assert!(worker.pending_visuals.0.is_none());
            let fresh = worker.get(3).unwrap();
            assert_eq!(
                (
                    fresh.actor.session_id,
                    fresh.actor.dimension,
                    fresh.completed_tick
                ),
                (2, 1, 0)
            );
        });
}

#[derive(Debug)]
struct Blocks;
impl ActorBlockTags for Blocks {
    fn has_tag(&self, _: [i32; 3], _: &str) -> bool {
        false
    }
}

#[test]
fn live_pack_players_keep_persona_layers_tags_and_view_resets_on_the_worker() {
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap()
        .install(check_live_pack_players);
}

/// Compare the same view transition with immediate and detached publication.
fn check_live_pack_players() {
    let (_, actors) = crowd();
    let mut source = crate::test_support::skin_source(crate::test_support::SKIN_MODEL);
    let skin = Arc::make_mut(&mut source);
    skin.resource_patch =
        r#"{"geometry":{"default":"geometry.skin_cache","animated_32x32":"geometry.skin_cache"}}"#
            .into();
    skin.animations = [render_api::SkinAnimation {
        kind: render_api::SkinAnimationKind::Body32,
        width: 32,
        height: 64,
        frames: 2,
        blinking: false,
        rgba8: vec![255; 32 * 64 * 4].into(),
    }]
    .into();
    let tags: Arc<dyn ActorBlockTags> = Arc::new(Blocks);
    let advance = |store: &mut ActorAnimationStore| {
        store.advance_tick_in_parts(
            &actors,
            Some(&super::super::tests::near_view()),
            Some(1),
            true,
            true,
            Some(1),
            |actor| {
                (
                    ActorTickContext {
                        is_local: actor.runtime_id == 1,
                        skin_geometry: Some(source.clone()),
                        block_tags: Some(Arc::downgrade(&tags)),
                        ..Default::default()
                    },
                    None,
                    (),
                )
            },
            |_, context, ()| context,
        );
    };
    let [serial, mut worker] = [false, true].map(|deferred| {
        let assets = crate::test_support::counting_random_assets_for("minecraft:player");
        let mut store = ActorAnimationStore::with_assets(assets.clone());
        store.set_pack(Some((assets, vec![0])));
        store.request_skin_preparation(&source);
        store.submit_skin_preparation();
        store.finish_skin_fixture_batch();
        for actor in actors.values() {
            store.insert(1, 0, actor);
        }
        advance(&mut store);
        let id = store.runtime_to_lifetime[&2];
        let state = store.rigs.get_mut(&id).unwrap();
        assert!(state.pack && !state.skin.layers.is_empty());
        state.view_context = Some(true);
        store.schedule.deferred = deferred;
        advance(&mut store);
        store
    });
    test_time::eventually("pack actor worker", || worker.pending_visuals.ready());
    let batch = worker.pending_visuals.0.as_ref().unwrap();
    let index = batch
        .owners
        .iter()
        .position(|o| o.lifetime.runtime_id == 2)
        .unwrap();
    let owner = &batch.owners[index];
    assert!(owner.view_changed && owner.context.block_tags.is_some());
    assert!(batch.results.get().unwrap()[index].is_some());
    worker.publish_visuals(false);
    same(&serial, &worker);
    let a = serial.get(2).unwrap();
    let b = worker.get(2).unwrap();
    assert_eq!(a.skin_layers[0].current, b.skin_layers[0].current);
    assert_eq!(b.previous, b.current);
}

#[test]
fn remote_mobs_use_the_worker_and_match_immediate_publication() {
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap()
        .install(|| {
            let actors: Crowd = (1..=8)
                .map(|runtime_id| {
                    (
                        runtime_id,
                        TestActor {
                            runtime_id,
                            unique_id: runtime_id as i64,
                            ..Default::default()
                        },
                    )
                })
                .collect();
            let [serial, mut worker] = [false, true].map(|deferred| {
                let mut store =
                    ActorAnimationStore::with_assets(crate::test_support::counting_random_assets());
                for actor in actors.values() {
                    store.insert(1, 0, actor);
                }
                tick(&mut store, &actors);
                store.schedule.deferred = deferred;
                tick(&mut store, &actors);
                store
            });
            assert!(worker.pending_visuals.0.is_some());
            test_time::eventually("remote mob worker", || worker.pending_visuals.ready());
            worker.publish_visuals(false);
            same(&serial, &worker);
        });
}
