use super::*;

#[test]
fn render_backpressure_retry_preserves_change_order_for_eventual_delivery() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let first = SubChunkKey::new(0, 1, 2, 3);
    let second = SubChunkKey::new(0, 4, 5, 6);
    stream
        .mesh
        .mesh_changes
        .push(super::WorldMeshChange::Remove {
            key: first,
            generation: 1,
            dirty_since: Instant::now(),
            urgent: false,
            permit: None,
        });
    stream
        .mesh
        .mesh_changes
        .push(super::WorldMeshChange::Remove {
            key: second,
            generation: 2,
            dirty_since: Instant::now(),
            urgent: false,
            permit: None,
        });
    stream.stats.publication_stages.mesh_changes_queued = 2;

    let blocked = stream.pop_mesh_change().unwrap();
    stream.retry_mesh_change_front(blocked).unwrap();

    let stages = stream.stats.publication_stages;
    assert_eq!(stages.mesh_changes_queued, 3);
    assert_eq!(stages.mesh_changes_dequeued, 1);
    assert_eq!(stream.mesh.mesh_changes.len(), 2);
    assert_eq!(
        stages.mesh_changes_queued - stages.mesh_changes_dequeued,
        stream.mesh.mesh_changes.len() as u64,
        "retry must preserve the cumulative queue accounting invariant"
    );

    assert_eq!(stream.pop_mesh_change().unwrap().key(), first);
    assert_eq!(stream.pop_mesh_change().unwrap().key(), second);
    assert!(stream.pop_mesh_change().is_none());
}

#[test]
fn urgent_mesh_change_preempts_queued_bulk_publication() {
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let bulk = SubChunkKey::new(0, 8, 0, 0);
    let urgent = SubChunkKey::new(0, 0, 0, 0);
    stream
        .mesh
        .mesh_changes
        .push(super::WorldMeshChange::Remove {
            key: bulk,
            generation: 1,
            dirty_since: Instant::now(),
            urgent: false,
            permit: None,
        });
    stream.residency.resident.insert(urgent);
    stream.residency.known_air.insert(urgent);
    stream.mark_dirty_exact_with_priority(urgent, Instant::now(), true);

    stream.dispatch_mesh_jobs([0.0; 3], 1);

    assert!(matches!(
        stream.pop_mesh_change(),
        Some(super::WorldMeshChange::Remove {
            key,
            urgent: true,
            ..
        }) if key == urgent
    ));
    assert_eq!(
        stream.pop_mesh_change().map(|change| change.key()),
        Some(bulk)
    );
}

#[test]
fn stale_mesh_revision_is_rejected() {
    let key = SubChunkKey::new(0, -1, 2, 3);
    let mut revisions = RevisionTracker::default();
    let old = revisions.mark_dirty(key, Instant::now());
    let current = revisions.mark_dirty(key, Instant::now());

    assert!(!revisions.is_current(key, old));
    assert!(revisions.is_current(key, current));
}

#[test]
fn mesh_completion_carries_current_palette_native_biome_record() {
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
    let decoded = DecodedLevelChunk::decode(
        -4,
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
    stream.authority.commit_biome_column(
        key.chunk(),
        DecodedBiomeColumn::decode(-4, 1, &[1, 84], &RAW_BIOMES),
    );
    let source = stream.authority.terrain().sub_chunk(key).unwrap();
    let biome_source = stream.authority.terrain().biome_storage(key).unwrap();
    let generation = stream.mesh.revisions.mark_dirty(key, Instant::now());
    stream
        .mesh
        .mesh_jobs
        .in_flight
        .insert(key, MeshJob::new(generation, false));
    let mesh = mesh_sub_chunk(
        &stream.mesh_inputs.classifier,
        stream.runtime_assets(),
        stream.network_id_mode(),
        &Neighbourhood::empty(),
        &source,
    );
    let biome = PackedBiomeRecord::from_storage(&biome_source, |id| id + 1_000);
    let tint_identity = stream.biome_tint_identity();

    stream.accept_mesh_completion(MeshCompletion {
        output_permit: None,
        _job_permit: None,
        key,
        revision: generation,
        source,
        biome_sources: biome_neighbourhood_with_center(Some(biome_source)),
        biome,
        tint_identity,
        mesh,
        dependency_mask: MeshDependencyMask::default(),
        light_halo: Default::default(),
        queue_wait: Duration::ZERO,
        dispatch_wait: Duration::ZERO,
        duration: Duration::ZERO,
        urgent: false,
    });

    let super::WorldMeshChange::Upsert { biome, .. } = stream.pop_mesh_change().unwrap() else {
        panic!("expected biome-bearing mesh update")
    };
    assert_eq!(biome.tint_index(0, 0, 0), Some(1_042));
}

#[test]
fn stale_biome_snapshot_cannot_publish_an_old_tint_record() {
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
        .commit_level_chunk(
            key.chunk(),
            DecodedLevelChunk::decode(
                -4,
                1,
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../world/fixtures/uniform_non_air.bin"
                )),
                &RAW_IDS,
            ),
        )
        .unwrap();
    stream.authority.commit_biome_column(
        key.chunk(),
        DecodedBiomeColumn::decode(-4, 1, &[1, 84], &RAW_BIOMES),
    );
    let source = stream.authority.terrain().sub_chunk(key).unwrap();
    let old_biome = stream.authority.terrain().biome_storage(key).unwrap();
    let generation = stream.mesh.revisions.mark_dirty(key, Instant::now());
    stream
        .mesh
        .mesh_jobs
        .in_flight
        .insert(key, MeshJob::new(generation, false));
    let mesh = mesh_sub_chunk(
        &stream.mesh_inputs.classifier,
        stream.runtime_assets(),
        stream.network_id_mode(),
        &Neighbourhood::empty(),
        &source,
    );
    let old_record = PackedBiomeRecord::from_storage(&old_biome, |_| 0);

    stream.authority.commit_biome_column(
        key.chunk(),
        DecodedBiomeColumn::decode(-4, 1, &[1, 86], &RAW_BIOMES),
    );
    let tint_identity = stream.biome_tint_identity();
    stream.accept_mesh_completion(MeshCompletion {
        output_permit: None,
        _job_permit: None,
        key,
        revision: generation,
        source,
        biome_sources: biome_neighbourhood_with_center(Some(old_biome)),
        biome: old_record,
        tint_identity,
        mesh,
        dependency_mask: MeshDependencyMask::default(),
        light_halo: Default::default(),
        queue_wait: Duration::ZERO,
        dispatch_wait: Duration::ZERO,
        duration: Duration::ZERO,
        urgent: false,
    });

    assert_eq!(stream.stats().stale_mesh_jobs, 1);
    assert!(stream.pop_mesh_change().is_none());
}

#[test]
fn changed_neighbour_biome_cannot_publish_a_stale_cross_chunk_blend() {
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
        .commit_level_chunk(
            key.chunk(),
            DecodedLevelChunk::decode(
                -4,
                1,
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../world/fixtures/uniform_non_air.bin"
                )),
                &RAW_IDS,
            ),
        )
        .unwrap();
    for (chunk, id) in [(key.chunk(), 42), (ChunkKey::new(0, 1, 0), 43)] {
        stream.authority.commit_biome_column(
            chunk,
            DecodedBiomeColumn::decode(-4, 1, &[1, id * 2], &RAW_BIOMES),
        );
    }
    let source = stream.authority.terrain().sub_chunk(key).unwrap();
    let biome_sources = stream.biome_neighbourhood(key);
    let old_record =
        super::pack_biome_record(&biome_sources, &stream.resolved_biome_tints_snapshot());
    let generation = stream.mesh.revisions.mark_dirty(key, Instant::now());
    stream
        .mesh
        .mesh_jobs
        .in_flight
        .insert(key, MeshJob::new(generation, false));
    let mesh = mesh_sub_chunk(
        &stream.mesh_inputs.classifier,
        stream.runtime_assets(),
        stream.network_id_mode(),
        &Neighbourhood::empty(),
        &source,
    );

    stream.authority.commit_biome_column(
        ChunkKey::new(0, 1, 0),
        DecodedBiomeColumn::decode(-4, 1, &[1, 88], &RAW_BIOMES),
    );
    stream.accept_mesh_completion(MeshCompletion {
        output_permit: None,
        _job_permit: None,
        key,
        revision: generation,
        source,
        biome_sources,
        biome: old_record,
        tint_identity: stream.biome_tint_identity(),
        mesh,
        dependency_mask: MeshDependencyMask::default(),
        light_halo: Default::default(),
        queue_wait: Duration::ZERO,
        dispatch_wait: Duration::ZERO,
        duration: Duration::ZERO,
        urgent: false,
    });

    assert_eq!(stream.stats().stale_mesh_jobs, 1);
    assert!(stream.pop_mesh_change().is_none());
}

/// Builds current worker completions held in staging by an allowance without byte credit.
fn stream_with_staged_meshes(count: usize) -> (WorldStream, render_api::PublicationAllowance) {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let keys = (0..count)
        .map(|x| SubChunkKey::new(0, x as i32 * 2, -4, 0))
        .collect::<Vec<_>>();
    for &key in &keys {
        stream
            .authority
            .update_block(
                key,
                BlockUpdate::new(0, 0, 0, 0, 99),
                protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            )
            .unwrap();
        stream.residency.resident.insert(key);
    }
    stream.mark_light_changed_sources(keys.iter().copied());
    light_scheduler::settle_light(&mut stream, [0.0; 3]);
    for &key in &keys {
        stream.mark_dirty_exact(key, Instant::now());
    }
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let allowance = render_api::PublicationAllowance::new(config);
    // Item credit lets every job dispatch however slow the host is; no byte credit stages it.
    allowance.begin_frame(1, count, 0, 0, count);
    stream.set_publication_allowance(allowance.clone());

    let mut dispatched = 0;
    test_time::eventually_within(
        std::time::Duration::from_secs(10),
        "mesh jobs to dispatch and drain",
        || {
            dispatched += stream.poll([0.0; 3], 32).mesh_jobs_dispatched;
            dispatched > 0
                && stream.mesh.mesh_jobs.in_flight.is_empty()
                && stream.mesh.mesh_jobs.pending.is_empty()
        },
    );
    for _ in 0..4 {
        dispatched += stream.poll([0.0; 3], 32).mesh_jobs_dispatched;
    }
    assert_eq!(
        dispatched, count,
        "a denied permit must not remesh the same revision"
    );
    assert_eq!(stream.mesh.staged_mesh_completions.len(), count);
    assert!(stream.take_mesh_changes().is_empty());

    (stream, allowance)
}

/// A staged mesh retains publication capacity while ready air fills a pressured frame.
#[test]
fn permit_denied_mesh_publishes_from_staging_amid_air_pressure() {
    let (mut stream, allowance) = stream_with_staged_meshes(1);
    let key = stream.mesh.staged_mesh_completions.front().unwrap().key;
    let config = render_api::PublicationServiceConfig::DEFAULT;
    for x in 10..18 {
        stream.mark_dirty_exact(SubChunkKey::new(0, x, 8, 0), Instant::now());
    }

    allowance.begin_frame(2, 8, config.maximum_frame_bytes, 8, 8);
    let dispatched = stream.poll([0.0; 3], 32).mesh_jobs_dispatched;
    let changes = stream.take_mesh_changes();
    assert_eq!(dispatched, 0);
    assert!(stream.mesh.staged_mesh_completions.is_empty());
    assert!(changes.iter().any(|change| matches!(
        change,
        WorldMeshChange::Upsert { key: published, permit: Some(_), .. } if *published == key
    )));
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, WorldMeshChange::Remove { .. }))
    );
    assert!(changes.len() <= 8);
}

/// A staged empty result cannot hold later geometry behind sustained fresh removals.
#[test]
fn staged_empty_front_does_not_block_payloads_under_air_pressure() {
    let (mut stream, allowance) = stream_with_staged_meshes(2);
    let keys = stream
        .mesh
        .staged_mesh_completions
        .iter()
        .map(|completion| completion.key)
        .collect::<BTreeSet<_>>();
    let empty = stream.mesh.staged_mesh_completions.front_mut().unwrap();
    empty.mesh = ChunkMesh::default();
    let config = render_api::PublicationServiceConfig::DEFAULT;
    for x in 10..10 + config.maximum_zero_byte_operations_per_frame as i32 {
        stream.mark_dirty_exact(SubChunkKey::new(0, x, 8, 0), Instant::now());
    }
    allowance.begin_frame(
        2,
        config.maximum_frame_items,
        config.maximum_frame_bytes,
        config.maximum_zero_byte_operations_per_frame,
        config.maximum_frame_items,
    );
    stream.poll([0.0; 3], 32);
    assert!(stream.mesh.staged_mesh_completions.is_empty());
    let changes = stream.take_mesh_changes();
    let published = changes
        .iter()
        .filter_map(|change| match change {
            WorldMeshChange::Upsert { key, .. } => Some(*key),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(published, keys);
    assert!(changes.len() <= config.maximum_frame_items);
}

/// Without removal capacity a staged empty result waits, but the geometry behind it, urgent or
/// not, must still use the frame's payload credit.
#[test]
fn a_staged_empty_front_without_capacity_does_not_block_payloads() {
    let config = render_api::PublicationServiceConfig::DEFAULT;
    for urgent in [false, true] {
        let (mut stream, allowance) = stream_with_staged_meshes(3);
        let staged = &mut stream.mesh.staged_mesh_completions;
        staged[0].mesh = ChunkMesh::default();
        staged[1].mesh = ChunkMesh::default();
        let payload = staged[2].key;
        for completion in staged.iter_mut() {
            completion.urgent = urgent;
        }
        allowance.begin_frame(
            2,
            config.maximum_frame_items,
            config.maximum_frame_bytes,
            0,
            config.maximum_frame_items,
        );
        if urgent {
            stream.retry_urgent_staged_mesh_completions(super::URGENT_RESULTS_PER_PASS);
        } else {
            stream.poll([0.0; 3], 32);
        }
        assert!(matches!(stream.take_mesh_changes().as_slice(),
            [WorldMeshChange::Upsert { key, .. }] if *key == payload));
        assert_eq!(stream.mesh.staged_mesh_completions.len(), 2);

        allowance.begin_frame(3, 0, 0, 2, config.maximum_frame_items);
        stream.poll([0.0; 3], 32);
        assert_eq!(stream.take_mesh_changes().len(), 2);
        assert!(stream.mesh.staged_mesh_completions.is_empty());
    }
}

/// A fresh worker result cannot spend the last payload credit ahead of staged work.
#[test]
fn fresh_result_keeps_staged_publication_priority() {
    let (mut stream, allowance) = stream_with_staged_meshes(2);
    let fresh = stream.mesh.staged_mesh_completions.pop_back().unwrap();
    let older = stream.mesh.staged_mesh_completions.front().unwrap().key;
    stream.mesh.mesh_tx.send(fresh).unwrap();
    let config = render_api::PublicationServiceConfig::DEFAULT;
    allowance.begin_frame(2, 1, config.maximum_frame_bytes, 0, 1);
    stream.poll([0.0; 3], 32);
    assert!(matches!(stream.take_mesh_changes().as_slice(),
        [WorldMeshChange::Upsert { key, .. }] if *key == older));
    assert_eq!(stream.mesh.staged_mesh_completions.len(), 1);
}

/// A cube mesh whose publication takes just over `bytes`.
fn mesh_over(bytes: u64) -> ChunkMesh {
    use ::meshing::{Face, FaceConnectivity, PackedQuad, PackedQuadLighting};
    let quad_bytes = size_of::<PackedQuad>() + size_of::<PackedQuadLighting>();
    let quads = usize::try_from(bytes).unwrap() / quad_bytes + 1;
    ChunkMesh::from_streams(
        vec![PackedQuad::new([0; 3], Face::PositiveY, 1, 1, 1); quads],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        FaceConnectivity::default(),
    )
}

/// A finished mesh waits for credit whatever its size; meshing the same revision again cannot
/// make it smaller, so it would repeat forever and leave the section missing.
#[test]
fn a_mesh_too_large_for_one_frame_publishes_without_being_meshed_again() {
    let config = render_api::PublicationServiceConfig::DEFAULT;
    for bytes in [
        config.maximum_frame_bytes * 3 / 4,
        config.maximum_frame_bytes,
    ] {
        let (mut stream, allowance) = stream_with_staged_meshes(1);
        let mut completion = stream.mesh.staged_mesh_completions.pop_front().unwrap();
        completion.mesh = mesh_over(bytes);
        let key = completion.key;
        let expected = chunk_publication_byte_len(&completion.mesh, &completion.biome);
        assert!(expected > bytes);
        stream.mesh.mesh_tx.send(completion).unwrap();
        let mut dispatched = 0;
        let mut published = None;
        for frame in 2..14 {
            allowance.begin_frame(
                frame,
                config.maximum_frame_items,
                config.maximum_frame_bytes / 8,
                config.maximum_zero_byte_operations_per_frame,
                config.maximum_frame_items,
            );
            dispatched += stream.poll([0.0; 3], 32).mesh_jobs_dispatched;
            published =
                published.or(stream.take_mesh_changes().into_iter().find_map(
                    |change| match change {
                        WorldMeshChange::Upsert {
                            key: published,
                            permit: Some(permit),
                            ..
                        } if published == key => permit.bytes(),
                        _ => None,
                    },
                ));
        }
        assert_eq!(dispatched, 0, "a finished {expected}-byte mesh was rebuilt");
        assert_eq!(published, Some(expected));
        assert!(stream.mesh.staged_mesh_completions.is_empty());
        assert_eq!(allowance.live_permits(), 0);
    }
}

/// Fresh results that fit each frame's credit must not keep spending what a larger staged mesh
/// is waiting to collect.
#[test]
fn fresh_results_cannot_starve_a_larger_staged_mesh() {
    const FRESH_BYTES: u64 = 64 * 1024;
    let (mut stream, allowance) = stream_with_staged_meshes(8);
    let mut fresh = std::mem::take(&mut stream.mesh.staged_mesh_completions);
    let mut large = fresh.pop_front().unwrap();
    large.mesh = mesh_over(4 * FRESH_BYTES);
    let key = large.key;
    stream.mesh.staged_mesh_completions.push_back(large);
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let mut published = Vec::new();
    for (frame, mut completion) in (2..).zip(fresh) {
        completion.mesh = mesh_over(FRESH_BYTES);
        let credit = chunk_publication_byte_len(&completion.mesh, &completion.biome);
        stream.mesh.mesh_tx.send(completion).unwrap();
        allowance.begin_frame(
            frame,
            config.maximum_frame_items,
            credit,
            config.maximum_zero_byte_operations_per_frame,
            config.maximum_frame_items,
        );
        stream.poll([0.0; 3], 32);
        published.extend(stream.take_mesh_changes().iter().map(WorldMeshChange::key));
    }
    let turn = published.iter().position(|&published| published == key);
    assert_eq!(turn, Some(0), "published {published:?} first");
    assert!(published.len() > 1, "fresh results follow the staged mesh");
}

/// Urgent results may pass a waiting staged mesh, but a steady flow of them must not keep it
/// waiting forever.
#[test]
fn sustained_urgent_results_cannot_starve_a_larger_staged_mesh() {
    const FRESH_BYTES: u64 = 64 * 1024;
    let overtakes = super::URGENT_RESULTS_PER_PASS;
    let (mut stream, allowance) = stream_with_staged_meshes(overtakes + 8);
    let mut fresh = std::mem::take(&mut stream.mesh.staged_mesh_completions);
    let mut large = fresh.pop_front().unwrap();
    large.mesh = mesh_over(4 * FRESH_BYTES);
    let key = large.key;
    stream.mesh.staged_mesh_completions.push_back(large);
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let mut published = Vec::new();
    for (frame, mut completion) in (2..).zip(fresh) {
        completion.mesh = mesh_over(FRESH_BYTES);
        completion.urgent = true;
        let credit = chunk_publication_byte_len(&completion.mesh, &completion.biome);
        stream.mesh.mesh_tx.send(completion).unwrap();
        allowance.begin_frame(
            frame,
            config.maximum_frame_items,
            credit,
            config.maximum_zero_byte_operations_per_frame,
            config.maximum_frame_items,
        );
        stream.poll([0.0; 3], 32);
        published.extend(stream.take_mesh_changes().iter().map(WorldMeshChange::key));
    }
    let turn = published.iter().position(|&published| published == key);
    assert_eq!(turn, Some(overtakes), "published {published:?} first");
}

/// Urgent results denied by the frame's item limit wait ahead of a staged mesh, so they must take
/// turns with it as well.
#[test]
fn urgent_results_cannot_starve_a_staged_mesh_of_item_credit() {
    let overtakes = super::URGENT_RESULTS_PER_PASS;
    let (mut stream, allowance) = stream_with_staged_meshes(overtakes + 8);
    let mut fresh = std::mem::take(&mut stream.mesh.staged_mesh_completions);
    let staged = fresh.pop_front().unwrap();
    let key = staged.key;
    let mut urgent = fresh.pop_front().unwrap();
    urgent.urgent = true;
    stream.mesh.staged_mesh_completions.extend([urgent, staged]);
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let mut published = Vec::new();
    for (frame, mut completion) in (2..).zip(fresh) {
        completion.urgent = true;
        stream.mesh.mesh_tx.send(completion).unwrap();
        allowance.begin_frame(frame, 1, config.maximum_frame_bytes, 0, 1);
        stream.poll([0.0; 3], 32);
        published.extend(stream.take_mesh_changes().iter().map(WorldMeshChange::key));
    }
    let turn = published.iter().position(|&published| published == key);
    assert_eq!(turn, Some(overtakes + 1), "published {published:?} first");
}

/// A larger staged mesh also waits for the live window to empty, which smaller fresh results
/// would otherwise keep refilling.
#[test]
fn fresh_results_do_not_refill_the_live_window_a_staged_mesh_waits_for() {
    let (mut stream, allowance) = stream_with_staged_meshes(2);
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let fresh = stream.mesh.staged_mesh_completions.pop_back().unwrap();
    stream.mesh.staged_mesh_completions[0].mesh = mesh_over(config.maximum_frame_bytes);
    let key = stream.mesh.staged_mesh_completions[0].key;
    let begin_frame = |frame| {
        allowance.begin_frame(
            frame,
            config.maximum_frame_items,
            config.maximum_burst_bytes,
            0,
            config.maximum_frame_items,
        );
    };
    begin_frame(2);
    let live = allowance.try_admit_payload(1).unwrap();
    stream.mesh.mesh_tx.send(fresh).unwrap();
    begin_frame(3);
    stream.poll([0.0; 3], 32);
    assert!(stream.take_mesh_changes().is_empty());
    assert!(live.retire());
    begin_frame(4);
    stream.poll([0.0; 3], 32);
    let published = stream.take_mesh_changes();
    assert_eq!(published.first().map(WorldMeshChange::key), Some(key));
}

/// While publication stalls, ordinary sections stop meshing at the staged byte limit and leave
/// the rest of the output budget to urgent ones.
#[test]
fn staged_bytes_stop_ordinary_dispatch_but_not_urgent() {
    let (mut stream, allowance) = stream_with_staged_meshes(3);
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let [ordinary, urgent] = [false, true].map(|urgent| {
        let key = stream.mesh.staged_mesh_completions.pop_back().unwrap().key;
        stream.mark_dirty_exact_with_priority(key, Instant::now(), urgent);
        key
    });
    stream.mesh.staged_mesh_completions[0].mesh = mesh_over(super::MAX_STAGED_MESH_BYTES);
    for frame in 2..6 {
        allowance.begin_frame(
            frame,
            config.maximum_frame_items,
            0,
            0,
            config.maximum_frame_items,
        );
        stream.poll([0.0; 3], 32);
    }
    let pending = &stream.mesh.mesh_jobs.pending;
    assert!(!pending.contains_key(&urgent), "the urgent section meshes");
    assert!(
        pending.contains_key(&ordinary),
        "the ordinary section waits"
    );
}

/// An urgent retry publishes before ordinary air even when that ordinary section is closer.
#[test]
fn urgent_mesh_completion_retry_precedes_ordinary_air() {
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let calm = SubChunkKey::new(0, 0, 0, 0);
    stream.mark_dirty_exact(calm, Instant::now());
    let key = SubChunkKey::new(0, 64, 0, 0);
    let revision = stream.mark_dirty_exact(key, Instant::now());
    stream.mesh.mesh_jobs.pending.remove(&key);
    stream.mesh.mesh_jobs.scan.clear();

    stream.requeue_current_mesh_completion(key, revision, true);

    stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, 1);
    let changes = stream.take_mesh_changes();
    assert!(matches!(
        changes.as_slice(),
        [WorldMeshChange::Remove { key: published, generation, urgent: true, .. }]
            if *published == key && *generation == revision
    ));
    assert!(stream.mesh.mesh_jobs.pending.contains_key(&calm));
}
