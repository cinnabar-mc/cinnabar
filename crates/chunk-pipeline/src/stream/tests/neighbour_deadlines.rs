use super::*;

const STEP: Duration = Duration::from_millis(100);

/// The ground section whose mesh waits on the columns around the origin.
const WAITING: SubChunkKey = SubChunkKey::new(0, 0, 0, 0);

/// An empty stream whose publisher scope covers sixteen chunks around the origin.
fn published_stream() -> WorldStream {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream.publisher.cohort = Some(ViewCohort::from_publisher(0, [0, 0, 0], 256));
    stream
}

/// Delivers a whole column at a simulated time, in the order the real commit does.
fn deliver(stream: &mut WorldStream, x: i32, z: i32, now: Instant) {
    let column = ChunkKey::new(0, x, z);
    stream.record_column_arrival(column, now);
    stream.residency.loaded_columns.insert(column);
}

/// Data outside a missing neighbour's local cohort cannot renew its deadline.
#[test]
fn unrelated_arrivals_do_not_renew_neighbour_deadlines() {
    let (mut stream, key) = stream_with_one_expected_sub_chunk();
    let missing = SubChunkKey::new(key.dimension, key.x + 1, key.y, key.z);
    let deadline = stream.retention.unsent_column_deadlines[&missing.chunk()];
    stream.record_column_arrival(ChunkKey::new(0, 8, 8), deadline);
    assert!(!stream.sub_chunk_is_due(missing, deadline));
    stream.record_column_arrival(key.chunk(), deadline);
    assert!(!stream.sub_chunk_is_due(missing, deadline));
    assert!(
        stream.sub_chunk_is_due(key, deadline),
        "an explicit request still blocks"
    );
}

/// A chunk beside a void gap meshes one grace after its surroundings, however long the server
/// keeps streaming elsewhere in the published view.
#[test]
fn void_gap_releases_its_neighbour_while_distant_columns_stream() {
    let mut stream = published_stream();
    let start = Instant::now();
    for x in -1..=3 {
        for z in -2..=2 {
            if (x, z) != (1, 0) {
                deliver(&mut stream, x, z, start);
            }
        }
    }
    for step in 0..=20 {
        let elapsed = STEP * step;
        deliver(&mut stream, -6, step as i32 - 10, start + elapsed);
        assert_eq!(
            stream.mesh_neighbour_is_due(WAITING, start + elapsed),
            elapsed < UNSENT_COLUMN_GRACE,
            "{elapsed:?} after the gap's surroundings arrived"
        );
    }
}

/// A chunk on the edge of the server's sent radius stops waiting once delivery along that edge
/// has moved past it.
#[test]
fn sent_radius_edge_releases_its_chunk_while_the_edge_streams_on() {
    let mut stream = published_stream();
    let start = Instant::now();
    let deliver_row = |stream: &mut WorldStream, z, now| {
        for x in -2..=0 {
            deliver(stream, x, z, now);
        }
    };
    for z in -2..=0 {
        deliver_row(&mut stream, z, start);
    }
    // Row 3 is the last within reach of (1, 1), the furthest unsent neighbour.
    let released = STEP * 3 + UNSENT_COLUMN_GRACE;
    for step in 1..=15 {
        let elapsed = STEP * step;
        deliver_row(&mut stream, step as i32, start + elapsed);
        assert_eq!(
            stream.mesh_neighbour_is_due(WAITING, start + elapsed),
            elapsed < released,
            "{elapsed:?} after the edge started streaming"
        );
    }
}

/// Slow delivery around a chunk holds its mesh until the last neighbour arrives, so it builds
/// once, and that arrival releases it at once.
#[test]
fn neighbours_arriving_within_the_wait_coalesce_into_one_mesh() {
    let mut stream = published_stream();
    let mut now = Instant::now();
    deliver(&mut stream, 0, 0, now);
    for (x, z) in [
        (-1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (-1, 1),
        (1, -1),
        (1, 1),
        (1, 0),
    ] {
        now += UNSENT_COLUMN_GRACE - STEP;
        assert!(
            stream.mesh_neighbour_is_due(WAITING, now),
            "meshed before ({x}, {z}) arrived"
        );
        deliver(&mut stream, x, z, now);
    }
    assert!(!stream.mesh_neighbour_is_due(WAITING, now));
}

/// Only a column's first arrival is progress: re-sending it, loaded or still requested, cannot
/// prolong a neighbour's wait.
#[test]
fn resent_columns_do_not_renew_neighbour_deadlines() {
    let (mut stream, requested) = stream_with_one_expected_sub_chunk();
    let missing = SubChunkKey::new(0, 1, requested.y, 0);
    let start = Instant::now();
    deliver(&mut stream, 2, 0, start);
    let deadline = start + UNSENT_COLUMN_GRACE;
    assert!(stream.sub_chunk_is_due(missing, deadline - STEP));
    for column in [ChunkKey::new(0, 2, 0), requested.chunk()] {
        stream.record_column_arrival(column, deadline - STEP);
    }
    assert!(!stream.sub_chunk_is_due(missing, deadline));
}
