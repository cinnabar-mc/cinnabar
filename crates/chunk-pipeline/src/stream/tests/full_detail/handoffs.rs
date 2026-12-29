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

fn section(x: i32, y: i32) -> SubChunkKey {
    SubChunkKey::new(0, x, y, 0)
}

/// The only section of each column in [`handing_over_row`] holding terrain.
fn ground(x: i32) -> SubChunkKey {
    section(x, -4)
}

/// Publishes due removals, then acknowledges the column's outstanding changes except `held`, as
/// the renderer does once it has uploaded a mesh, or given one up after its fade.
fn acknowledge(stream: &mut WorldStream, x: i32, held: Option<SubChunkKey>) {
    stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, 512);
    stream.take_mesh_changes();
    let now = Instant::now();
    for key in (-4..20).map(|y| section(x, y)) {
        let dirty = stream.mesh.revisions.dirty(key);
        if let Some((revision, since)) = dirty.map(|dirty| (dirty.revision, dirty.since))
            && Some(key) != held
        {
            stream.acknowledge_mesh_upload(key, revision, since, now);
        }
    }
}

/// Ten drawn columns whose last six are handing over with their summaries delivered. `held` has
/// not been uploaded yet.
fn handing_over_row(held: Option<SubChunkKey>) -> WorldStream {
    let mut stream = stream();
    for x in 0..=9 {
        stream
            .submit(x as u64 + 1, inline_block_entity_event(x, 7, Vec::new()))
            .unwrap();
    }
    complete_pending_decode_jobs(&mut stream);
    for x in 0..=9 {
        stream.set_connectivity(ground(x), Some(::meshing::FaceConnectivity::none()));
        acknowledge(&mut stream, x, held);
    }
    stream.set_full_detail_radius(Some(1));
    test_time::eventually("the outgoing summaries", || {
        stream.dispatch_far_summaries();
        stream.drain_far_summaries(&mut Vec::new());
        stream.far_handoffs().count() == 6
    });
    stream
}

/// Hands columns over to far terrain, which then draws them alone.
fn finish_handoffs(stream: &mut WorldStream, columns: std::ops::Range<i32>) {
    for x in columns {
        stream.finish_far_handoff(ChunkKey::new(0, x, 0));
        acknowledge(stream, x, None);
    }
}

/// What the renderer's cave culling shows, updated as frames do.
struct Shown {
    rebuild: crate::CaveVisibilityRebuild,
    scratch: crate::CaveVisibilityScratch,
    visible: crate::CaveVisibleSet,
}

impl Shown {
    fn new() -> Self {
        Self {
            rebuild: crate::CaveVisibilityRebuild::synchronous(),
            scratch: Default::default(),
            visible: Default::default(),
        }
    }

    /// Updates until removals no longer keep an older, larger result on screen.
    fn settle(&mut self, stream: &WorldStream, camera: SubChunkKey) {
        for _ in 0..32 {
            let mut replacement = crate::CaveVisibleSet::default();
            if stream.update_cave_visible_sub_chunks(
                camera,
                &mut self.rebuild,
                &mut self.scratch,
                &mut self.visible,
                &mut replacement,
            ) {
                self.visible = replacement;
            }
        }
        assert!(self.scratch.is_exact());
    }

    /// Columns of [`handing_over_row`] whose terrain is shown.
    fn columns(&self) -> Vec<i32> {
        (0..=9)
            .filter(|x| self.visible.contains(&ground(*x)))
            .collect()
    }
}

/// Far terrain can cover the columns between the player and a handover first. The meshes behind
/// that gap have no other drawer, so they stay visible although no path reaches them.
#[test]
fn a_handoff_cut_off_from_the_camera_stays_visible() {
    let mut stream = handing_over_row(None);
    let mut shown = Shown::new();
    shown.settle(&stream, section(0, -3));
    assert_eq!(shown.columns(), Vec::from_iter(0..=9));

    finish_handoffs(&mut stream, 4..9);
    assert!(!stream.has_sub_chunk_connectivity(section(6, -3)));
    shown.settle(&stream, section(0, -3));
    assert_eq!(
        shown.columns(),
        [0, 1, 2, 3, 9],
        "covered columns are culled"
    );

    // A search on its own knows nothing of the renderer, whatever its buffer held before.
    let camera = section(0, -3);
    stream.cave_visible_sub_chunks_into(camera, &mut shown.scratch, &mut shown.visible);
    assert_eq!(shown.columns(), [0, 1, 2, 3]);
}

/// A column that comes back mid-fade is still drawn from its old mesh, whose matrix left the graph
/// with it. It stays visible until the new mesh has replaced both.
#[test]
fn a_column_returning_while_it_fades_stays_visible() {
    for unlimited in [false, true] {
        let mut stream = handing_over_row(None);
        finish_handoffs(&mut stream, 4..9);
        let column = ChunkKey::new(0, 9, 0);
        stream.finish_far_handoff(column);
        // The renderer holds the removal back until the fade ends.
        stream.dispatch_mesh_jobs_with_limits([0.0; 3], 0, 512);
        stream.take_mesh_changes();
        if unlimited {
            stream.set_full_detail_radius(None);
        } else {
            stream.retention.local_player_chunk = Some(ChunkKey::new(0, 8, 0));
            stream.reevaluate_full_detail();
        }
        assert!(!stream.has_pending_full_detail() && stream.wants_mesh(column));
        assert!(!stream.has_sub_chunk_connectivity(ground(9)));
        let mut shown = Shown::new();
        shown.settle(&stream, section(8, -3));
        assert!(shown.columns().contains(&9), "unlimited {unlimited}");

        stream.set_connectivity(ground(9), Some(::meshing::FaceConnectivity::none()));
        acknowledge(&mut stream, 9, None);
        assert!(!stream.leaving_columns().contains(column));
        shown.settle(&stream, section(8, -3));
        assert!(shown.columns().contains(&9), "now by its own search");
    }
}

/// The renderer draws a withdrawn mesh until it has faded, and only then acknowledges its removal.
#[test]
fn a_withdrawn_mesh_stays_visible_until_the_renderer_gives_it_up() {
    for evicted in [false, true] {
        let mut stream = handing_over_row(None);
        finish_handoffs(&mut stream, 4..9);
        let column = ChunkKey::new(0, 9, 0);
        if evicted {
            stream.evict_column(column);
        } else {
            stream.finish_far_handoff(column);
        }
        let mut shown = Shown::new();
        shown.settle(&stream, section(0, -3));
        assert_eq!(
            shown.columns(),
            [0, 1, 2, 3, 9],
            "fading, evicted {evicted}"
        );
        acknowledge(&mut stream, 9, Some(ground(9)));
        shown.settle(&stream, section(0, -3));
        assert_eq!(shown.columns(), [0, 1, 2, 3, 9], "one mesh still fading");

        acknowledge(&mut stream, 9, None);
        shown.settle(&stream, section(0, -3));
        assert_eq!(shown.columns(), [0, 1, 2, 3], "retired, evicted {evicted}");
    }
}

/// A camera left above a cut-off handover reaches its own air only, which proves nothing about
/// the terrain around the player.
#[test]
fn a_camera_above_a_cut_off_handoff_hides_no_near_terrain() {
    let mut stream = handing_over_row(None);
    finish_handoffs(&mut stream, 4..8);
    let camera = section(9, -3);
    assert!(stream.has_sub_chunk_connectivity(camera));
    let mut shown = Shown::new();
    shown.settle(&stream, camera);
    assert_eq!(shown.columns(), [0, 1, 2, 3, 8, 9]);
}

/// A mesh first uploaded during its column's handover is shown from its first frame, before the
/// renderer acknowledges it.
#[test]
fn a_mesh_arriving_during_a_cut_off_handoff_is_visible() {
    let mut stream = handing_over_row(Some(ground(9)));
    finish_handoffs(&mut stream, 4..9);
    let mut shown = Shown::new();
    shown.settle(&stream, section(0, -3));
    assert!(!stream.mesh.sections.is_presented(ground(9)));
    assert_eq!(shown.columns(), [0, 1, 2, 3, 9]);
    acknowledge(&mut stream, 9, None);
    assert!(stream.mesh.sections.is_presented(ground(9)));
    shown.settle(&stream, section(0, -3));
    assert_eq!(shown.columns(), [0, 1, 2, 3, 9]);
}

/// A handover the player walks back to is ordinary near terrain again: what no path reaches is
/// hidden, not kept from its time on the way out. Neither the camera nor the graph changes, so
/// nothing else asks for a new search.
#[test]
fn a_reentered_handoff_is_culled_again() {
    let mut stream = handing_over_row(None);
    // Rock two sections deep hides the ground from the air above it.
    for (x, y) in (0..=9).flat_map(|x| [(x, -3), (x, -2)]) {
        let rock = ::meshing::FaceConnectivity::none();
        stream.set_connectivity(section(x, y), Some(rock));
    }
    let camera = section(3, -1);
    let mut shown = Shown::new();
    shown.settle(&stream, camera);
    assert_eq!(shown.columns(), Vec::from_iter(4..=9), "handing over");

    let sections = stream.residency.connectivity.len();
    stream.retention.local_player_chunk = Some(ChunkKey::new(0, 6, 0));
    stream.reevaluate_full_detail();
    // The renderer has the returning columns' refreshed meshes.
    for x in 4..=9 {
        acknowledge(&mut stream, x, None);
    }
    assert_eq!(stream.residency.connectivity.len(), sections);
    shown.settle(&stream, camera);
    assert_eq!(shown.columns(), [0, 1, 2], "only those now leaving");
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
