use super::*;

/// Ordinary and urgent polls use removal authority when no geometry credit is available.
#[test]
fn polling_removals_does_not_require_geometry_credits() {
    for urgent in [false, true] {
        let mut stream = WorldStream::new(WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        });
        let allowance = super::PublicationAllowance::new(super::PublicationServiceConfig::DEFAULT);
        allowance.begin_frame(1, 0, 0, 1, 1);
        stream.set_publication_allowance(allowance);
        let key = SubChunkKey::new(0, 0, -4, 0);
        stream.mark_dirty_exact_with_priority(key, Instant::now(), urgent);

        if urgent {
            stream.budget.urgent_work_due = true;
            stream.dispatch_urgent_work();
        } else {
            stream.poll([0.0; 3], 0);
        }

        assert!(matches!(
            stream.pop_mesh_change(),
            Some(WorldMeshChange::Remove { key: removed, permit: Some(_), .. }) if removed == key
        ));
    }
}

#[test]
fn mesh_removals_are_not_blocked_by_a_full_worker_window() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let removed = SubChunkKey::new(0, 0, -4, 0);
    stream.mark_dirty_exact(removed, Instant::now());
    for index in 0..super::WORK_RESULT_CAPACITY {
        stream.mesh.mesh_jobs.in_flight.insert(
            SubChunkKey::new(7, index as i32, 0, 0),
            MeshJob::new(index as u64 + 1, false),
        );
    }

    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 0);
    let changes = stream.take_mesh_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key(), removed);
    assert!(matches!(changes[0], super::WorldMeshChange::Remove { .. }));
}

#[test]
fn removal_waits_for_source_authority_and_carries_its_zero_byte_permit() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let allowance = super::PublicationAllowance::new(super::PublicationServiceConfig::DEFAULT);
    allowance.begin_frame(
        1,
        0,
        0,
        0,
        super::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    stream.set_publication_allowance(allowance.clone());
    let removed = SubChunkKey::new(0, 0, -4, 0);
    stream.mark_dirty_exact(removed, Instant::now());

    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 0);
    assert!(stream.take_mesh_changes().is_empty());

    allowance.begin_frame(
        2,
        1,
        0,
        1,
        super::PublicationServiceConfig::DEFAULT.maximum_frame_items,
    );
    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 0);
    let mut changes = stream.take_mesh_changes();
    assert_eq!(changes.len(), 1);
    let super::WorldMeshChange::Remove {
        permit: Some(permit),
        ..
    } = changes.pop().unwrap()
    else {
        panic!("expected one permitted removal")
    };
    assert_eq!(
        permit.stage(),
        Some(super::PublicationPermitStage::MeshReady)
    );
    assert!(permit.retire());
}

#[test]
fn removal_heavy_mesh_work_prioritizes_real_meshes_and_respects_poll_budget() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let real = SubChunkKey::new(0, 100, -4, 0);
    let decoded = DecodedLevelChunk::decode(
        real.y,
        1,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../world/fixtures/uniform_non_air.bin"
        )),
        &RAW_IDS,
    );
    stream
        .authority
        .commit_level_chunk(real.chunk(), decoded)
        .unwrap();
    stream.residency.resident.insert(real);
    let block_generation = 7;
    let light_revision = 11;
    stream
        .lighting
        .sections
        .set_block_generation(real, block_generation);
    stream
        .lighting
        .store
        .insert_resident(real, SubChunkLight::dark(light_revision));
    stream.lighting.sections.record_solve(
        real,
        block_generation,
        StoredDirectSky {
            light_revision,
            mask: Arc::new(DirectSkyMask::Uniform(false)),
        },
    );
    let real_revision = stream.mark_dirty_exact(real, Instant::now());

    let removals = (-4..=4)
        .flat_map(|x| (-4..=4).flat_map(move |y| (-4..=4).map(move |z| (x, y, z))))
        .take(super::MAX_PENDING_MESH_CHANGES)
        .map(|(x, y, z)| SubChunkKey::new(0, x, y, z))
        .collect::<Vec<_>>();
    for key in &removals {
        stream.mark_dirty_exact(*key, Instant::now());
    }

    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 2), 1);
    assert_eq!(
        stream.mesh.mesh_jobs.in_flight[&real].revision,
        real_revision
    );
    assert!(stream.pending_mesh_change_count() <= 2);
    assert_eq!(
        stream
            .mesh
            .mesh_jobs
            .pending
            .keys()
            .filter(|key| removals.contains(key))
            .count(),
        removals
            .len()
            .saturating_sub(stream.pending_mesh_change_count())
    );
}

#[test]
fn final_block_removal_latency_waits_for_exact_applied_acknowledgement() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let key = SubChunkKey::new(0, 0, -4, 0);
    stream
        .authority
        .update_block(
            key,
            BlockUpdate::new(0, 0, 0, 0, 99),
            protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        )
        .unwrap();
    stream
        .authority
        .update_block(
            key,
            BlockUpdate::new(0, 0, 0, 0, protocol_ids::SEQUENTIAL_AIR_NETWORK_ID),
            protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        )
        .unwrap();
    let dirty_since = Instant::now();
    stream.mark_dirty_exact(key, dirty_since);
    let generation = stream.mesh.revisions.dirty(key).unwrap().revision;

    stream.dispatch_mesh_jobs([0.0; 3], 1);

    assert_eq!(stream.stats().max_remesh_latency, std::time::Duration::ZERO);
    assert!(
        stream.mesh.revisions.is_current(key, generation),
        "queued removal must retain its dirty revision until render application"
    );
    let change = stream.pop_mesh_change().unwrap();
    assert_eq!(change.key(), key);
    stream.acknowledge_mesh_upload(
        key,
        generation + 1,
        dirty_since,
        dirty_since + std::time::Duration::from_millis(40),
    );
    assert_eq!(stream.stats().max_remesh_latency, std::time::Duration::ZERO);
    stream.acknowledge_mesh_upload(
        key,
        generation,
        dirty_since,
        dirty_since + std::time::Duration::from_millis(40),
    );
    assert_eq!(
        stream.stats().max_remesh_latency,
        std::time::Duration::from_millis(40)
    );
}

/// Removal acks for evicted sub-chunks must not accumulate applied generations.
#[test]
fn evicted_removal_acks_leave_no_applied_generation_behind() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let now = Instant::now();
    let resident = SubChunkKey::new(0, 0, 0, 0);
    let evicted = SubChunkKey::new(0, 40, 0, 0);
    stream.residency.resident.insert(resident);
    for key in [resident, evicted] {
        let generation = stream.mark_dirty_exact(key, now);
        stream.acknowledge_mesh_upload(key, generation, now, now);
    }
    let applied = stream.mesh.sections.applied_generations();
    assert_eq!(applied.keys().collect::<Vec<_>>(), [&resident]);
    assert!(!stream.mesh.sections.contains(evicted));
}

/// Commits a solid section with registered dependencies and an acknowledged mesh.
fn present_section(stream: &mut WorldStream, key: SubChunkKey) -> u64 {
    stream
        .authority
        .commit_sub_chunk(key, uniform_sub_chunk(2))
        .unwrap();
    stream.sync_resident(key);
    let now = Instant::now();
    let generation = stream.mark_dirty_exact(key, now);
    assert!(stream.register_mesh_dependency_mask(key, generation, MeshDependencyMask::default()));
    stream.acknowledge_mesh_upload(key, generation, now, now);
    assert!(stream.mesh.sections.is_presented(key));
    assert!(stream.mesh_dependency_mask(key).is_some());
    generation
}

/// Eviction drops a section's acknowledged mesh and dependency facts together, whether it
/// empties the whole view or leaves other columns resident.
#[test]
fn eviction_retires_every_publication_fact_of_its_sections() {
    for keeps_other_column in [false, true] {
        let mut stream = light_scheduler::lit_stream(1);
        let evicted = SubChunkKey::new(1, 0, 0, 0);
        let kept = SubChunkKey::new(1, 8, 0, 0);
        present_section(&mut stream, evicted);
        if keeps_other_column {
            present_section(&mut stream, kept);
        }

        stream.evict_column(evicted.chunk());

        assert!(!stream.mesh.sections.contains(evicted));
        assert_eq!(stream.mesh.sections.is_presented(kept), keeps_other_column);
        assert_eq!(
            stream.mesh_dependency_mask(kept).is_some(),
            keeps_other_column
        );
    }
}

/// A section turning to air loses its dependency facts but stays presented until its removal
/// is acknowledged; one never acknowledged keeps no entry.
#[test]
fn air_forgets_dependencies_without_losing_the_acknowledged_mesh() {
    let mut stream = light_scheduler::lit_stream(1);
    let presented = SubChunkKey::new(1, 0, 0, 0);
    let unpublished = SubChunkKey::new(1, 8, 0, 0);
    let generation = present_section(&mut stream, presented);
    stream.residency.resident.insert(unpublished);
    let revision = stream.mark_dirty_exact(unpublished, Instant::now());
    assert!(stream.register_mesh_dependency_mask(
        unpublished,
        revision,
        MeshDependencyMask::default()
    ));

    stream.record_known_air(presented);
    stream.record_known_air(unpublished);

    assert_eq!(stream.mesh_dependency_mask(presented), None);
    assert_eq!(
        stream.mesh.sections.applied_generation(presented),
        Some(generation)
    );
    assert!(!stream.mesh.sections.contains(unpublished));
}

/// Eviction cancels a running job but keeps its record, with its urgency, until the result
/// lands; publishing the removal then leaves nothing behind for the section.
#[test]
fn an_evicted_urgent_job_retires_with_its_result() {
    let mut stream = light_scheduler::lit_stream(1);
    let key = SubChunkKey::new(1, 0, 0, 0);
    stream
        .authority
        .commit_sub_chunk(key, uniform_sub_chunk(2))
        .unwrap();
    light_scheduler::install_current_light(&mut stream, key, 0, 0, false);
    stream.mark_dirty_exact_with_priority(key, Instant::now(), true);
    assert_eq!(stream.dispatch_mesh_jobs([0.0; 3], 1), 1);
    let cancelled = stream.mesh.mesh_jobs.in_flight[&key].cancellation();
    assert!(!cancelled.load(Ordering::Acquire));

    stream.evict_column(key.chunk());

    assert!(cancelled.load(Ordering::Acquire));
    assert!(stream.urgent_mesh_is_in_flight(key));
    assert!(stream.mesh.mesh_jobs.pending[&key].urgent);

    let completion = stream
        .mesh
        .mesh_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    stream.accept_mesh_completion(completion);
    assert!(stream.mesh.mesh_jobs.in_flight.is_empty());

    stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, 1);
    let Some(WorldMeshChange::Remove {
        key: removed,
        generation,
        dirty_since,
        ..
    }) = stream.pop_mesh_change()
    else {
        panic!("the evicted section publishes its removal");
    };
    assert_eq!(removed, key);
    stream.acknowledge_mesh_upload(key, generation, dirty_since, dirty_since);

    assert!(!stream.mesh.sections.contains(key));
    assert!(stream.mesh.air_removals.is_empty());
    assert!(stream.mesh.mesh_jobs.pending.is_empty());
    assert!(stream.mesh.revisions.entries.is_empty());
}

/// Far air queued ahead of the near columns in these tests, as a full view leaves it.
const FAR_AIR_BACKLOG: usize = 26_000;
/// Zero-byte publications one frame admits.
const REMOVALS_PER_FRAME: usize = 256;

/// A stream at the origin whose far columns still wait to publish [`FAR_AIR_BACKLOG`] receipts.
/// Every one of them sorts before the columns the tests add.
fn stream_behind_far_air() -> WorldStream {
    const HEIGHTS: i32 = 20;
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [8.0, 0.0, 8.0],
        world_spawn_position: [0; 3],
        air_network_id: 12_530,
        block_network_ids_are_hashes: false,
    });
    stream.set_far_terrain_enabled(true);
    stream.set_full_detail_radius(Some(2));
    let now = Instant::now();
    for index in 0..FAR_AIR_BACKLOG as i32 {
        let column = index / HEIGHTS;
        let key = SubChunkKey::new(0, column / 60 - 74, index % HEIGHTS, column % 60 - 30);
        stream.record_known_air(key);
        stream.mark_dirty_exact(key, now);
    }
    assert_eq!(stream.mesh.air_removals.len(), FAR_AIR_BACKLOG);
    stream
}

/// Runs frames that publish and acknowledge removals only, until near terrain takes `column`;
/// its geometry uploads at once, so only air receipts can hold it back.
fn frames_until_near_drawn(stream: &mut WorldStream, column: ChunkKey, limit: usize) -> usize {
    for key in stream.sections(column).collect::<Vec<_>>() {
        if stream.mesh_requires_geometry(key)
            && let Some(dirty) = stream.mesh.revisions.dirty(key)
        {
            let (revision, since) = (dirty.revision, dirty.since);
            stream.mesh.mesh_jobs.remove_pending(&key);
            stream.acknowledge_mesh_upload(key, revision, since, since);
        }
    }
    for frame in 0..limit {
        if stream.near_drawn_columns().1.any(|drawn| drawn == column) {
            return frame;
        }
        stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, REMOVALS_PER_FRAME);
        let changes = stream.take_mesh_changes();
        assert!(changes.len() <= REMOVALS_PER_FRAME);
        for change in changes {
            let WorldMeshChange::Remove {
                key,
                generation,
                dirty_since,
                ..
            } = change
            else {
                panic!("zero geometry credit must only publish removals");
            };
            stream.acknowledge_mesh_upload(key, generation, dirty_since, dirty_since);
        }
    }
    limit
}

/// A column arriving beside the camera publishes its air ahead of a whole far view's.
#[test]
fn a_near_column_hands_over_ahead_of_queued_far_air() {
    let mut stream = stream_behind_far_air();
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);

    let frames = frames_until_near_drawn(&mut stream, ChunkKey::new(0, 1, 0), 8);

    assert!(frames <= 2, "near terrain waited {frames} frames");
    assert!(
        stream.mesh.air_removals.len() >= FAR_AIR_BACKLOG - 2 * REMOVALS_PER_FRAME,
        "far air stays queued"
    );
}

/// A row arriving inside a wide radius takes every frame's credit until all of it has published,
/// each column completing before the next farther one starts.
#[test]
fn an_arriving_row_spends_no_credit_on_far_air() {
    let mut stream = stream_behind_far_air();
    stream.set_full_detail_radius(Some(40));
    for x in 0..33 {
        stream
            .submit(x as u64 + 1, inline_block_entity_event(x, 7, Vec::new()))
            .unwrap();
    }
    complete_pending_decode_jobs(&mut stream);
    let mut waiting = stream.mesh.air_removals.len() - FAR_AIR_BACKLOG;
    assert!(waiting > 2 * REMOVALS_PER_FRAME);

    let mut published = Vec::new();
    while waiting > 0 {
        stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, REMOVALS_PER_FRAME);
        let columns: Vec<_> = stream
            .take_mesh_changes()
            .iter()
            .map(|change| change.key().x)
            .filter(|x| *x >= 0)
            .collect();
        assert_eq!(columns.len(), waiting.min(REMOVALS_PER_FRAME));
        waiting -= columns.len();
        published.extend(columns);
    }
    assert!(published.is_sorted(), "columns interleave: {published:?}");
}

/// The closest column's last receipt goes before an adjacent column's, however much nearer in
/// height the adjacent section is.
#[test]
fn a_farther_column_never_overtakes_the_closest_ones_last_receipt() {
    let mut stream = stream_behind_far_air();
    let [last, adjacent] = [SubChunkKey::new(0, 0, 19, 0), SubChunkKey::new(0, 1, 0, 0)];
    for key in [adjacent, last] {
        stream.record_known_air(key);
        stream.mark_dirty_exact(key, Instant::now());
    }

    stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, 2);

    let published: Vec<_> = stream
        .take_mesh_changes()
        .iter()
        .map(WorldMeshChange::key)
        .collect();
    assert_eq!(published, [last, adjacent]);
}

/// A column kept by hysteresis behind the player still wants its near meshes, so an empty far
/// column closer to the camera waits for it.
#[test]
fn a_wanted_column_publishes_before_a_closer_empty_far_one() {
    let mut stream = stream_behind_far_air();
    let (wanted, empty) = (ChunkKey::new(0, 0, 0), ChunkKey::new(0, 7, 0));
    stream
        .submit(1, inline_block_entity_event(wanted.x, 7, Vec::new()))
        .unwrap();
    stream.submit(2, inline_air_event(empty.x)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.retention.local_player_chunk = Some(ChunkKey::new(0, 4, 0));
    stream.reevaluate_full_detail();
    assert!(stream.wants_mesh(wanted));
    assert!(!stream.wants_mesh(empty));
    assert!(stream.near_empty_columns().any(|column| column == empty));

    stream.dispatch_mesh_jobs_with_limits([72.0, 0.0, 8.0], 0, 1);

    let changes = stream.take_mesh_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key().chunk(), wanted);
}

/// Far air a full frame left routed but unpublished waits for a near column that arrives later.
#[test]
fn leftover_far_air_waits_for_a_newly_queued_near_column() {
    let mut stream = stream_behind_far_air();
    let config = super::PublicationServiceConfig::DEFAULT;
    let allowance = super::PublicationAllowance::new(config);
    let begin = |frame| {
        allowance.begin_frame(frame, 0, 0, REMOVALS_PER_FRAME, config.maximum_frame_items);
    };
    begin(1);
    let held: Vec<_> = (0..REMOVALS_PER_FRAME)
        .map(|_| allowance.try_admit_zero_byte().unwrap())
        .collect();
    begin(2);
    stream.set_publication_allowance(allowance.clone());
    stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, REMOVALS_PER_FRAME);
    assert!(stream.take_mesh_changes().is_empty());
    assert!(
        !stream.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
            .ready
            .is_empty(),
        "far air is left over"
    );
    drop(held);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);

    stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, 1);

    let changes = stream.take_mesh_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key().chunk(), ChunkKey::new(0, 1, 0));
}

/// Shrinking the radius drops a column's place among those that still want near meshes, however
/// close to the camera it is.
#[test]
fn a_demoted_column_loses_its_place_to_a_retained_one() {
    let mut stream = stream_behind_far_air();
    stream.set_full_detail_radius(Some(10));
    let (retained, demoted) = (ChunkKey::new(0, 0, 0), ChunkKey::new(0, 9, 0));
    for (sequence, column) in [(1, retained), (2, demoted)] {
        stream
            .submit(sequence, inline_block_entity_event(column.x, 7, Vec::new()))
            .unwrap();
    }
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.wants_mesh(demoted));
    stream.retention.local_player_chunk = Some(ChunkKey::new(0, 3, 0));
    stream.set_full_detail_radius(Some(2));
    assert!(stream.wants_mesh(retained));
    assert!(!stream.wants_mesh(demoted));

    stream.dispatch_mesh_jobs_with_limits([152.0, 0.0, 8.0], 0, 1);

    let changes = stream.take_mesh_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key().chunk(), retained);
}

/// Columns rank by distance from the camera itself, not from the chunk it stands in.
#[test]
fn columns_rank_by_the_cameras_position_inside_its_chunk() {
    let mut stream = stream_behind_far_air();
    let [closer, farther] = [SubChunkKey::new(0, 1, 0, 1), SubChunkKey::new(0, -1, 0, 0)];
    for key in [farther, closer] {
        stream.record_known_air(key);
        stream.mark_dirty_exact(key, Instant::now());
    }

    stream.dispatch_mesh_jobs_with_limits([15.9, 0.0, 8.0], 0, 1);

    let changes = stream.take_mesh_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key(), closer);
}

/// The renderer's order keeps a column's receipts together and far air last, whatever the
/// sections' heights.
#[test]
fn renderer_order_ignores_section_height_and_leaves_far_air_last() {
    let mut stream = stream_behind_far_air();
    let camera = [72.0, 0.0, 8.0];
    stream.retention.local_player_chunk = Some(ChunkKey::new(0, 2, 0));
    stream.reevaluate_full_detail();
    let distance = |x, y| stream.removal_distance_squared(SubChunkKey::new(0, x, y, 0), camera);

    assert_eq!(distance(3, -4), distance(3, 19));
    assert!(distance(3, 19) < distance(1, 0));
    assert!(!stream.wants_mesh(ChunkKey::new(0, 5, 0)));
    assert!(
        distance(1, 19) < distance(5, 0),
        "far air waits though closer"
    );
}

/// Spawn columns publish one at a time too, so the closest is not held up by its own height.
#[test]
fn startup_columns_publish_whole_and_nearest_first() {
    let mut stream = stream_behind_far_air();
    stream.set_startup_priority(true);
    let [last, adjacent] = [SubChunkKey::new(0, 0, 19, 0), SubChunkKey::new(0, 1, 0, 0)];
    for key in [adjacent, last] {
        stream.record_known_air(key);
        stream.mark_dirty_exact(key, Instant::now());
    }

    stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, 1);

    let changes = stream.take_mesh_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key(), last);
}

/// Air still queued from when its column was far moves ahead once the radius reaches it.
#[test]
fn a_promoted_column_brings_its_queued_air_forward() {
    let mut stream = stream_behind_far_air();
    let column = ChunkKey::new(0, 5, 0);
    stream
        .submit(1, inline_block_entity_event(column.x, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(!stream.wants_mesh(column));

    stream.set_full_detail_radius(Some(6));

    let frames = frames_until_near_drawn(&mut stream, column, 8);
    assert!(frames <= 2, "near terrain waited {frames} frames");
}

/// A withdrawal still queued when its column is promoted again returns to the mesh workers
/// without waiting for far air.
#[test]
fn a_repromoted_column_rebuilds_ahead_of_queued_far_air() {
    let mut stream = stream_behind_far_air();
    let column = ChunkKey::new(0, 5, 0);
    stream
        .submit(1, inline_block_entity_event(column.x, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.set_full_detail_radius(Some(6));
    stream.set_full_detail_radius(Some(2));
    assert!(!stream.wants_mesh(column));
    stream.set_full_detail_radius(Some(6));
    let solid = stream
        .sections(column)
        .find(|key| stream.mesh_requires_geometry(*key))
        .unwrap();
    assert!(stream.mesh.air_removals.contains(solid));

    stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, REMOVALS_PER_FRAME);

    assert!(!stream.mesh.air_removals.contains(solid));
    assert!(
        stream.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
            .ready
            .get(&solid)
            .is_some()
    );
}

/// A far column delivered empty hides cached far terrain, so its receipts skip the backlog too,
/// whether its sections arrive in one payload or one by one.
#[test]
fn a_far_column_delivered_empty_publishes_ahead_of_mixed_far_air() {
    let column = ChunkKey::new(0, 9, 0);
    for requested in [false, true] {
        let mut stream = stream_behind_far_air();
        if requested {
            for y in -4..20 {
                let key = SubChunkKey::from_chunk(column, y);
                stream.record_known_air(key);
                stream.mark_dirty_exact(key, Instant::now());
            }
            stream.finish_requested_column(column);
        } else {
            stream.submit(1, inline_air_event(column.x)).unwrap();
            complete_pending_decode_jobs(&mut stream);
        }
        assert!(!stream.wants_mesh(column));
        assert!(stream.near_empty_columns().any(|empty| empty == column));
        let queued = stream.mesh.air_removals.len() - FAR_AIR_BACKLOG;
        assert!(queued > 1);

        stream.dispatch_mesh_jobs_with_limits([8.0, 0.0, 8.0], 0, REMOVALS_PER_FRAME);

        let published = stream
            .take_mesh_changes()
            .iter()
            .filter(|change| change.key().chunk() == column)
            .count();
        assert_eq!(published, queued, "requested: {requested}");
    }
}
