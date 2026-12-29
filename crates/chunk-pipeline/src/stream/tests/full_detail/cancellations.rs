//! Cancelled restorations must not grant unscheduled arrivals an older membership.

use super::*;

/// Completes a limited disk before servicing later changes between frames.
fn limited_service() -> WorldStream {
    let mut stream = stream();
    stream.set_full_detail_radius(Some(3));
    stream
        .submit(1, inline_block_entity_event(0, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(!stream.has_pending_full_detail());
    assert!(!upload(&mut stream, 0).is_empty());
    stream.mesh.mesh_jobs.pending.clear();
    stream.lighting.jobs.pending.clear();
    stream.budget.between_frames_service = true;
    stream
}

/// Finishes detail maintenance while granting at most one column of work per slice.
fn finish_detail(stream: &mut WorldStream) {
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(false)));
    test_time::eventually("the latest full-detail target", || {
        stream.budget.poll_deadline = Some(Instant::now());
        stream.budget.maintenance_guarantee = true;
        let before = stream.budget.maintenance_items;
        stream.reevaluate_full_detail();
        assert!(
            stream.budget.maintenance_items - before <= 1,
            "maintenance must remain resumable"
        );
        !stream.has_pending_full_detail()
    });
    stream.budget.poll_deadline = None;
    stream.budget.service_yield = None;
}

/// Admits a previously empty disk column after the first restoration was cancelled.
fn cancelled_arrival(repetitions: usize) -> (WorldStream, SubChunkKey) {
    let mut stream = limited_service();
    stream.set_full_detail_radius(None);
    stream.set_full_detail_radius(Some(3));
    stream
        .submit(2, inline_block_entity_event(3, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let column = ChunkKey::new(0, 3, 0);
    let key = stream
        .residency
        .resident
        .column(column)
        .copied()
        .find(|key| stream.authority.terrain().sub_chunk(*key).is_some())
        .expect("the newly resident block section");
    assert!(!meshing(&stream, 3), "arrival waits for promotion");
    assert!(
        !stream.lighting.jobs.pending.contains_key(&key),
        "arrival lighting waits for promotion"
    );
    for _ in 0..repetitions {
        stream.set_full_detail_radius(None);
        stream.set_full_detail_radius(Some(3));
    }
    assert!(stream.has_pending_full_detail());
    (stream, key)
}

/// Every repeated cancellation still refreshes the arrival's actual mesh work.
#[test]
fn repeated_cancellation_schedules_new_resident_meshes() {
    let results: Vec<_> = [1, 2, 4]
        .into_iter()
        .map(|repetitions| {
            let (mut stream, key) = cancelled_arrival(repetitions);
            finish_detail(&mut stream);
            assert!(stream.residency.resident.contains(&key));
            assert!(stream.wants_mesh(key.chunk()));
            (repetitions, meshing(&stream, 3))
        })
        .collect();
    assert!(
        results.iter().all(|(_, queued)| *queued),
        "new resident mesh work: {results:?}"
    );
}

/// Every repeated cancellation still queues a light solve for the new block section.
#[test]
fn repeated_cancellation_schedules_new_resident_lighting() {
    let results: Vec<_> = [1, 2, 4]
        .into_iter()
        .map(|repetitions| {
            let (mut stream, key) = cancelled_arrival(repetitions);
            finish_detail(&mut stream);
            (repetitions, stream.lighting.jobs.pending.contains_key(&key))
        })
        .collect();
    assert!(
        results.iter().all(|(_, queued)| *queued),
        "new resident lighting work: {results:?}"
    );
}

/// Columns that were already published stay live across repeated cancellation.
#[test]
fn repeated_cancellation_preserves_existing_members() {
    let mut stream = limited_service();
    let key = *stream
        .residency
        .resident
        .column(ChunkKey::new(0, 0, 0))
        .next()
        .unwrap();
    let applied = stream.mesh.sections.applied_generation(key);
    assert!(applied.is_some());
    for _ in 0..4 {
        stream.set_full_detail_radius(None);
        stream.set_full_detail_radius(Some(3));
    }
    finish_detail(&mut stream);
    assert!(drawn(&stream, 0));
    assert_eq!(stream.mesh.sections.applied_generation(key), applied);
    assert!(stream.mesh.sections.is_presented(key));
    assert!(
        !meshing(&stream, 0),
        "unchanged membership needs no refresh"
    );
    stream.mark_changed_sources([key], Instant::now());
    assert!(meshing(&stream, 0));
    assert!(stream.lighting.jobs.pending.contains_key(&key));
}

/// Completing unlimited detail retires the old checkpoint before the next limited target.
#[test]
fn repeated_cancellation_allows_a_completed_restoration() {
    let mut stream = limited_service();
    stream.set_full_detail_radius(None);
    stream.set_full_detail_radius(Some(3));
    stream.set_full_detail_radius(None);
    finish_detail(&mut stream);
    assert_eq!(stream.full_detail_radius(), None);
    stream
        .submit(2, inline_block_entity_event(3, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(
        meshing(&stream, 3),
        "unlimited arrivals are scheduled immediately"
    );
    assert!(!upload(&mut stream, 3).is_empty());
    assert!(drawn(&stream, 3));
    stream.mesh.mesh_jobs.pending.clear();
    stream.set_full_detail_radius(Some(1));
    finish_detail(&mut stream);
    assert!(
        stream.wants_mesh(ChunkKey::new(0, 3, 0)),
        "a genuinely restored column stays live in the band"
    );
    assert!(drawn(&stream, 3));
    assert!(
        !meshing(&stream, 3),
        "a completed restoration does not inherit the cancelled checkpoint"
    );
}

/// A new column published during a later restoration still receives intervening edits.
#[test]
fn repeated_cancellation_preserves_a_newly_published_member() {
    let (mut stream, key) = cancelled_arrival(1);
    stream.set_full_detail_radius(None);
    let keys: Vec<_> = stream
        .residency
        .resident
        .column(key.chunk())
        .copied()
        .collect();
    stream.mark_changed_sources(keys, Instant::now());
    assert!(!upload(&mut stream, 3).is_empty());
    assert!(drawn(&stream, 3));
    stream.mesh.mesh_jobs.pending.clear();
    stream.lighting.jobs.pending.clear();
    stream.set_full_detail_radius(Some(3));
    stream.mark_changed_sources([key], Instant::now());
    finish_detail(&mut stream);
    assert!(drawn(&stream, 3), "the published mesh remains covered");
    assert!(
        stream.mesh.mesh_jobs.pending.contains_key(&key),
        "the intervening edit must reach the mesh"
    );
    assert!(
        stream.lighting.jobs.pending.contains_key(&key),
        "the intervening edit must reach lighting"
    );
}

/// Finishing unlimited detail also schedules work deferred by earlier cancellations.
#[test]
fn repeated_cancellation_finishes_pending_restoration_work() {
    let (mut stream, key) = cancelled_arrival(2);
    stream.set_full_detail_radius(None);
    finish_detail(&mut stream);
    assert_eq!(stream.full_detail_radius(), None);
    assert!(
        stream.mesh.mesh_jobs.pending.contains_key(&key),
        "completed restoration must schedule the deferred mesh"
    );
    assert!(
        stream.lighting.jobs.pending.contains_key(&key),
        "completed restoration must schedule deferred lighting"
    );
}

/// Terrain meshed before the air around it rejoins the graph must not be hidden meanwhile.
#[test]
fn nothing_is_hidden_while_a_changed_limit_is_applied() {
    let mut stream = limited_service();
    let far = SubChunkKey::new(0, 9, 0, 0);
    let sealed = SubChunkKey::new(0, 0, -9, 0);
    for x in 0..=9 {
        stream.record_known_air(SubChunkKey::new(0, x, 1, 0));
    }
    let camera = SubChunkKey::new(0, 0, 1, 0);
    let visible = |stream: &WorldStream| {
        let mut visible = crate::CaveVisibleSet::default();
        assert!(stream.update_cave_visible_sub_chunks(
            camera,
            &mut crate::CaveVisibilityRebuild::synchronous(),
            &mut crate::CaveVisibilityScratch::default(),
            &mut crate::CaveVisibleSet::default(),
            &mut visible,
        ));
        visible
    };
    stream.set_connectivity(sealed, Some(::meshing::FaceConnectivity::none()));
    assert!(!visible(&stream).contains(&sealed));

    stream.set_full_detail_radius(None);
    let generation = stream.connectivity_generation();
    stream.set_connectivity(far, Some(::meshing::FaceConnectivity::none()));
    assert!(!stream.has_sub_chunk_connectivity(SubChunkKey::new(0, 9, 1, 0)));
    assert!(visible(&stream).contains(&far));

    finish_detail(&mut stream);
    assert_ne!(stream.connectivity_generation(), generation);
    let settled = visible(&stream);
    assert!(settled.contains(&far) && !settled.contains(&sealed));
}

/// Evicting a retained member after the scan passed its neighbour still releases that border.
#[test]
fn evicting_a_checkpoint_member_releases_its_border() {
    let mut stream = limited_service();
    for x in (0..=4).chain([6]) {
        stream.record_known_air(SubChunkKey::new(0, x, 1, 0));
    }
    let border = SubChunkKey::new(0, 4, 1, 0);
    stream.set_full_detail_radius(None);
    stream.set_full_detail_radius(Some(1));
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(false)));
    // The scan marks a column it withdraws; nothing is left to visit it again.
    while stream.mesh.revisions.dirty(border).is_none() {
        assert!(stream.has_pending_full_detail());
        stream.budget.poll_deadline = Some(Instant::now());
        stream.budget.maintenance_guarantee = true;
        stream.reevaluate_full_detail();
    }
    assert!(stream.has_sub_chunk_connectivity(border));
    stream.evict_column(ChunkKey::new(0, 3, 0));
    assert!(!stream.has_sub_chunk_connectivity(border));
}

/// Delivers a column of sections holding air only.
fn empty_column_event(x: i32) -> WorldEvent {
    let mut payload = vec![9, 0, (-4_i8) as u8];
    payload.extend(biome_payload(0, 1));
    WorldEvent::LevelChunk(LevelChunkEvent {
        dimension: 0,
        x,
        z: 0,
        mode: LevelChunkMode::Inline { count: 1 },
        payload,
    })
}

/// Every air section the cave graph must cover is in it.
fn assert_near_air_connected(stream: &WorldStream, when: &str) {
    for &key in stream.residency.resident.iter() {
        assert!(
            !stream.wants_connectivity(key.chunk())
                || stream.has_sub_chunk_connectivity(key)
                || stream.terrain_removal_kind(key) != render_api::TerrainRemovalKind::Empty,
            "{key:?} is missing from the cave graph {when}"
        );
    }
}

/// Delivered empty columns count as drawn without ever having been near. A cancelled restoration
/// hands them over, and widening then takes them back; terrain past them must stay reachable.
#[test]
fn terrain_past_empty_columns_stays_visible_after_a_cancelled_restoration() {
    let mut stream = stream();
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(48))
        .unwrap();
    stream.set_full_detail_radius(Some(16));
    for x in 0..=20 {
        stream.submit(x as u64 + 2, empty_column_event(x)).unwrap();
    }
    stream
        .submit(23, inline_block_entity_event(21, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    for x in 0..=21 {
        upload(&mut stream, x);
    }
    assert!(drawn(&stream, 20) && !stream.wants_mesh(ChunkKey::new(0, 20, 0)));

    // The restoration is cancelled before it reaches any column.
    stream.budget.between_frames_service = true;
    stream.set_full_detail_radius(None);
    stream.set_full_detail_radius(Some(16));
    stream.budget.between_frames_service = false;
    stream.reevaluate_full_detail();
    assert!(!stream.has_pending_full_detail());
    assert!(stream.wants_mesh(ChunkKey::new(0, 20, 0)), "handing over");
    stream.set_full_detail_radius(Some(32));

    let ground = SubChunkKey::new(0, 21, -4, 0);
    stream.set_connectivity(ground, Some(::meshing::FaceConnectivity::none()));
    upload(&mut stream, 21);
    let mut visible = crate::CaveVisibleSet::default();
    assert!(stream.update_cave_visible_sub_chunks(
        SubChunkKey::new(0, 0, 0, 0),
        &mut crate::CaveVisibilityRebuild::synchronous(),
        &mut crate::CaveVisibilityScratch::default(),
        &mut crate::CaveVisibleSet::default(),
        &mut visible,
    ));
    assert!(visible.contains(&ground));
}

/// Limits changed, cancelled and applied a few columns at a time, between moves, arrivals,
/// evictions, uploads and finished handovers, never leave near air out of the cave graph. Once
/// a limit has settled, the graph holds no other air either.
#[test]
fn interrupted_limits_keep_near_air_connected() {
    const COLUMNS: u64 = 14;
    let mut seed = 0x51ed_270b_u64;
    let mut next = move |bound: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % bound
    };
    let mut stream = stream();
    let mut sequence = 1;
    stream
        .submit(sequence, WorldEvent::ChunkRadiusUpdated(48))
        .unwrap();
    stream.budget.between_frames_service = true;
    let mut settled = 0;
    for step in 0..4000 {
        let x = next(COLUMNS) as i32;
        match next(10) {
            0 => {
                let radius = [Some(1), Some(3), Some(6), None][next(4) as usize];
                stream.set_full_detail_radius(radius);
            }
            1 => stream.retention.local_player_chunk = Some(ChunkKey::new(0, x, 0)),
            2 | 3 => {
                sequence += 1;
                let event = if next(2) == 0 {
                    empty_column_event(x)
                } else {
                    inline_block_entity_event(x, 7, Vec::new())
                };
                stream.submit(sequence, event).unwrap();
                complete_pending_decode_jobs(&mut stream);
            }
            4 => stream.evict_column(ChunkKey::new(0, x, 0)),
            5 => {
                upload(&mut stream, x);
            }
            6 => {
                stream.dispatch_far_summaries();
                stream.drain_far_summaries(&mut Vec::new());
                for column in stream.far_handoffs().collect::<Vec<_>>() {
                    stream.finish_far_handoff(column);
                }
            }
            _ => {
                stream.budget.service_yield = Some(Arc::new(AtomicBool::new(false)));
                for _ in 0..=next(40) {
                    stream.budget.poll_deadline = Some(Instant::now());
                    stream.budget.maintenance_guarantee = true;
                    stream.reevaluate_full_detail();
                }
                stream.budget.poll_deadline = None;
                stream.budget.service_yield = None;
            }
        }
        // Nothing is hidden while a limit is being applied, whatever the graph still lacks.
        if !stream.full_detail_limit_changing() {
            assert_near_air_connected(&stream, &format!("at step {step}"));
        }
        if !stream.has_pending_full_detail() {
            settled += 1;
            assert_air_connectivity(&stream, step);
        }
    }
    assert!(settled > 100, "settled only {settled} times");
}

/// Runs one maintenance slice with room for a single item, returning the column ages it compared.
fn detail_slice(stream: &mut WorldStream) -> usize {
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(false)));
    stream.budget.poll_deadline = Some(Instant::now());
    stream.budget.maintenance_guarantee = true;
    let items = stream.budget.maintenance_items;
    crate::stream::column_set::take_age_checks();
    stream.reevaluate_full_detail();
    let checks = crate::stream::column_set::take_age_checks();
    assert!(stream.budget.maintenance_items - items <= 1);
    stream.budget.poll_deadline = None;
    stream.budget.service_yield = None;
    checks
}

/// However a twice-interrupted restoration ends, no slice looks at the whole view, not even the
/// one that settles membership, and the graph ends up exact.
#[test]
fn settling_an_interrupted_restoration_is_bounded_per_slice() {
    let (width, depth) = (-60..=60, -20..=20);
    let columns = width.clone().count() * depth.clone().count();
    for last in [None, Some(48)] {
        let mut stream = stream();
        stream.set_full_detail_radius(Some(48));
        for (x, z) in width
            .clone()
            .flat_map(|x| depth.clone().map(move |z| (x, z)))
        {
            stream.record_known_air(SubChunkKey::new(0, x, 0, z));
        }
        stream.budget.between_frames_service = true;
        for radius in [None, Some(48)] {
            stream.set_full_detail_radius(radius);
            for _ in 0..300 {
                detail_slice(&mut stream);
            }
            assert!(stream.has_pending_full_detail());
        }
        // Drawn columns too new for the checkpoint join only when it clears.
        let late = (-40..=40).map(|x| SubChunkKey::new(0, x, 0, 21));
        for key in late.clone() {
            stream.residency.loaded_columns.insert(key.chunk());
            stream.record_known_air(key);
            stream.note_near_drawn(key.chunk());
        }
        stream.set_full_detail_radius(last);
        let (mut peak, mut slices) = (0, 0);
        while stream.has_pending_full_detail() {
            peak = peak.max(detail_slice(&mut stream));
            slices += 1;
            assert!(slices < 10 * columns, "never settles");
        }
        assert!(
            peak * 4 < columns,
            "one slice compared {peak} ages among {columns} columns, ending at {last:?}"
        );
        assert_eq!(stream.full_detail_radius(), last);
        assert_air_connectivity(&stream, slices);
        assert!(
            late.clone()
                .all(|key| stream.has_sub_chunk_connectivity(key))
        );
    }
}
