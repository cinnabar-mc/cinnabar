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
