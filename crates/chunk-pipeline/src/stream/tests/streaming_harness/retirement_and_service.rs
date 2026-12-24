use super::{super::eviction_neighbours::retire_one_item, *};

/// Batch retirement preserves overlap and snapshots while invalidating removed authority.
#[test]
fn batch_eviction_preserves_overlap_and_snapshot() {
    let mut harness = Harness::for_tests();
    let removed = SubChunkKey::new(0, 0, 4, 0);
    let retained = SubChunkKey::new(0, 1, 4, 0);
    for key in [removed, retained] {
        harness
            .stream
            .authority
            .commit_sub_chunk(key, uniform_sub_chunk(STONE))
            .unwrap();
        harness.stream.sync_resident(key);
    }
    let snapshot = harness
        .stream
        .authority
        .terrain()
        .sub_chunk(removed)
        .unwrap();
    let revision = harness
        .stream
        .authority
        .terrain()
        .collision_revision(retained.chunk());
    harness
        .stream
        .evict_columns(BTreeSet::from([removed.chunk()]));
    assert!(
        harness
            .stream
            .authority
            .terrain()
            .sub_chunk(removed)
            .is_none()
    );
    assert!(
        harness
            .stream
            .authority
            .terrain()
            .collision_revision(removed.chunk())
            .is_none()
    );
    assert_eq!(
        harness
            .stream
            .authority
            .terrain()
            .collision_revision(retained.chunk()),
        revision
    );
    assert!(harness.stream.residency.resident.contains(&retained));
    assert!(harness.stream.mesh.mesh_jobs.pending.contains_key(&removed));
    assert!(
        harness
            .stream
            .mesh
            .mesh_jobs
            .pending
            .contains_key(&retained)
    );
    assert_eq!(snapshot.runtime_id(0, 0, 0, 0), Some(STONE));
}

/// Lending the stream to its between-frames service converges, across a request-mode join and
/// a disjoint teleport, to exactly the meshes frame-only polling presents, never presenting a
/// darker or differently shaped intermediate mesh.
#[test]
fn between_frames_service_converges_to_the_frame_polled_view() {
    let converge = |harness: &mut Harness| {
        for (center, teleport) in [
            (ChunkKey::new(0, 0, 0), false),
            (ChunkKey::new(0, 125, 137), true),
        ] {
            harness.send_view(center, teleport);
            let report = harness.run();
            assert!(harness.idle());
            assert_eq!((report.dark_meshes, report.geometry_meshes), (0, 0));
        }
        harness.presented.clone()
    };
    let frame_polled = converge(&mut Harness::for_tests());
    let mut serviced = Harness::for_tests().with_service();
    assert_eq!(converge(&mut serviced), frame_polled);
    let work = serviced.service_work;
    assert!(
        work.decoded_results > 0 && work.light_results > 0 && work.mesh_results > 0,
        "the service carried decode, light and mesh work: {work:?}"
    );
}

/// A settled view that only the player's own grid keeps, serviced between frames.
fn player_scoped_view() -> Harness {
    let mut harness = Harness::for_tests();
    harness.send_view(ChunkKey::new(0, 0, 0), false);
    // The published scope alone would keep the whole view.
    harness
        .wire
        .push_back(WorldEvent::PublisherUpdate(PublisherUpdateEvent {
            center: [16_000, 80, 16_000],
            radius_blocks: (RADIUS * 16) as u32,
        }));
    harness.run();
    harness.stream.budget.between_frames_service = true;
    harness
}

/// Every resident cell's block light, sky light and direct-sky provenance.
fn settled_light(stream: &WorldStream) -> HashMap<SubChunkKey, Vec<(u8, u8, bool)>> {
    stream
        .residency
        .resident
        .iter()
        .map(|key| {
            let light = stream.lighting.store.light(*key).expect("settled light");
            let direct = stream
                .lighting
                .sections
                .direct_sky(*key)
                .filter(|direct| direct.light_revision == light.generation());
            let cells = (0..4096_u16)
                .map(|cell| {
                    let [x, y, z] = [cell >> 8, cell >> 4 & 15, cell & 15].map(|axis| axis as u8);
                    let level = |channel| light.get(channel, x, y, z).expect("cell in range");
                    (
                        level(LightChannel::Block),
                        level(LightChannel::Sky),
                        direct.is_some_and(|direct| direct.mask.get(x, y, z)),
                    )
                })
                .collect();
            (*key, cells)
        })
        .collect()
}

/// Settles the stream back at the camera, then asserts that rebuilding every surviving section
/// from scratch changes no mesh or light.
fn assert_settles_to_a_full_rebuild(harness: &mut Harness, context: &str) {
    harness.stream.budget.poll_deadline = None;
    harness.stream.budget.between_frames_service = false;
    harness.run();
    let settled = (harness.presented.clone(), settled_light(&harness.stream));
    let keys = harness
        .stream
        .residency
        .resident
        .iter()
        .copied()
        .collect::<Vec<_>>();
    for key in keys {
        harness.stream.mark_light_dirty_exact(key);
    }
    harness.stream.invalidate_meshes(Instant::now());
    harness.run();
    assert!(
        settled == (harness.presented.clone(), settled_light(&harness.stream)),
        "stale mesh or light after {context}"
    );
}

const OUTBOUND: [f32; 3] = [20.0 * 16.0, 81.62, 4.0 * 16.0];

/// Turning back part-way through a retention pass settles on exactly the meshes and light that
/// rebuilding every surviving section from scratch gives.
#[test]
fn turning_back_mid_retention_converges_to_a_full_rebuild() {
    for retired in [1, 9, 30, 64] {
        let mut harness = player_scoped_view();
        let stream = &mut harness.stream;
        let loaded = stream.residency.loaded_columns.len();
        assert!(stream.retain_local(OUTBOUND));
        while stream.residency.loaded_columns.len() > loaded - retired {
            retire_one_item(stream);
        }
        assert!(stream.retention.retention_due);
        assert!(stream.retain_local(harness.camera));
        assert_settles_to_a_full_rebuild(&mut harness, &format!("{retired} columns"));
        assert_eq!(
            harness.stream.residency.loaded_columns.len(),
            loaded - retired
        );
    }
}

/// A restart that keeps many unmarked columns marks at most one per spent allocation and none
/// while the frame reclaims the stream, and loses none when it restarts again part-way.
#[test]
fn restarted_retention_marks_kept_neighbours_within_each_allocation() {
    let pending_columns = |stream: &WorldStream| {
        stream
            .mesh
            .mesh_jobs
            .pending
            .keys()
            .map(|key| key.chunk())
            .collect::<BTreeSet<_>>()
    };
    for restarts_again in [false, true] {
        let mut harness = player_scoped_view();
        let camera = harness.camera;
        let stream = &mut harness.stream;
        assert!(stream.retain_local(OUTBOUND));
        while stream.retention.unmarked_neighbours.len() < RADIUS as usize {
            retire_one_item(stream);
            assert!(stream.retention.retention_due);
        }
        let mut restart = restarts_again;
        let mut unmarked = stream.retention.unmarked_neighbours.clone();
        assert!(unmarked.is_disjoint(&pending_columns(stream)));

        assert!(stream.retain_local(camera));
        let reclaim = Arc::new(AtomicBool::new(true));
        stream.budget.service_yield = Some(Arc::clone(&reclaim));
        retire_one_item(stream);
        assert!(unmarked.is_disjoint(&pending_columns(stream)));
        reclaim.store(false, Ordering::Release);

        while stream.retention.retention_due {
            let left = unmarked.len();
            let items = stream.budget.maintenance_items;
            retire_one_item(stream);
            let pending = pending_columns(stream);
            unmarked.retain(|column| !pending.contains(column));
            assert!(left - unmarked.len() <= 1, "one column per allocation");
            assert!(stream.budget.maintenance_items - items <= 1);
            if unmarked.len() < left {
                assert_eq!(
                    stream.budget.maintenance_items - items,
                    1,
                    "the marking is counted"
                );
            }
            if restart && unmarked.len() == RADIUS as usize / 2 {
                restart = false;
                assert!(stream.retain_local(OUTBOUND));
                retire_one_item(stream);
                assert!(stream.retain_local(camera));
                unmarked.retain(|column| stream.residency.loaded_columns.contains(column));
            }
        }
        assert!(unmarked.is_empty(), "never marked {unmarked:?}");
        stream.budget.service_yield = None;
        assert_settles_to_a_full_rebuild(
            &mut harness,
            &format!("a restart, then another: {restarts_again}"),
        );
    }
}

/// Reports complete initial-load and disjoint-teleport convergence through real stream polling.
#[test]
#[ignore = "offline streaming timing comparison"]
fn mesh_stall_stream_timing() {
    let mut harness = Harness::new(8, 1);
    for (phase, center, teleport) in [
        ("initial", ChunkKey::new(0, 0, 0), false),
        ("teleport", ChunkKey::new(0, 125, 137), true),
    ] {
        harness.send_view(center, teleport);
        let started = Instant::now();
        let report = harness.run();
        println!(
            "mesh_stall_stream {phase} drain_ms={} {report:?}",
            started.elapsed().as_millis()
        );
        assert!(harness.idle(), "{phase} did not drain");
        assert_eq!((report.dark_meshes, report.geometry_meshes), (0, 0));
    }
}

/// Bursty replies overlap repeated lighting waves and a disjoint view replacement.
#[test]
#[ignore = "offline burst and lighting saturation timing"]
fn mesh_stall_burst_timing() {
    let mut harness = Harness::new(48, 4);
    for (phase, center, teleport) in [
        ("initial", ChunkKey::new(0, 0, 0), false),
        ("teleport", ChunkKey::new(0, 125, 137), true),
    ] {
        harness.send_view(center, teleport);
        harness.frame_work_times.clear();
        harness.peak_light_jobs = 0;
        let started = Instant::now();
        let mut waves = 0;
        let mut polls = 0;
        while waves < 3 || !harness.idle() {
            if waves < 3 && polls % 16 == 15 && harness.stream.residency.resident.len() > 1_000 {
                let sources = harness
                    .stream
                    .residency
                    .resident
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>();
                harness.stream.mark_light_changed_sources(sources);
                waves += 1;
            }
            harness.step();
            polls += 1;
            assert!(started.elapsed() < Duration::from_secs(60), "burst stalled");
        }
        assert!(
            harness
                .stream
                .residency
                .resident
                .iter()
                .all(|key| harness.stream.light_is_current(*key))
        );
        harness.frame_work_times.sort_unstable();
        let times = &harness.frame_work_times;
        println!(
            "mesh_stall_burst {phase} drain_ms={} slots={} waves={waves} peak_light={} frame_p99_us={} frame_max_us={}",
            started.elapsed().as_millis(),
            harness.stream.residency.resident.len(),
            harness.peak_light_jobs,
            times[times.len() * 99 / 100].as_micros(),
            times.last().unwrap().as_micros()
        );
        assert!(
            *times.last().unwrap() < BACKLOG_FRAME_LIMIT,
            "{phase} backlog frame exceeded {BACKLOG_FRAME_LIMIT:?}"
        );
        assert!(
            harness.peak_light_jobs
                >= 99.min(
                    initial_light_job_cap()
                        * vanilla_dimension_range(0).unwrap().sub_chunk_count as usize
                )
        );
    }
}
