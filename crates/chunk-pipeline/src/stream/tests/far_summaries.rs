//! Complete columns and retiring columns reach far terrain as surface summaries.

use super::*;

/// A dimension round trip must not deliver the old world's queued or retired summaries.
#[test]
fn dimension_round_trip_cancels_old_far_summaries() {
    let mut stream = stream(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.dispatch_far_summaries();
    for (sequence, dimension) in [(2, 1), (3, 0)] {
        stream
            .submit(
                sequence,
                WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
                    dimension,
                    ..Default::default()
                }),
            )
            .unwrap();
    }
    let mut summaries = Vec::new();
    test_time::eventually("previous dimension summary work finishes", || {
        stream.dispatch_far_summaries();
        stream.drain_far_summaries(&mut summaries);
        stream.far_summaries_idle()
    });
    assert!(
        summaries.is_empty(),
        "old-world summaries reached the destination: {summaries:?}"
    );
    stream
        .submit(4, inline_block_entity_event(2, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let current = drain_until(&mut stream, 1);
    assert_eq!(current[0].column, ChunkKey::new(0, 2, 0));
}

/// The Overworld and the End are summarised, each in its own form. Nether and custom columns
/// issue no job even while extraction is still on from the dimension before.
#[test]
fn only_dimensions_with_far_terrain_are_summarised() {
    use far_terrain::TerrainForm;
    for (dimension, form) in [
        (protocol::OVERWORLD_DIMENSION_ID, Some(TerrainForm::Ground)),
        (protocol::NETHER_DIMENSION_ID, None),
        (protocol::END_DIMENSION_ID, Some(TerrainForm::Islands)),
        (1000, None),
    ] {
        assert_eq!(crate::far_terrain_form(dimension), form);
        let mut stream = stream(true);
        let column = ChunkKey::new(dimension, 3, 0);
        let snapshot = far_terrain::ColumnSnapshot::new(Arc::default(), Vec::new());
        stream.spawn_far_summaries(vec![(column, snapshot)]);
        assert_eq!(stream.far_summaries_idle(), form.is_none(), "{dimension}");
        if form.is_some() {
            assert_eq!(drain_until(&mut stream, 1)[0].column, column);
        }
    }
}

fn stream(enabled: bool) -> WorldStream {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 12_530,
        block_network_ids_are_hashes: false,
    });
    stream.set_far_terrain_enabled(enabled);
    stream
}

fn drain_until(stream: &mut WorldStream, count: usize) -> Vec<FarColumnSummary> {
    let mut summaries = Vec::new();
    test_time::eventually("far-terrain summaries", || {
        stream.dispatch_far_summaries();
        stream.drain_far_summaries(&mut summaries);
        summaries.len() >= count
    });
    summaries
}

#[test]
fn resource_reload_resummarizes_resident_columns_without_a_geometry_change() {
    let mut stream = stream(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let first = drain_until(&mut stream, 1).pop().unwrap();
    let session = stream.authority().actor_session_id();
    let replacement = Arc::new(RuntimeAssets::diagnostic());
    assert!(replacement.has_same_geometry(stream.runtime_assets()));
    stream.reload_resource_assets(Arc::clone(&replacement));
    let fresh = drain_until(&mut stream, 1).pop().unwrap();
    assert_eq!(fresh.column, first.column);
    assert!(fresh.generation > first.generation);
    assert_eq!(stream.authority().actor_session_id(), session);
    stream.reload_resource_assets(replacement);
    assert!(
        stream.far_summaries_idle(),
        "the same carrier does not rebuild summaries"
    );
}

/// An inline column, its resend and its eviction are each summarised from complete data.
#[test]
fn complete_resent_and_retiring_columns_are_summarised() {
    let mut stream = stream(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let first = drain_until(&mut stream, 1);
    assert_eq!(first[0].column, ChunkKey::new(0, 1, 0));
    let decoded = far_terrain::ColumnSummary::decode(&first[0].summary.bytes).unwrap();
    assert_eq!(decoded.spans(3, 9)[0].max_y, -4 * 16 + 15);

    stream.submit(2, inline_air_event(1)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    let resent = drain_until(&mut stream, 1);
    let resent = far_terrain::ColumnSummary::decode(&resent[0].summary.bytes).unwrap();
    assert!(resent.is_empty(), "the resend replaced the surface");

    stream.evict_column(ChunkKey::new(0, 1, 0));
    let retired = drain_until(&mut stream, 1);
    assert_eq!(retired[0].column, ChunkKey::new(0, 1, 0));
}

/// A request-mode resend with no sub-chunks empties the column, and its summary says so.
#[test]
fn empty_request_mode_resend_replaces_the_summary() {
    let mut stream = stream(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let first = drain_until(&mut stream, 1);
    let first = far_terrain::ColumnSummary::decode(&first[0].summary.bytes).unwrap();
    assert!(!first.is_empty());

    stream
        .submit(
            2,
            request_level_chunk_event(0, 1, 0, LevelChunkMode::LimitedRequests { highest: 0 }, 1),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let resent = drain_until(&mut stream, 1);
    assert_eq!(resent[0].column, ChunkKey::new(0, 1, 0));
    let resent = far_terrain::ColumnSummary::decode(&resent[0].summary.bytes).unwrap();
    assert!(resent.is_empty(), "the empty resend replaced the surface");
}

/// Delivered air owns its visible emptiness before a summary worker or mesh upload runs.
#[test]
fn missing_terrain_empty_delivered_column_hides_cached_terrain_immediately() {
    for mode in [
        LevelChunkMode::Inline { count: 0 },
        LevelChunkMode::LimitedRequests { highest: 0 },
    ] {
        let mut stream = stream(true);
        stream.set_full_detail_radius(Some(1));
        let column = ChunkKey::new(0, 10, 0);
        stream
            .submit(1, inline_block_entity_event(column.x, 7, Vec::new()))
            .unwrap();
        complete_pending_decode_jobs(&mut stream);
        assert!(!stream.near_drawn_columns().1.any(|key| key == column));
        stream
            .submit(2, request_level_chunk_event(0, column.x, column.z, mode, 1))
            .unwrap();
        complete_pending_decode_jobs(&mut stream);

        let mask = far_terrain::NearMask::around_with_empty(
            [0, 0],
            16,
            1,
            stream
                .near_geometry_columns()
                .map(|column| far_terrain::ColumnPos::new(column.x, column.z)),
            stream
                .near_empty_columns()
                .map(|column| far_terrain::ColumnPos::new(column.x, column.z)),
        );
        assert!(mask.contains(far_terrain::ColumnPos::new(column.x, column.z)));
        assert_eq!(
            mask.outer_blocks(),
            far_terrain::NearMask::around([0, 0], 16, 1, []).outer_blocks()
        );

        stream
            .submit(3, inline_block_entity_event(column.x, 7, Vec::new()))
            .unwrap();
        complete_pending_decode_jobs(&mut stream);
        assert!(!stream.near_drawn_columns().1.any(|key| key == column));

        stream.submit(4, inline_air_event(column.x)).unwrap();
        complete_pending_decode_jobs(&mut stream);
        assert!(stream.near_drawn_columns().1.any(|key| key == column));
        stream.evict_column(column);
        assert!(!stream.near_drawn_columns().1.any(|key| key == column));
    }
}

/// Retiring the stream summarises every complete column into the handed-over inbox.
#[test]
fn retiring_the_stream_summarises_resident_columns() {
    let mut stream = stream(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let _ = drain_until(&mut stream, 1);
    let mut inbox = stream.retire_far_terrain();
    drop(stream);
    let mut summaries = Vec::new();
    test_time::eventually("retired summaries", || {
        inbox.drain(&mut summaries);
        inbox.is_idle()
    });
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].column, ChunkKey::new(0, 1, 0));
}

/// A large view must not crowd a near edit out of the final summaries used on rejoin.
#[test]
fn disconnect_preserves_the_edited_player_column_in_a_large_view() {
    let mut stream = stream(true);
    let player = stream.far_terrain_centre();
    stream
        .submit(1, inline_block_entity_event(player.x, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let before = drain_until(&mut stream, 1);
    assert_eq!(before[0].column, player);
    for x in -32..=32 {
        for z in -32..=32 {
            if x * x + z * z <= 32 * 32 {
                stream
                    .residency
                    .loaded_columns
                    .insert(ChunkKey::new(0, x, z));
            }
        }
    }
    let loaded = stream.residency.loaded_columns.len();
    stream
        .submit(
            2,
            WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
                dimension: 0,
                position: [3, -40, 9],
                layer: 0,
                network_id: 1,
            }]),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let mut inbox = stream.retire_far_terrain();
    drop(stream);
    let mut out = Vec::new();
    inbox.drain_waiting(&mut out, Instant::now() + test_time::DEFAULT_TIMEOUT);
    assert!(inbox.is_idle());
    let edited = out
        .iter()
        .find(|entry| entry.column == player)
        .expect("player column");
    let summary = far_terrain::ColumnSummary::decode(&edited.summary.bytes).unwrap();
    assert_eq!(summary.spans(3, 9)[0].max_y, -40);
    assert_eq!(out.len(), loaded);
}

/// With far terrain off, no column work is queued or produced.
#[test]
fn disabled_far_terrain_summarises_nothing() {
    let mut stream = stream(false);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.evict_column(ChunkKey::new(0, 1, 0));
    stream.dispatch_far_summaries();
    let mut summaries = Vec::new();
    stream.drain_far_summaries(&mut summaries);
    assert!(summaries.is_empty());
    assert!(stream.far_terrain.pending.is_empty());
}

/// Turning far terrain on summarises columns that loaded while it was off.
#[test]
fn enabling_far_terrain_summarises_resident_columns() {
    let mut stream = stream(false);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.set_far_terrain_enabled(true);
    let summaries = drain_until(&mut stream, 1);
    assert_eq!(summaries[0].column, ChunkKey::new(0, 1, 0));
}

/// A deadline-bounded drain blocks for issued work instead of returning empty.
#[test]
fn draining_with_a_deadline_waits_for_issued_summaries() {
    let mut stream = stream(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    let _ = drain_until(&mut stream, 1);
    let mut inbox = stream.retire_far_terrain();
    let mut summaries = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    for _ in 0..64 {
        if inbox.is_idle() {
            break;
        }
        inbox.drain_waiting(&mut summaries, deadline);
    }
    assert!(inbox.is_idle());
    assert_eq!(summaries.len(), 1);
}

/// The final owner-thread edit survives eviction and stream drop before summary admission.
#[test]
fn final_edit_before_eviction_survives_stream_retirement() {
    let mut stream = stream(true);
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream
        .submit(
            2,
            WorldEvent::BlockUpdates(vec![BlockUpdateEvent {
                dimension: 0,
                position: [19, -40, 9],
                layer: 0,
                network_id: 1,
            }]),
        )
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream.evict_column(ChunkKey::new(0, 1, 0));
    let mut inbox = stream.retire_far_terrain();
    drop(stream);
    let mut out = Vec::new();
    test_time::eventually("final edited retirement summary", || {
        inbox.drain_budgeted(&mut out, &mut far_terrain::SummaryBudget::default());
        inbox.is_idle()
    });
    assert_eq!(out.len(), 1);
    let summary = far_terrain::ColumnSummary::decode(&out[0].summary.bytes).unwrap();
    assert_eq!(summary.spans(3, 9)[0].max_y, -40);
}

/// Solved light reaches the summary taken when a column leaves; light still being solved does
/// not, and open ground is then lit as open.
#[test]
fn summaries_take_solved_light_and_estimate_the_rest() {
    let mut stream = stream(true);
    let column = ChunkKey::new(0, 1, 0);
    let above = SubChunkKey::new(0, column.x, -3, column.z);
    let top_light = |stream: &WorldStream| {
        let mut summary = far_terrain::SurfaceScan::default();
        let context = far_terrain::SurfaceContext {
            air: stream.decode_ids(0).air,
            assets: Arc::clone(stream.runtime_assets()),
            mode: NetworkIdMode::Sequential,
            colours: Arc::new(far_terrain::SurfaceColours::new(stream.runtime_assets())),
            default_biome: 0,
            form: far_terrain::TerrainForm::default(),
        };
        let snapshot = stream.far_snapshot(column);
        let slice = snapshot.surface_slice(None, far_terrain::SurfaceSlice::MIN_BYTES);
        summary.apply(&context, &slice);
        summary.finish().spans(3, 9)[0].light
    };
    stream
        .submit(1, inline_block_entity_event(1, 7, Vec::new()))
        .unwrap();
    complete_pending_decode_jobs(&mut stream);
    stream
        .lighting
        .store
        .insert_known_air(above, SubChunkLight::uniform(9, 12, 1).unwrap());
    stream.lighting.jobs.pending.remove(&above);
    stream.lighting.jobs.in_flight.remove(&above);
    assert_eq!(top_light(&stream), far_terrain::SpanLight::new(12, 9));

    stream.lighting.store.remove(above);
    assert_eq!(top_light(&stream), far_terrain::SpanLight::new(15, 0));
}

/// The palette becomes available once prepared, stays the same object for the same pack and
/// changes with it.
#[test]
fn the_far_palette_follows_the_active_assets() {
    let mut stream = stream(true);
    let settled = |stream: &mut WorldStream| {
        let mut palette = None;
        test_time::eventually("the pack's far colours", || {
            palette = stream.far_surface_palette();
            palette.is_some()
        });
        palette.unwrap()
    };
    let first = settled(&mut stream);
    assert!(settled(&mut stream) == first);
    stream.reload_resource_assets(Arc::new(RuntimeAssets::diagnostic()));
    assert!(settled(&mut stream) != first);
}
