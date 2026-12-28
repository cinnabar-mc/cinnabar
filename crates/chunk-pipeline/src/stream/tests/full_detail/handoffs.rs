//! Deferred target changes must preserve published near coverage.

use super::*;

/// Publishes near geometry, then delivers the summary for its outgoing handoff.
pub(super) fn delivered_handoff() -> WorldStream {
    let mut stream = stream();
    for (sequence, x) in [(1, 0), (2, 5)] {
        stream
            .submit(sequence, inline_block_entity_event(x, 7, Vec::new()))
            .unwrap();
    }
    complete_pending_decode_jobs(&mut stream);
    assert!(!upload(&mut stream, 5).is_empty());
    stream.set_full_detail_radius(Some(1));
    test_time::eventually("the outgoing summary", || {
        stream.dispatch_far_summaries();
        stream.drain_far_summaries(&mut Vec::new());
        stream.far_handoffs().any(|column| column.x == 5)
    });
    stream.mesh.mesh_jobs.pending.clear();
    stream.budget.between_frames_service = true;
    stream.budget.service_yield = Some(Arc::new(AtomicBool::new(true)));
    stream
}

/// Checks actual retained and published membership without allowing a replacement upload.
fn assert_near_coverage(stream: &WorldStream, revision: u64) {
    let column = ChunkKey::new(0, 5, 0);
    let keys: Vec<_> = stream.residency.resident.column(column).copied().collect();
    assert!(!keys.is_empty(), "the column remains resident");
    assert!(drawn(stream, 5), "published near coverage must remain");
    assert_eq!(stream.near_drawn_columns().0, revision);
    assert!(keys.iter().all(|key| {
        stream.mesh.sections.is_presented(*key) && stream.mesh.revisions.dirty(*key).is_none()
    }));
    assert!(!meshing(stream, 5), "no obsolete removal may be queued");
}

/// The consumer cannot withdraw a published column newly inside the radius or its band.
#[test]
fn deferred_detail_target_filters_obsolete_handoffs() {
    for radius in [Some(6), Some(3), None] {
        let mut stream = delivered_handoff();
        let revision = stream.near_drawn_columns().0;
        stream.set_full_detail_radius(radius);
        stream.reevaluate_full_detail();
        assert!(stream.has_pending_full_detail());
        let ready: Vec<_> = stream.far_handoffs().collect();
        for column in &ready {
            stream.finish_far_handoff(*column);
        }
        assert_near_coverage(&stream, revision);
        assert!(ready.is_empty(), "the superseded demotion is not offered");
    }
}

/// A consumer's earlier ready list cannot bypass a target change before acknowledgement.
#[test]
fn deferred_detail_target_rejects_stale_handoff_acknowledgements() {
    for radius in [Some(6), Some(3), None] {
        let mut stream = delivered_handoff();
        let ready: Vec<_> = stream.far_handoffs().collect();
        assert_eq!(ready, [ChunkKey::new(0, 5, 0)]);
        let revision = stream.near_drawn_columns().0;
        stream.set_full_detail_radius(radius);
        for column in ready {
            stream.finish_far_handoff(column);
        }
        assert_near_coverage(&stream, revision);
    }
}

/// Eligibility follows the latest local centre even before its maintenance scan starts.
#[test]
fn moving_detail_target_preserves_reentered_handoff_coverage() {
    for x in [2, 4, 5] {
        let mut stream = delivered_handoff();
        let column = ChunkKey::new(0, 5, 0);
        let revision = stream.near_drawn_columns().0;
        stream.retention.local_player_chunk = Some(ChunkKey::new(0, x, 0));
        stream.finish_far_handoff(column);
        assert_near_coverage(&stream, revision);
        assert!(!stream.far_handoffs().any(|ready| ready == column));

        stream.retention.local_player_chunk = Some(ChunkKey::new(0, 0, 0));
        assert!(stream.far_handoffs().any(|ready| ready == column));
        stream.finish_far_handoff(column);
        assert!(!drawn(&stream, 5));
        assert!(!stream.wants_mesh(column));
        assert!(meshing(&stream, 5), "a truly outgoing mesh is removed");
    }
}

/// A target change leaves genuinely outgoing handoffs able to finish while work is paused.
#[test]
fn deferred_detail_target_still_completes_outgoing_handoffs() {
    let mut stream = delivered_handoff();
    let column = ChunkKey::new(0, 5, 0);
    stream.set_full_detail_radius(Some(2));
    assert!(stream.has_pending_full_detail());
    assert!(stream.far_handoffs().any(|ready| ready == column));
    stream.finish_far_handoff(column);
    assert!(!drawn(&stream, 5));
    assert!(!stream.wants_mesh(column));
    assert!(meshing(&stream, 5));
    assert!(stream.residency.resident.column(column).next().is_some());
}

/// Far terrain can cover the columns between the player and a handover first. The meshes behind
/// that gap have no other drawer, so they stay visible although no path reaches them.
#[test]
fn a_handoff_cut_off_from_the_camera_stays_visible() {
    let mut stream = stream();
    let ground = |x| SubChunkKey::new(0, x, -4, 0);
    for x in 0..=9 {
        stream
            .submit(x as u64 + 1, inline_block_entity_event(x, 7, Vec::new()))
            .unwrap();
    }
    complete_pending_decode_jobs(&mut stream);
    for x in 0..=9 {
        stream.set_connectivity(ground(x), Some(::meshing::FaceConnectivity::none()));
        upload(&mut stream, x);
    }
    let mut rebuild = crate::CaveVisibilityRebuild::synchronous();
    let mut scratch = crate::CaveVisibilityScratch::default();
    let mut visible = crate::CaveVisibleSet::default();
    // Updates as frames do until removals no longer keep an older, larger result on screen.
    let mut settle = |stream: &WorldStream, visible: &mut crate::CaveVisibleSet| {
        for _ in 0..32 {
            let camera = SubChunkKey::new(0, 0, -3, 0);
            let mut replacement = crate::CaveVisibleSet::default();
            if stream.update_cave_visible_sub_chunks(
                camera,
                &mut rebuild,
                &mut scratch,
                visible,
                &mut replacement,
            ) {
                *visible = replacement;
            }
        }
        assert!(scratch.is_exact());
    };
    settle(&stream, &mut visible);
    assert!(visible.contains(&ground(9)));

    stream.set_full_detail_radius(Some(1));
    test_time::eventually("the outgoing summaries", || {
        stream.dispatch_far_summaries();
        stream.drain_far_summaries(&mut Vec::new());
        stream.far_handoffs().count() == 6
    });
    for x in 4..9 {
        stream.finish_far_handoff(ChunkKey::new(0, x, 0));
    }
    assert!(!stream.has_sub_chunk_connectivity(SubChunkKey::new(0, 6, -3, 0)));
    settle(&stream, &mut visible);
    assert!(visible.contains(&ground(9)));
    assert!(!visible.contains(&ground(6)), "a covered column is culled");
}

/// Near meshes stay cave-visible until far terrain covers them; then their air leaves the graph.
#[test]
fn a_handoff_keeps_its_air_connected_until_far_terrain_covers_it() {
    let column = ChunkKey::new(0, 5, 0);
    let connected = |stream: &WorldStream| {
        stream
            .residency
            .resident
            .column(column)
            .filter(|key| stream.has_sub_chunk_connectivity(**key))
            .count()
    };
    let mut stream = delivered_handoff();
    let air = connected(&stream);
    assert!(air > 1);
    stream.finish_far_handoff(column);
    assert_eq!(connected(&stream), 0);

    let mut stream = delivered_handoff();
    assert_eq!(connected(&stream), air);
    stream.evict_column(column);
    assert_eq!(
        stream.residency.connectivity.len(),
        air,
        "column 0 keeps its air"
    );
}
