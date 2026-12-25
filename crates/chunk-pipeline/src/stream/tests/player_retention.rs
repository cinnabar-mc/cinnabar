use super::*;

#[test]
fn chunk_grid_retention_follows_player_outside_the_publisher_scope() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.5, 70.0, 0.5],
        world_spawn_position: [0, 70, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream.submit(1, WorldEvent::ChunkRadiusUpdated(8)).unwrap();

    // Two columns loaded within the grid around the origin.
    let near = ChunkKey::new(0, 2, 0);
    let slack_edge = ChunkKey::new(0, 10, 0);
    stream.residency.loaded_columns.insert(near);
    stream.residency.loaded_columns.insert(slack_edge);

    // A publisher update never drives retention by itself: both loaded columns
    // survive it even though its tiny active radius sits thousands of blocks away.
    stream
        .submit(
            2,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [2_000, 70, 2_000],
                radius_blocks: 16,
            }),
        )
        .unwrap();
    assert!(stream.tracked_columns().contains(&near));
    assert!(stream.tracked_columns().contains(&slack_edge));

    // Moving the local player recenters the grid on its chunk (20, 0). `near`
    // leaves the grid; `slack_edge` survives at exactly Chebyshev radius + 2.
    // Neither column is in the far publisher scope, so the player grid decides.
    assert!(stream.retain_local([325.0, 70.0, 0.5]));
    assert!(!stream.tracked_columns().contains(&near));
    assert!(stream.tracked_columns().contains(&slack_edge));
}

#[test]
fn retention_keeps_publisher_scope_columns_the_server_will_not_resend() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.5, 70.0, 0.5],
        world_spawn_position: [0, 70, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(12))
        .unwrap();
    stream
        .submit(
            2,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [29, 112, 29],
                radius_blocks: 192,
            }),
        )
        .unwrap();

    // From the packet dump: the server published chunk (1, 1) with a 12-chunk
    // radius, and the Lumine freecam moved local physics to chunk (8, -1).
    // Column (-4, 10) sits 16.28 chunks from the camera, just outside its
    // 16.23-chunk view, but inside the published scope. The server sent it once
    // at join and never again, so evicting it leaves a permanent hole.
    let published = ChunkKey::new(0, -4, 10);
    let stale = ChunkKey::new(0, -20, 10);
    assert!(!chunk_in_view(12, [published.x, published.z], [8, -1]));
    assert!(stream.column_is_active(published));
    stream.residency.loaded_columns.insert(published);
    stream.residency.loaded_columns.insert(stale);

    assert!(stream.retain_local([128.5, 70.0, -15.9]));
    assert!(stream.tracked_columns().contains(&published));
    assert!(!stream.tracked_columns().contains(&stale));
}

#[test]
fn retention_keeps_publisher_scope_requests_before_the_flush() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.5, 70.0, 0.5],
        world_spawn_position: [0, 70, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream.submit(1, WorldEvent::ChunkRadiusUpdated(2)).unwrap();
    stream
        .submit(
            2,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [0, 70, 0],
                radius_blocks: 32,
            }),
        )
        .unwrap();
    stream.budget.between_frames_service = true;

    let published = ChunkKey::new(0, 2, 0);
    let dropped = ChunkKey::new(0, 10, 10);
    stream.enqueue_request(published, 0, 1, None);
    stream.enqueue_request(dropped, 0, 1, None);

    assert!(stream.retain_local([320.5, 70.0, 0.5]));
    assert!(stream.requests.requested.contains_key(&published));
    assert!(!stream.requests.requested.contains_key(&dropped));
}

#[test]
fn shrinking_confirmed_radius_evicts_columns_that_leave_the_grid() {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.5, 70.0, 0.5],
        world_spawn_position: [0, 70, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    stream.submit(1, WorldEvent::ChunkRadiusUpdated(8)).unwrap();

    let inner = ChunkKey::new(0, 3, 0);
    let outer = ChunkKey::new(0, 9, 0);
    stream.residency.loaded_columns.insert(inner);
    stream.residency.loaded_columns.insert(outer);

    // A newly confirmed, smaller radius re-evaluates retention around the player.
    // The grid view distance becomes 3, so columns survive to Chebyshev radius +
    // 2 == 4: `inner` stays, `outer` is evicted.
    stream.submit(2, WorldEvent::ChunkRadiusUpdated(2)).unwrap();
    assert!(stream.tracked_columns().contains(&inner));
    assert!(!stream.tracked_columns().contains(&outer));
}
