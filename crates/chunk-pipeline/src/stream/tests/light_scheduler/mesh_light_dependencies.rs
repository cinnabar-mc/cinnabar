use super::*;

/// One outstanding neighbour and no capacity for a dispatch-time readiness check.
fn saturated_mesh_stream() -> (WorldStream, SubChunkKey, SubChunkKey) {
    let mut stream = lit_stream(1);
    let center = SubChunkKey::new(1, 0, 5, 0);
    let missing = SubChunkKey::new(1, 1, 5, 0);
    stream
        .authority
        .commit_sub_chunk(center, super::uniform_sub_chunk(2))
        .unwrap();
    install_current_light(&mut stream, center, 0, 0, false);
    stream.enqueue_request(missing.chunk(), missing.y, 1, None);
    stream
        .mesh
        .admitted_mesh_jobs
        .store(meshing::admission::mesh_worker_cap(), Ordering::Release);
    (stream, center, missing)
}

/// Neighbours can finish arriving while every mesh worker is occupied.
#[test]
fn merged_arrival_starts_ready_queue_wait_before_worker_admission() {
    let (mut stream, center, missing) = saturated_mesh_stream();
    let (tx, rx) = std::sync::mpsc::channel();
    stream.observe_mesh_waits(move |dependency, ready, worker| {
        tx.send([dependency, ready, worker]).unwrap();
    });
    let ms = Duration::from_millis;
    let start = Instant::now();
    let revision = stream.mark_dirty_exact(center, start);
    assert!(!stream.mesh.wait_profile.as_ref().unwrap().ready(center));
    assert_eq!(stream.dispatch_mesh_jobs([8.0; 3], 1), 0);

    install_current_light(&mut stream, missing, 0, 0, false);
    stream.complete_requested_sub_chunk(missing, true);
    meshing::MESH_READINESS_CHECKS.with(|checks| checks.set(0));
    stream.mark_inline_changed_sources(
        BTreeSet::from([missing]),
        [],
        &BTreeSet::new(),
        start + ms(7),
    );
    assert_eq!(stream.dispatch_mesh_jobs([8.0; 3], 1), 0);
    assert_eq!(meshing::MESH_READINESS_CHECKS.with(std::cell::Cell::get), 0);
    assert_eq!(stream.mesh.mesh_jobs.pending[&center].revision, revision);
    let profile = stream.mesh.wait_profile.as_mut().unwrap();
    assert!(profile.ready(center));
    profile.dispatch(center, revision, start + ms(20));
    profile.complete(center, revision, ms(23), ms(3));
    assert_eq!(rx.try_recv().unwrap(), [ms(7), ms(13), ms(3)]);
}

/// A settled column may leave only a light completion to wake the waiting mesh.
#[test]
fn last_light_rechecks_missing_terrain_while_mesh_workers_are_full() {
    let (mut stream, center, missing) = saturated_mesh_stream();
    let completion = synthetic_light_completion(
        &mut stream,
        center,
        DirectSkyMask::Uniform(false),
        false,
        false,
        [false; 6],
    );
    stream.observe_mesh_waits(|_, _, _| {});
    stream.mark_dirty_exact(center, Instant::now());
    install_current_light(&mut stream, missing, 0, 0, false);
    stream.complete_requested_sub_chunk(missing, true);
    assert!(!stream.mesh.wait_profile.as_ref().unwrap().ready(center));
    meshing::MESH_READINESS_CHECKS.with(|checks| checks.set(0));
    stream.accept_light_completion(completion);
    assert_eq!(stream.dispatch_mesh_jobs([8.0; 3], 1), 0);
    assert_eq!(meshing::MESH_READINESS_CHECKS.with(std::cell::Cell::get), 0);
    assert!(stream.mesh.wait_profile.as_ref().unwrap().ready(center));
}

/// A completed halo starts ready-queue time even when no worker can take the job.
#[test]
fn mesh_waits_split_before_worker_admission_only_when_enabled() {
    for enabled in [false, true] {
        let mut stream = lit_stream(1);
        let key = SubChunkKey::new(1, 0, 0, 0);
        stream
            .authority
            .commit_sub_chunk(key, super::uniform_sub_chunk(2))
            .unwrap();
        install_current_light(&mut stream, key, 0, 0, false);
        let (tx, rx) = std::sync::mpsc::channel();
        if enabled {
            stream.observe_mesh_waits(move |dependency, ready, worker| {
                tx.send([dependency, ready, worker]).unwrap();
            });
        }
        stream.mark_light_dirty_exact(key).unwrap();
        meshing::MESH_READINESS_CHECKS.with(|checks| checks.set(0));
        stream.mark_dirty_exact(key, Instant::now());
        if let Some(profile) = &stream.mesh.wait_profile {
            assert!(!profile.ready(key));
        }
        stream
            .mesh
            .admitted_mesh_jobs
            .store(meshing::admission::mesh_worker_cap(), Ordering::Release);
        install_current_light(&mut stream, key, 0, 0, false);
        let direct = stream.lighting.sections.sky(key).clone();
        stream.finish_accepted_light_completion(key, 0, &direct, [false; 6], false);
        let probes = meshing::MESH_READINESS_CHECKS.with(std::cell::Cell::get);
        assert_eq!(probes, usize::from(enabled));
        if let Some(profile) = &stream.mesh.wait_profile {
            assert!(profile.ready(key));
        }
        assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 0);
        stream.mesh.admitted_mesh_jobs.store(0, Ordering::Release);
        assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 1);
        let completion = stream
            .mesh
            .mesh_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let total = completion.queue_wait;
        let dispatch = completion.dispatch_wait;
        stream.accept_mesh_completion(completion);
        if enabled {
            let [dependency, ready, worker] = rx.try_recv().unwrap();
            assert_eq!(worker, dispatch);
            assert_eq!(dependency + ready + worker, total);
        } else {
            assert!(stream.mesh.wait_profile.is_none());
            assert!(rx.try_recv().is_err());
        }
    }
}

#[test]
fn mesh_light_halo_samples_center_face_edge_corner_and_absent_fallback() {
    let mut stream = stream();
    let center = SubChunkKey::new(0, 4, 5, 6);
    install_current_light(&mut stream, center, 1, 2, false);
    install_current_light(&mut stream, SubChunkKey::new(0, 5, 5, 6), 3, 4, false);
    install_current_light(&mut stream, SubChunkKey::new(0, 5, 6, 6), 5, 6, false);
    install_current_light(&mut stream, SubChunkKey::new(0, 3, 4, 5), 7, 8, true);

    let halo = stream.mesh_light_halo(center).expect("current fixed halo");
    assert_eq!(halo.sample_channels([0, 0, 0]), [1, 2]);
    assert_eq!(halo.sample_channels([16, 0, 0]), [3, 4]);
    assert_eq!(halo.sample_channels([16, 16, 0]), [5, 6]);
    assert_eq!(halo.sample_channels([-1, -1, -1]), [7, 8]);
    assert_eq!(halo.sample_channels([0, 0, 16]), [0, 15]);
    assert_eq!(halo.sample_channels([32, 0, 0]), [0, 0]);
    assert_eq!(halo.occupied_slot_count(), 4);
}

#[test]
fn mesh_dispatch_waits_for_every_known_light_halo_slot() {
    let mut stream = stream();
    let center = SubChunkKey::new(0, 0, -4, 0);
    let decoded = DecodedLevelChunk::decode(
        center.y,
        1,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );
    stream
        .authority
        .commit_level_chunk(center.chunk(), decoded)
        .unwrap();
    install_current_light(&mut stream, center, 0, 0, false);
    let face = SubChunkKey::new(0, 1, -4, 0);
    let edge = SubChunkKey::new(0, 1, -3, 0);
    let corner = SubChunkKey::new(0, 1, -3, 1);
    for key in [face, edge, corner] {
        install_current_light(&mut stream, key, 0, 0, false);
    }
    let mesh_revision = stream.mark_dirty_exact(center, Instant::now());
    stream.mark_light_dirty_exact(corner);

    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 0);
    assert_eq!(
        stream.mesh.mesh_jobs.pending[&center].revision,
        mesh_revision
    );
    assert!(!stream.mesh.mesh_jobs.in_flight.contains_key(&center));

    install_current_light(&mut stream, corner, 0, 0, false);
    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 1);
    assert_eq!(
        stream.mesh.mesh_jobs.in_flight[&center].revision,
        mesh_revision
    );
}

#[test]
fn mid_flight_light_halo_load_rejects_preload_mesh_completion() {
    let mut stream = stream();
    let center = SubChunkKey::new(0, 0, -4, 0);
    let newly_loaded_corner = SubChunkKey::new(0, 1, -3, 1);
    let decoded = DecodedLevelChunk::decode(
        center.y,
        1,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );
    stream
        .authority
        .commit_level_chunk(center.chunk(), decoded)
        .unwrap();
    install_current_light(&mut stream, center, 0, 0, false);
    let revision = stream.mark_dirty_exact(center, Instant::now());
    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 1);
    let completion = stream
        .mesh
        .mesh_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("preload mesh worker completion");

    install_current_light(&mut stream, newly_loaded_corner, 3, 4, true);
    stream.accept_mesh_completion(completion);

    assert_eq!(stream.stats().stale_mesh_jobs, 1);
    assert!(stream.take_mesh_changes().is_empty());
    assert_eq!(stream.mesh.mesh_jobs.pending[&center].revision, revision);
}

#[test]
fn light_change_invalidation_only_dirties_renderable_dependents_once() {
    let mut stream = lit_stream(0);
    let source = SubChunkKey::new(0, 4, 5, 6);
    stream
        .authority
        .commit_sub_chunk(source, super::uniform_sub_chunk(1))
        .unwrap();
    stream.residency.resident.insert(source);
    let known_air = SubChunkKey::new(0, 5, 5, 6);
    stream.record_known_air(known_air);
    let first = Instant::now();

    stream.mark_light_mesh_dependents(source, first);
    stream.mark_light_mesh_dependents(source, first + Duration::from_millis(1));

    assert_eq!(
        stream
            .mesh
            .mesh_jobs
            .pending
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([source])
    );
    assert!(!stream.mesh.mesh_jobs.pending.contains_key(&known_air));
    assert!(
        stream
            .mesh
            .mesh_jobs
            .pending
            .values()
            .all(|pending| pending.since == first)
    );
}

#[test]
fn changed_light_faces_scope_mesh_invalidation_to_sampling_dependents() {
    let mut stream = lit_stream(0);
    let source = SubChunkKey::new(0, 4, 5, 6);
    let east = SubChunkKey::new(0, 5, 5, 6);
    let up = SubChunkKey::new(0, 4, 6, 6);
    let east_up = SubChunkKey::new(0, 5, 6, 6);
    let west = SubChunkKey::new(0, 3, 5, 6);
    for key in [source, east, up, east_up, west] {
        stream
            .authority
            .commit_sub_chunk(key, super::uniform_sub_chunk(1))
            .unwrap();
        stream.residency.resident.insert(key);
    }

    stream.mark_changed_light_mesh_dependents(
        source,
        [false, true, false, true, false, false],
        Instant::now(),
        false,
    );
    let revisions = stream
        .mesh
        .mesh_jobs
        .pending
        .iter()
        .map(|(&key, pending)| (key, pending.revision))
        .collect::<BTreeMap<_, _>>();
    stream.mark_changed_light_mesh_dependents(
        source,
        [false, true, false, true, false, false],
        Instant::now(),
        false,
    );

    assert_eq!(
        stream
            .mesh
            .mesh_jobs
            .pending
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([source, east, up, east_up])
    );
    assert_eq!(
        stream
            .mesh
            .mesh_jobs
            .pending
            .iter()
            .map(|(&key, pending)| (key, pending.revision))
            .collect::<BTreeMap<_, _>>(),
        revisions,
        "a queued mesh observes the latest light when it is prepared and must not be revised again"
    );
}

#[test]
fn mesh_dispatch_waits_for_current_light() {
    let mut stream = stream();
    let key = SubChunkKey::new(0, 0, -4, 0);
    let decoded = DecodedLevelChunk::decode(
        key.y,
        1,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );
    stream
        .authority
        .commit_level_chunk(key.chunk(), decoded)
        .unwrap();
    stream.residency.resident.insert(key);
    stream.mark_changed(key, Instant::now());

    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 0);
    assert!(!stream.mesh.mesh_jobs.in_flight.contains_key(&key));

    complete_one_light(&mut stream, [0.0; 3]);
    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 1);
    assert_eq!(
        stream
            .mesh
            .mesh_jobs
            .in_flight
            .get(&key)
            .map(|job| job.revision),
        stream.mesh.revisions.dirty(key).map(|dirty| dirty.revision)
    );
}

#[test]
fn dirty_or_stale_boundary_light_is_untrusted() {
    let mut stream = lit_stream(0);
    let boundary = SubChunkKey::new(0, -1, 0, 0);
    stream
        .authority
        .commit_sub_chunk(boundary, super::uniform_sub_chunk(1))
        .unwrap();
    stream.residency.resident.insert(boundary);
    stream.mark_changed(boundary, Instant::now());
    complete_one_light(&mut stream, [-8.0, 8.0, 8.0]);
    let target = SubChunkKey::new(0, 0, 0, 0);
    stream.record_known_air(target);
    stream.mark_changed(target, Instant::now());
    complete_one_light(&mut stream, [-8.0, 8.0, 8.0]);
    let sample = BlockPos::new(-1, 0, 0);
    assert_eq!(
        stream
            .light_prior_snapshot(target)
            .boundary_light(0, sample, LightChannel::Block),
        BoundaryLightSample::trusted(15, false).unwrap()
    );

    stream.mark_light_dirty_exact(boundary);
    assert_eq!(
        stream
            .light_prior_snapshot(target)
            .boundary_light(0, sample, LightChannel::Block),
        BoundaryLightSample::untrusted()
    );
    stream.lighting.revisions.entries.remove(&boundary);
    stream.lighting.jobs.pending.remove(&boundary);
    stream.mark_light_changed_sources([boundary]);
    assert_eq!(
        stream
            .light_prior_snapshot(target)
            .boundary_light(0, sample, LightChannel::Block),
        BoundaryLightSample::untrusted()
    );
}

#[test]
fn changed_light_levels_dirty_a_renderable_mesh_generation() {
    let mut stream = lit_stream(0);
    let emitter = SubChunkKey::new(0, -1, 0, 0);
    stream
        .authority
        .commit_sub_chunk(emitter, super::uniform_sub_chunk(1))
        .unwrap();
    stream.residency.resident.insert(emitter);
    stream.mark_changed(emitter, Instant::now());
    complete_one_light(&mut stream, [-8.0, 8.0, 8.0]);

    let target = SubChunkKey::new(0, 0, 0, 0);
    stream
        .authority
        .commit_sub_chunk(target, super::uniform_sub_chunk(3))
        .unwrap();
    stream.residency.resident.insert(target);
    stream.mark_changed(target, Instant::now());
    assert_eq!(stream.dispatch_light_jobs([8.0, 8.0, 8.0], 1), 1);
    stream.mesh.mesh_jobs.pending.clear();
    stream.mesh.revisions.entries.clear();
    let previous_light = Arc::clone(stream.lighting.store.light(target).unwrap());
    stream.stats.accepted_light_jobs = 0;
    stream.stats.noop_light_jobs = 0;
    stream.stats.value_changed_light_jobs = 0;
    stream.stats.provenance_only_light_jobs = 0;
    stream.stats.light_mesh_invalidations = 0;

    let completion = stream
        .lighting
        .rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    stream.accept_light_completion(completion);

    assert_eq!(
        stream
            .lighting
            .store
            .light(target)
            .unwrap()
            .get(LightChannel::Block, 0, 0, 0),
        Some(14)
    );
    assert!(!Arc::ptr_eq(
        stream.lighting.store.light(target).unwrap(),
        &previous_light
    ));
    assert!(stream.mesh.mesh_jobs.pending.contains_key(&target));
    assert!(stream.mesh.revisions.dirty(target).is_some());
    assert_eq!(
        target
            .mesh_neighbourhood_dependents()
            .filter(|dependent| stream.mesh.mesh_jobs.pending.contains_key(dependent))
            .count(),
        2
    );
    assert!(stream.mesh.mesh_jobs.pending.contains_key(&emitter));
    assert_eq!(stream.stats().accepted_light_jobs, 1);
    assert_eq!(stream.stats().noop_light_jobs, 0);
    assert_eq!(stream.stats().value_changed_light_jobs, 1);
    assert_eq!(stream.stats().provenance_only_light_jobs, 0);
    assert_eq!(stream.stats().light_mesh_invalidations, 1);
}

#[test]
fn changed_light_face_requeues_exact_resident_neighbour() {
    let mut stream = lit_stream(0);
    let source = SubChunkKey::new(0, 0, 0, 0);
    let neighbour = SubChunkKey::new(0, 1, 0, 0);
    stream.record_known_air(neighbour);
    stream.mark_changed(neighbour, Instant::now());
    stream.lighting.revisions.entries.remove(&neighbour);
    stream.lighting.jobs.pending.remove(&neighbour);
    stream
        .authority
        .commit_sub_chunk(source, super::uniform_sub_chunk(1))
        .unwrap();
    stream.residency.resident.insert(source);
    stream.mark_changed(source, Instant::now());
    assert_eq!(stream.dispatch_light_jobs([8.0, 8.0, 8.0], 1), 1);
    stream.lighting.revisions.entries.remove(&neighbour);
    stream.lighting.jobs.pending.remove(&neighbour);

    let completion = stream
        .lighting
        .rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    stream.accept_light_completion(completion);

    assert!(stream.lighting.jobs.pending.contains_key(&neighbour));
    assert!(
        !stream
            .lighting
            .jobs
            .pending
            .contains_key(&SubChunkKey::new(0, 1, 1, 0))
    );
}

#[test]
fn light_snapshots_and_invalidation_exclude_diagonals() {
    let mut stream = lit_stream(0);
    let center = SubChunkKey::new(0, 0, 0, 0);
    let face = SubChunkKey::new(0, 1, 0, 0);
    let diagonal = SubChunkKey::new(0, 1, 1, 0);
    stream.record_known_air(center);
    stream.record_known_air(face);
    stream.record_known_air(diagonal);
    stream.mark_changed(center, Instant::now());
    stream.lighting.jobs.pending.clear();
    stream.lighting.revisions.entries.clear();

    let snapshot = stream.light_block_snapshot(center);
    assert_eq!(snapshot.blocks.iter().count(), 2);
    assert!(snapshot.blocks.contains_key(&center));
    assert!(snapshot.blocks.contains_key(&face));
    assert!(!snapshot.blocks.contains_key(&diagonal));

    stream.mark_light_changed_sources([center]);
    assert!(stream.lighting.jobs.pending.contains_key(&center));
    assert!(!stream.lighting.jobs.pending.contains_key(&diagonal));
}

/// Repeated light invalidations must not reclassify each pending mesh's halo.
#[test]
fn profiling_light_fanout_does_not_rescan_pending_halos() {
    let mut stream = lit_stream(1);
    let center = SubChunkKey::new(1, 0, 0, 0);
    stream.observe_mesh_waits(|_, _, _| {});
    for key in center.mesh_neighbourhood_dependents() {
        stream
            .authority
            .commit_sub_chunk(key, super::uniform_sub_chunk(2))
            .unwrap();
        install_current_light(&mut stream, key, 0, 0, false);
    }
    for key in center.mesh_neighbourhood_dependents() {
        stream.mark_dirty_exact(key, Instant::now());
    }
    let other = SubChunkKey::new(1, 1, 1, 1);
    stream.mark_light_dirty_exact(other).unwrap();
    meshing::MESH_READINESS_CHECKS.with(|checks| checks.set(0));
    for level in 1..=8 {
        let mut completion = synthetic_light_completion(
            &mut stream,
            center,
            DirectSkyMask::Uniform(false),
            true,
            false,
            [true; 6],
        );
        completion.result.as_mut().unwrap().replacement =
            SubChunkLight::uniform(level, 0, completion.identity.revision).unwrap();
        stream.accept_light_completion(completion);
    }
    assert_eq!(stream.stats().value_changed_light_jobs, 8);
    assert_eq!(meshing::MESH_READINESS_CHECKS.with(std::cell::Cell::get), 0);
    assert!(!stream.mesh.wait_profile.as_ref().unwrap().ready(center));
    let completion = synthetic_light_completion(
        &mut stream,
        other,
        DirectSkyMask::Uniform(false),
        false,
        false,
        [false; 6],
    );
    stream.accept_light_completion(completion);
    assert!(stream.mesh.wait_profile.as_ref().unwrap().ready(center));
}

#[test]
fn light_batch_unions_overlapping_heights_and_preserves_urgency() {
    let mut stream = lit_stream(0);
    let mut batch = dirty::LightFanout::default();
    let upper = SubChunkKey::new(0, 4, 1, 6);
    let lower = SubChunkKey { y: 0, ..upper };
    for key in [upper, lower] {
        stream
            .authority
            .commit_sub_chunk(key, super::uniform_sub_chunk(1))
            .unwrap();
        stream.residency.resident.insert(key);
    }
    batch.add(
        &mut stream,
        upper,
        dirty::synthetic_face_mask([true; 6]),
        false,
    );
    batch.add(&mut stream, lower, 1 << 13, true);
    assert!(stream.mesh.mesh_jobs.pending.is_empty());
    batch.flush(&mut stream, Instant::now(), true);
    assert_eq!(stream.mesh.mesh_jobs.pending.len(), 2);
    assert!(stream.mesh.mesh_jobs.pending[&lower].urgent);
    assert!(!stream.mesh.mesh_jobs.pending[&upper].urgent);
}

/// A settled but unchanged light batch offers each deferred mesh in first-arrival order.
#[test]
fn overlapping_light_notifications_preserve_source_order() {
    let mut stream = lit_stream(1);
    let view = stream.scheduler_view([8.0; 3]);
    stream
        .mesh
        .mesh_jobs
        .refresh
        .refresh(view, &mut stream.mesh.mesh_jobs.lanes, None, |_, _| true);
    let mut batch = dirty::LightFanout::default();
    let mut expected = Vec::new();
    let mut seen = BTreeSet::new();
    let now = Instant::now();
    for y in [1, 0, -2] {
        let source = SubChunkKey::new(1, 0, y, 0);
        batch.add(&mut stream, source, 0, false);
        for target in source.mesh_neighbourhood_dependents() {
            if seen.insert(target) {
                stream.mark_dirty_exact(target, now);
                expected.push(target);
            }
        }
    }
    let _ = stream.mesh.mesh_jobs.refresh.take_woken();
    batch.flush(&mut stream, now, true);
    assert_eq!(stream.mesh.mesh_jobs.refresh.take_woken(), expected);
}
