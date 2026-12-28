//! Delivered air and published near meshes own coverage over cached far terrain.

use super::*;

/// Whether either kind of near coverage hides this column.
fn drawn(stream: &WorldStream, column: ChunkKey) -> bool {
    stream.near_drawn_columns().1.any(|drawn| drawn == column)
}

/// Publishes every dirty section of a column without running mesh workers.
fn upload_column(stream: &mut WorldStream, column: ChunkKey) {
    let keys: Vec<SubChunkKey> = stream
        .residency
        .resident
        .column(column)
        .chain(stream.residency.known_air.column(column))
        .copied()
        .collect();
    assert!(!keys.is_empty());
    let now = Instant::now();
    for key in keys {
        if let Some((revision, since)) = stream
            .mesh
            .revisions
            .dirty(key)
            .map(|dirty| (dirty.revision, dirty.since))
        {
            stream.mesh.mesh_jobs.pending.remove(&key);
            stream.acknowledge_mesh_upload(key, revision, since, now);
        }
    }
}

/// Geometry waits for uploads, air resends change coverage immediately, and eviction clears both.
#[test]
fn columns_are_drawn_once_their_meshes_upload() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 12_530,
        block_network_ids_are_hashes: false,
    });
    stream.set_far_terrain_enabled(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let column = ChunkKey::new(0, 1, 0);
    assert!(stream.residency.loaded_columns.contains(&column));
    assert!(!drawn(&stream, column), "complete but not yet meshed");

    let keys: Vec<SubChunkKey> = stream
        .residency
        .resident
        .column(column)
        .chain(stream.residency.known_air.column(column))
        .copied()
        .collect();
    assert!(!keys.is_empty());
    let required: std::collections::HashMap<_, _> = keys
        .iter()
        .map(|&key| (key, stream.mesh.revisions.dirty(key).unwrap().revision))
        .collect();
    assert_eq!(
        stream.terrain_publication_target(32).near.get(&column),
        Some(&required),
        "the publication boundary carries each pending section generation"
    );
    upload_column(&mut stream, column);
    assert!(drawn(&stream, column));
    assert_eq!(
        stream.terrain_publication_target(32).near.get(&column),
        Some(&required),
        "published sections keep their acknowledged generations"
    );
    let key = *required.keys().next().unwrap();
    let revision = stream.mark_dirty_exact(key, Instant::now());
    assert_eq!(
        stream.terrain_publication_target(32).near[&column][&key],
        revision
    );
    upload_column(&mut stream, column);
    assert!(drawn(&stream, column));
    assert!(stream.near_geometry_columns().any(|key| key == column));
    assert!(!stream.near_empty_columns().any(|key| key == column));
    let geometry_revision = stream.near_drawn_columns().0;

    stream.submit(2, inline_air_event(column.x)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.near_empty_columns().any(|key| key == column));
    assert!(!stream.near_geometry_columns().any(|key| key == column));
    let air_revision = stream.near_drawn_columns().0;
    assert!(air_revision > geometry_revision);

    stream.submit(3, inline_air_event(column.x)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert_eq!(stream.near_drawn_columns().0, air_revision);
    upload_column(&mut stream, column);
    assert!(stream.near_empty_columns().any(|key| key == column));
    stream
        .submit(4, inline_block_entity_event(column.x, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.near_empty_columns().any(|key| key == column));
    assert!(!stream.near_geometry_columns().any(|key| key == column));
    upload_column(&mut stream, column);
    assert!(stream.near_geometry_columns().any(|key| key == column));
    assert!(!stream.near_empty_columns().any(|key| key == column));
    assert!(stream.near_drawn_columns().0 > air_revision);

    stream.evict_column(column);
    assert!(!drawn(&stream, column));
    assert!(stream.near_geometry_columns().next().is_none());
    assert!(stream.near_empty_columns().next().is_none());
}

/// Covered columns are loaded and either empty or backed by published meshes.
fn assert_near_drawn_invariant(stream: &WorldStream) {
    for column in stream.near_drawn_columns().1 {
        assert!(
            stream.residency.loaded_columns.contains(&column),
            "{column:?} is not loaded"
        );
        let keys: Vec<SubChunkKey> = stream
            .residency
            .resident
            .column(column)
            .chain(stream.residency.known_air.column(column))
            .copied()
            .collect();
        if stream
            .authority
            .terrain()
            .chunk(column)
            .is_none_or(|chunk| {
                chunk
                    .sub_chunks()
                    .all(|(_, section)| stream.mesh_inputs.classifier.is_sub_chunk_air(&section))
            })
        {
            continue;
        }
        assert!(!keys.is_empty(), "{column:?} holds no tracked sections");
        for key in keys {
            assert!(
                stream.mesh.sections.applied_generation(key).is_some(),
                "{key:?} has no published mesh"
            );
        }
    }
}

/// Loads, resends, partial uploads and evictions retain valid coverage in any order.
#[test]
fn covered_columns_are_empty_or_have_published_meshes() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 12_530,
        block_network_ids_are_hashes: false,
    });
    stream.set_far_terrain_enabled(true);
    let mut seed = 0x2545_f491_u64;
    let mut next = move |bound: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % bound
    };
    let mut sequence = 0;
    let mut ever_drawn = false;
    for _ in 0..200 {
        let x = next(4) as i32;
        match next(4) {
            0 => {
                sequence += 1;
                stream
                    .submit(sequence, inline_block_entity_event(x, 7, Vec::new()))
                    .unwrap();
                complete_pending_decode_jobs(&mut stream);
            }
            action @ (1 | 2) => {
                let column = ChunkKey::new(0, x, 0);
                let dirty: Vec<(SubChunkKey, u64, Instant)> = stream
                    .residency
                    .resident
                    .column(column)
                    .chain(stream.residency.known_air.column(column))
                    .filter_map(|key| {
                        stream
                            .mesh
                            .revisions
                            .dirty(*key)
                            .map(|dirty| (*key, dirty.revision, dirty.since))
                    })
                    .collect();
                // A column holds dozens of sections, so single uploads alone never finish one
                // between resends and evictions; whole-column uploads let some complete.
                let uploads = if action == 1 {
                    let pick = next(dirty.len().max(1) as u64) as usize;
                    dirty.get(pick..=pick).unwrap_or_default()
                } else {
                    &dirty[..]
                };
                for &(key, revision, since) in uploads {
                    stream.acknowledge_mesh_upload(key, revision, since, Instant::now());
                }
            }
            _ => stream.evict_column(ChunkKey::new(0, x, 0)),
        }
        assert_near_drawn_invariant(&stream);
        ever_drawn |= stream.near_drawn_columns().1.next().is_some();
    }
    assert!(ever_drawn, "uploads hand columns to near terrain");
}

/// With far terrain off nothing is tracked, and turning it on picks up what is on screen.
#[test]
fn near_drawn_columns_are_tracked_only_with_far_terrain_on() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 12_530,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let column = ChunkKey::new(0, 1, 0);
    let keys: Vec<SubChunkKey> = stream.residency.resident.column(column).copied().collect();
    let now = Instant::now();
    for key in keys {
        if let Some((revision, since)) = stream
            .mesh
            .revisions
            .dirty(key)
            .map(|dirty| (dirty.revision, dirty.since))
        {
            stream.acknowledge_mesh_upload(key, revision, since, now);
        }
    }
    assert!(!drawn(&stream, column));
    stream.set_far_terrain_enabled(true);
    assert!(drawn(&stream, column));
    stream.set_far_terrain_enabled(false);
    assert!(!drawn(&stream, column));
}

/// Exact section requirements change independently of the column's full-detail age.
#[test]
fn section_membership_stamps_track_insert_remove_replace_and_retire() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let a = SubChunkKey::new(0, 0, 0, 0);
    let b = SubChunkKey { y: 1, ..a };
    let c = SubChunkKey { y: 2, ..a };
    stream.residency.loaded_columns.insert(a.chunk());
    stream.record_known_air(a);
    let age = stream.residency.resident.column_generation();
    let mut stamp = (
        stream.terrain_publication_source(),
        stream.terrain_publication_revision(),
    );
    let mut changed = |stream: &WorldStream, expected: &[SubChunkKey]| {
        let next = (
            stream.terrain_publication_source(),
            stream.terrain_publication_revision(),
        );
        assert_ne!(next.0, stamp.0);
        assert_ne!(next.1, stamp.1);
        stamp = next;
        let target = stream.terrain_publication_target(32);
        assert_eq!(
            *target.retained,
            expected
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>()
        );
        assert_eq!(
            target
                .near
                .get(&a.chunk())
                .map(|keys| keys
                    .keys()
                    .copied()
                    .collect::<std::collections::HashSet<_>>())
                .unwrap_or_default(),
            *target.retained
        );
    };
    stream.record_known_air(b);
    changed(&stream, &[a, b]);
    stream.residency.resident.remove(&b);
    stream.residency.known_air.remove(&b);
    changed(&stream, &[a]);
    stream.residency.resident.replace_column(a.chunk(), [c]);
    stream.residency.known_air.replace_column(a.chunk(), [c]);
    changed(&stream, &[c]);
    assert!(stream.residency.resident.existed_at(a.chunk(), age));
    assert_eq!(stream.residency.resident.column_generation(), age);
    let before = stream.terrain_publication_source();
    stream.residency.resident.replace_column(a.chunk(), [c, c]);
    stream.residency.known_air.replace_column(a.chunk(), [c]);
    stream.record_known_air(c);
    assert_eq!(stream.terrain_publication_source(), before);
    stream.residency.resident.retire();
    stream.residency.known_air.retire();
    changed(&stream, &[]);
    let empty = stream.terrain_publication_source();
    stream.residency.resident.retire();
    stream.residency.known_air.retire();
    assert_eq!(stream.terrain_publication_source(), empty);
}

/// Applying changed columns reproduces current sections, with a full snapshot after retirement.
#[test]
fn changed_publication_columns_match_current_sections() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let sections = |stream: &WorldStream| {
        stream
            .terrain_publication_sections()
            .collect::<std::collections::BTreeSet<_>>()
    };
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |bound: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % bound
    };
    let mut mirror = sections(&stream);
    let cursor = TerrainPublicationCursor::default();
    assert!(stream.take_terrain_publication_columns(&cursor).0);
    for step in 0..400 {
        for _ in 0..next(40) {
            let key = SubChunkKey::new(0, next(4) as i32, next(6) as i32 - 2, next(4) as i32);
            match next(6) {
                0 => {
                    stream.record_known_air(key);
                }
                1 => {
                    stream.sync_resident(key);
                }
                2 => {
                    stream.residency.resident.remove(&key);
                }
                3 => {
                    stream.residency.known_air.remove(&key);
                }
                4 => {
                    let keys = (0..next(4)).map(|y| SubChunkKey { y: y as i32, ..key });
                    stream.residency.resident.replace_column(key.chunk(), keys);
                }
                _ => stream
                    .residency
                    .known_air
                    .replace_column(key.chunk(), [key]),
            }
        }
        let retired = step % 97 == 96;
        if retired {
            stream.residency.resident.retire();
        }
        let (reset, columns) = stream.take_terrain_publication_columns(&cursor);
        if reset {
            mirror.clear();
        }
        for (column, keys) in columns {
            mirror.retain(|key| key.chunk() != column);
            mirror.extend(keys);
        }
        assert_eq!(mirror, sections(&stream), "step {step}");
    }
    let key = SubChunkKey::new(0, 9, 0, 9);
    for _ in 0..8193 {
        stream.record_known_air(key);
        stream.residency.resident.remove(&key);
    }
    let (reset, columns) = stream.take_terrain_publication_columns(&cursor);
    assert!(!reset);
    assert_eq!(columns.count(), 1, "repeated changes coalesce");
    let (reset, mut columns) = stream.take_terrain_publication_columns(&cursor);
    assert!(!reset);
    assert!(columns.next().is_none());
}

/// First delivery publishes air evidence at either radius; missing data never proves emptiness.
#[test]
fn first_delivery_publishes_air_evidence_independently_of_mesh_radius() {
    #[derive(Clone, Copy, Debug)]
    enum Delivery {
        Air,
        NonAir,
        Undelivered,
    }
    for x in [0, 10] {
        for delivery in [Delivery::Air, Delivery::NonAir, Delivery::Undelivered] {
            let mut stream = WorldStream::new(WorldBootstrap {
                local_player_unique_id: 1,
                dimension: 0,
                local_player_runtime_id: 1,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            });
            stream.set_far_terrain_enabled(true);
            stream.set_full_detail_radius(Some(1));
            let column = ChunkKey::new(0, x, 0);
            let event = match delivery {
                Delivery::Air => Some(inline_air_event(x)),
                Delivery::NonAir => Some(inline_block_entity_event(x, 7, Vec::new())),
                Delivery::Undelivered => None,
            };
            if let Some(event) = event {
                stream.submit(1, event).unwrap();
                complete_pending_decode_jobs(&mut stream);
            }
            assert_eq!(stream.wants_mesh(column), x == 0);
            let air = matches!(delivery, Delivery::Air);
            let mask = far_terrain::NearMask::from_columns(
                [0, 0],
                16,
                stream
                    .near_empty_columns()
                    .map(|column| far_terrain::ColumnPos::new(column.x, column.z)),
            );
            assert_eq!(
                mask.contains(far_terrain::ColumnPos::new(x, 0)),
                air,
                "delivered-air mask at {x}, {delivery:?}"
            );
            let sections: BTreeSet<_> = stream.terrain_publication_sections().collect();
            let expected: BTreeSet<_> = sections
                .iter()
                .copied()
                .filter(|key| {
                    stream.terrain_removal_kind(*key) == render_api::TerrainRemovalKind::Empty
                })
                .collect();
            if air {
                assert!(!expected.is_empty());
            }
            assert_eq!(
                stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, sections.len()),
                0
            );
            let mut published = BTreeSet::new();
            for change in stream.take_mesh_changes() {
                let WorldMeshChange::Remove {
                    key, generation, ..
                } = change
                else {
                    panic!("zero geometry credit must only publish removals");
                };
                assert_ne!(generation, 0);
                assert_eq!(
                    stream.terrain_removal_kind(key),
                    render_api::TerrainRemovalKind::Empty
                );
                assert_eq!(
                    stream
                        .terrain_publication_target(16)
                        .near
                        .get(&column)
                        .and_then(|keys| keys.get(&key))
                        .copied(),
                    (air || x == 0).then_some(generation)
                );
                published.insert(key);
            }
            assert_eq!(published, expected, "empty evidence at {x}, {delivery:?}");
            assert_eq!(
                stream
                    .terrain_publication_target(16)
                    .near
                    .contains_key(&column),
                air || (x == 0 && matches!(delivery, Delivery::NonAir))
            );
        }
    }
}

/// The updated target must equal a full read after every load, resend, edit, upload, detail
/// change and eviction, without touching targets a renderer still holds.
#[test]
fn updated_targets_match_full_reads_through_residency_and_detail_changes() {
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
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |bound: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 20) % bound
    };
    let mut maps = TerrainTargetMaps::default();
    let mut held = VecDeque::new();
    let mut sequence = 0;
    let mut required = 0;
    for step in 0..600 {
        let x = next(6) as i32;
        let column = ChunkKey::new(0, x, 0);
        let action = next(8);
        let event = match action {
            0 => Some(inline_block_entity_event(x, 7, Vec::new())),
            1 => Some(inline_air_event(x)),
            2 if stream.residency.loaded_columns.contains(&column) => {
                Some(WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
                    dimension: 0,
                    position: [x * 16 + next(16) as i32, -64, 0],
                    layer: 0,
                    network_id: if next(2) == 0 { 7 } else { 12_530 },
                }]))
            }
            _ => None,
        };
        if let Some(event) = event {
            sequence += 1;
            stream.submit(sequence, event).unwrap();
            complete_pending_decode_jobs(&mut stream);
        }
        match action {
            3 if stream.sections(column).next().is_some() => upload_column(&mut stream, column),
            4 => {
                let key = stream.sections(column).next();
                if let Some(key) = key {
                    stream.mark_dirty_exact(key, Instant::now());
                }
            }
            5 => stream.evict_column(column),
            6 => stream.set_full_detail_radius([None, Some(1), Some(3)][next(3) as usize]),
            7 => {
                stream.retention.local_player_chunk = Some(column);
                stream.reevaluate_full_detail();
            }
            _ => {}
        }
        // Some changes wait unread for a later update, as they do between frames.
        if next(4) == 0 {
            continue;
        }
        let target = stream.update_terrain_publication_target(&mut maps, 32);
        let full = stream.terrain_publication_target(32);
        assert_eq!(target.near, full.near, "step {step}, action {action}");
        assert_eq!(target.retained, full.retained, "step {step}");
        let mut required_sections = target.near.values().flat_map(|keys| keys.keys());
        assert!(
            required_sections.all(|key| target.retained.contains(key)),
            "step {step}: a required section's receipt would not count"
        );
        assert_eq!(target.centre, full.centre, "step {step}");
        required += target.near.len();
        held.push_back((target, full));
        // The renderer usually lags two targets behind, and sometimes stalls for longer.
        let lag = if step % 50 < 5 { 6 } else { 2 };
        while held.len() > lag {
            held.pop_front();
        }
        for (target, full) in &held {
            assert_eq!(target.near, full.near, "a held target changed at {step}");
            assert_eq!(target.retained, full.retained, "step {step}");
        }
    }
    assert!(required > 0, "near terrain was required at some step");

    sequence += 1;
    stream
        .submit(
            sequence,
            WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
                dimension: 1,
                position: [0.0, 80.0, 0.0],
                ..Default::default()
            }),
        )
        .unwrap();
    test_time::eventually("the dimension change", || {
        stream.poll([0.0; 3], 0);
        stream.current_dimension() == 1
    });
    let target = stream.update_terrain_publication_target(&mut maps, 32);
    let full = stream.terrain_publication_target(32);
    assert!(target.near.is_empty());
    assert_eq!(target.retained, full.retained);
}

/// One remeshed or added section must cost the same whatever else is loaded.
#[test]
fn target_updates_visit_only_changed_columns() {
    let mut work = Vec::new();
    for count in [1, 512] {
        let mut stream = WorldStream::new(WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        for x in 0..count {
            let column = ChunkKey::new(0, x, 0);
            for y in 0..4 {
                stream.record_known_air(SubChunkKey::from_chunk(column, y));
            }
            stream.residency.loaded_columns.insert(column);
        }
        let mut maps = TerrainTargetMaps::default();
        let edited = SubChunkKey::new(0, 0, 0, 0);
        let first = stream.update_terrain_publication_target(&mut maps, 32);
        let mut held = vec![first.clone(), first];
        // Fill the ring of copies while the renderer holds the last two targets.
        for _ in 0..4 {
            stream.mark_dirty_exact(edited, Instant::now());
            held.push(stream.update_terrain_publication_target(&mut maps, 32));
            held.remove(0);
        }

        let steady = stream.update_terrain_publication_target(&mut maps, 32);
        assert!(Arc::ptr_eq(&steady.near, &held[1].near));
        assert!(Arc::ptr_eq(&steady.retained, &held[1].retained));

        let revision = stream.mark_dirty_exact(edited, Instant::now());
        let _ = crate::stream::column_set::take_visited_keys();
        let (remeshed, allocations) =
            test_alloc::count(|| stream.update_terrain_publication_target(&mut maps, 32));
        let visited = crate::stream::column_set::take_visited_keys();
        assert_eq!(remeshed.near.len(), count as usize);
        assert_eq!(remeshed.near[&edited.chunk()][&edited], revision);
        assert!(
            Arc::ptr_eq(&remeshed.retained, &held[1].retained),
            "a remesh keeps section membership"
        );
        work.push((visited, allocations));
    }
    assert_eq!(work[0], work[1], "unrelated columns grew the update");
}
