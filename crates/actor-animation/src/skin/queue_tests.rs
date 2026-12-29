use super::*;

fn assets() -> Arc<RuntimeEntityAssets> {
    crate::test_support::counting_random_assets()
}

/// Independent wire allocations share contents but never source-pointer identities.
fn sources(count: usize) -> Vec<Arc<SkinGeometrySource>> {
    (0..count)
        .map(|_| crate::test_support::skin_source(crate::test_support::SKIN_MODEL))
        .collect()
}

#[test]
fn cold_queue_admission_is_bounded_and_never_computes_inline() {
    let sources = sources(MAX_SKIN_PREPARATIONS_PER_PASS * 2);
    let mut queue = SkinPreparationQueue::default();
    queue.begin_frame();
    for source in &sources {
        assert!(!queue.request_replacing(source, None));
    }
    assert_eq!(queue.queued.len(), MAX_SKIN_PREPARATIONS_PER_PASS);
    assert_eq!(queue.entries.len(), MAX_SKIN_PREPARATIONS_PER_PASS);
    assert!(queue.entries.values().all(|entry| entry.outcome.is_none()));
}

#[test]
fn worker_content_reuse_shares_geometry_and_mesh_without_an_inline_fallback() {
    let sources = sources(MAX_SKIN_PREPARATIONS_PER_PASS);
    let assets = assets();
    let mut queue = SkinPreparationQueue::default();
    assert!(!queue.is_pending());
    for source in &sources {
        queue.request_replacing(source, None);
    }
    assert!(queue.is_pending());
    queue.submit(&assets);
    assert!(queue.is_pending());
    for source in &sources {
        assert!(queue.get(source).is_none());
    }
    queue.finish_fixture_batch();
    assert!(!queue.is_pending());
    let first = queue.get(&sources[0]).unwrap().0.unwrap();
    for source in &sources {
        assert!(queue.request_replacing(source, None));
        let next = queue.get(source).unwrap().0.unwrap();
        assert!(Arc::ptr_eq(&first.geometry, &next.geometry));
        assert!(Arc::ptr_eq(
            &first.mesh.as_ref().unwrap().vertices,
            &next.mesh.as_ref().unwrap().vertices
        ));
    }
    assert!(queue.queued.is_empty(), "unchanged sources enqueue no work");
}

#[test]
fn old_worker_channels_cannot_complete_a_new_owner_with_the_same_source() {
    let source = sources(1).pop().unwrap();
    let assets = assets();
    let mut old = SkinPreparationQueue::default();
    old.request_replacing(&source, None);
    old.submit(&assets);
    let (_, idle) = mpsc::channel();
    let old_receiver = std::mem::replace(&mut old.receiver, Mutex::new(idle))
        .into_inner()
        .unwrap();
    drop(old);
    let mut next = SkinPreparationQueue::default();
    next.request_replacing(&source, None);
    let _ = old_receiver.recv();
    assert!(next.get(&source).is_none());
    assert_eq!(next.queued.len(), 1);
}

#[test]
fn polygons_too_many_to_tessellate_still_charge_the_mesh_budget() {
    const POLYGONS: usize = 300_000;
    let polys = vec!["[]"; POLYGONS].join(",");
    let model = format!(
        r#"{{"format_version":"1.12.0","minecraft:geometry":[{{
        "description":{{"identifier":"geometry.skin_cache","texture_width":64,"texture_height":64}},
        "bones":[{{"name":"root","pivot":[0,0,0],"poly_mesh":{{"positions":[[0,0,0]],
        "normals":[[0,1,0]],"uvs":[[0,0]],"polys":[{polys}]}}}}]}}]}}"#
    );
    let source = crate::test_support::skin_source(&model);
    let worker = Mutex::new(WorkerCache::default());
    let prepared = WorkerCache::prepare_shared(&worker, &source, &assets())
        .0
        .unwrap();
    assert!(prepared.mesh_bytes() >= POLYGONS * size_of::<[assets::EntityGeometryPolyCorner; 4]>());
}

#[test]
fn equal_sources_charge_one_mesh_allocation_at_the_capacity_boundary() {
    let sources = sources(MAX_SKIN_PREPARATIONS_PER_PASS);
    let assets = assets();
    let worker = Mutex::new(WorkerCache::default());
    let first = WorkerCache::prepare_shared(&worker, &sources[0], &assets)
        .0
        .unwrap();
    let mut queue = SkinPreparationQueue::default();
    queue.mesh_budget = first.mesh_bytes();
    queue.cache = Arc::new(worker);
    for source in &sources {
        queue.request_replacing(source, None);
    }
    queue.submit(&assets);
    queue.finish_fixture_batch();
    for source in &sources {
        assert!(queue.get(source).is_some());
    }
    assert_eq!(queue.mesh_bytes, first.mesh_bytes());
    assert_eq!(queue.allocations.len(), 1);
    queue.begin_frame();
    queue.begin_frame();
    queue.begin_frame();
    assert_eq!(queue.mesh_bytes, 0);
    assert!(queue.allocations.is_empty());
}

#[test]
fn equal_replacement_reuses_the_ready_result_after_worker_memo_eviction() {
    let sources = sources(2);
    let assets = assets();
    let mut queue = SkinPreparationQueue::default();
    queue.request_replacing(&sources[0], None);
    queue.submit(&assets);
    queue.finish_fixture_batch();
    let first = queue.get(&sources[0]).unwrap().0.unwrap();
    queue.cache = Arc::default();
    assert!(!queue.request_replacing(&sources[1], Some(&sources[0])));
    assert_eq!(
        queue.entries[&(Arc::as_ptr(&sources[0]) as usize)].in_flight_references,
        1
    );
    queue.submit(&assets);
    queue.finish_fixture_batch();
    let next = queue.get(&sources[1]).unwrap().0.unwrap();
    assert!(Arc::ptr_eq(&first, &next));
    assert!(queue.replaces_unchanged(&sources[1], &sources[0]));
    assert_eq!(
        queue.entries[&(Arc::as_ptr(&sources[0]) as usize)].in_flight_references,
        0
    );
}

#[test]
fn a_full_ready_population_can_admit_a_replacement_without_retiring_its_old_appearance() {
    let sources = sources(crate::MAX_ANIMATED_ACTORS + 1);
    let mut queue = SkinPreparationQueue::default();
    for source in &sources[..crate::MAX_ANIMATED_ACTORS] {
        queue.entries.insert(
            Arc::as_ptr(source) as usize,
            Entry {
                source: Arc::clone(source),
                outcome: Some((None, false, Default::default())),
                seen: 0,
                allocation: None,
                in_flight_references: 0,
                unchanged_from: None,
            },
        );
    }
    let replacement = sources.last().unwrap();
    assert!(!queue.request_replacing(replacement, Some(&sources[0])));
    assert_eq!(queue.queued.len(), 1);
    assert_eq!(queue.entries.len(), crate::MAX_ANIMATED_ACTORS + 1);
    assert_eq!(
        queue.entries[&(Arc::as_ptr(&sources[0]) as usize)].in_flight_references,
        1
    );
}

#[test]
fn mesh_budget_rejection_is_ready_and_never_requeues_unchanged_sources() {
    let source = sources(1).pop().unwrap();
    let assets = assets();
    let mut queue = SkinPreparationQueue::default();
    queue.mesh_budget = 0;
    assert!(!queue.request_replacing(&source, None));
    queue.submit(&assets);
    queue.finish_fixture_batch();
    for _ in 0..4 {
        queue.begin_frame();
        assert!(
            queue.request_replacing(&source, None),
            "budget fallback completes appearance readiness"
        );
        let (prepared, rejected, _) = queue.get(&source).unwrap();
        assert!(prepared.is_none(), "fallback retains no over-budget mesh");
        assert!(rejected);
        assert!(
            queue.queued.is_empty(),
            "unchanged input queues no more preparation"
        );
    }
    assert_eq!(queue.mesh_bytes, 0);
    assert!(queue.allocations.is_empty());
    assert_eq!(queue.entries.len(), 1);
}

#[test]
fn a_running_batch_does_not_hold_back_the_next_pass() {
    let sources = sources(MAX_SKIN_PREPARATIONS_PER_PASS * 2);
    let (first, second) = sources.split_at(MAX_SKIN_PREPARATIONS_PER_PASS);
    let assets = assets();
    let mut queue = SkinPreparationQueue::default();
    for source in first {
        queue.request_replacing(source, None);
    }
    queue.submit(&assets);
    for source in second {
        assert!(!queue.request_replacing(source, None));
    }
    assert_eq!(queue.queued.len(), MAX_SKIN_PREPARATIONS_PER_PASS);
    queue.submit(&assets);
    assert!(
        queue.queued.is_empty(),
        "the second batch starts beside the first"
    );
    queue.finish_fixture_batch();
    for source in &sources {
        assert!(queue.get(source).is_some());
    }
}

#[test]
fn warmed_catalog_model_resolves_later_sources_inline_and_shares_one_model() {
    let source = || {
        Arc::new(SkinGeometrySource {
            resource_patch: r#"{"geometry":{"default":"geometry.item"}}"#.into(),
            geometry_data: "".into(),
            animations: Arc::from([]),
        })
    };
    let (first, second) = (source(), source());
    let assets = assets();
    let mut queue = SkinPreparationQueue::default();
    assert!(
        !queue.request_replacing(&first, None),
        "a cold model waits for the worker"
    );
    queue.submit(&assets);
    queue.finish_fixture_batch();
    assert!(queue.request_replacing(&second, None));
    assert!(queue.queued.is_empty());
    let first = queue.get(&first).unwrap().0.expect("catalog model");
    let second = queue.get(&second).unwrap().0.expect("catalog model");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(queue.allocations.len(), 1);
}

/// Model-free skins share one result per model; a skin's animations must stay its own.
#[test]
fn a_skin_that_replaces_animations_never_lends_them_to_others_on_the_same_model() {
    let skin = |patch: &str| {
        Arc::new(SkinGeometrySource {
            resource_patch: patch.into(),
            geometry_data: "".into(),
            animations: Arc::from([]),
        })
    };
    let zombie = skin(
        r#"{"geometry":{"default":"geometry.item"},"animations":{"move.arms":"animation.item"}}"#,
    );
    let plain = skin(r#"{"geometry":{"default":"geometry.item"}}"#);
    let assets = assets();
    let mut queue = SkinPreparationQueue::default();
    for source in [&zombie, &plain, &zombie] {
        queue.request_replacing(source, None);
        queue.submit(&assets);
        queue.finish_fixture_batch();
    }
    assert_eq!(queue.get(&zombie).unwrap().2.len(), 1);
    assert!(queue.get(&plain).unwrap().2.is_empty());
}

/// A refused source leaves its player undrawn, so a crowd's models are admitted at any total size.
#[test]
fn a_crowd_of_large_models_is_admitted_in_full() {
    // Sources share one atlas, so the crowd names 256 MiB without allocating it.
    let atlas: Arc<[u8]> = vec![0; 1024 * 1024].into();
    let sources: Vec<_> = (0..256)
        .map(|_| {
            Arc::new(SkinGeometrySource {
                resource_patch: "patch".into(),
                geometry_data: "model".into(),
                animations: Arc::from([render_api::SkinAnimation {
                    kind: render_api::SkinAnimationKind::Body128,
                    width: 512,
                    height: 512,
                    rgba8: Arc::clone(&atlas),
                    frames: 4,
                    blinking: false,
                }]),
            })
        })
        .collect();
    let mut queue = SkinPreparationQueue::default();
    for batch in sources.chunks(MAX_SKIN_PREPARATIONS_PER_PASS) {
        for source in batch {
            assert!(!queue.request_replacing(source, None));
        }
        assert_eq!(queue.queued.len(), batch.len());
        queue.queued.clear();
    }
    assert_eq!(queue.entries.len(), sources.len());
}
