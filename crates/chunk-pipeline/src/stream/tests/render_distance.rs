use super::*;

fn stream() -> WorldStream {
    WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    })
}

fn submit_publisher(stream: &mut WorldStream, sequence: u64, radius_blocks: u32) {
    stream
        .submit(
            sequence,
            WorldEvent::PublisherUpdate(PublisherUpdateEvent {
                center: [0; 3],
                radius_blocks,
            }),
        )
        .expect("admit publisher update");
}

#[test]
fn confirmed_chunk_radius_keeps_fog_independent_of_publisher_shrink() {
    let mut stream = stream();
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(8))
        .expect("admit confirmed chunk radius");
    submit_publisher(&mut stream, 2, 128);
    assert_eq!(stream.render_distance_blocks(), 128.0);

    submit_publisher(&mut stream, 3, 32);

    assert_eq!(stream.render_distance_blocks(), 128.0);
    assert_eq!(stream.publisher.radius_blocks, Some(32));
    assert_eq!(stream.publisher.radius_chunks, Some(2));
    assert_eq!(stream.active_radius_chunks(), 2);
    assert_eq!(stream.publisher.epoch, 2);
    assert_eq!(stream.committed_view_cohort().unwrap().radius, 2);
}

#[test]
fn confirmed_chunk_radius_changes_and_bounds_fog_distance() {
    let mut stream = stream();
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(8))
        .expect("admit initial confirmed chunk radius");
    assert_eq!(stream.render_distance_blocks(), 128.0);

    stream
        .submit(2, WorldEvent::ChunkRadiusUpdated(4))
        .expect("admit smaller confirmed chunk radius");
    assert_eq!(stream.render_distance_blocks(), 64.0);

    stream
        .submit(3, WorldEvent::ChunkRadiusUpdated(i32::MAX))
        .expect("admit oversized confirmed chunk radius");
    assert_eq!(
        stream.render_distance_blocks(),
        (super::MAX_VIEW_RADIUS_CHUNKS * 16) as f32
    );

    submit_publisher(&mut stream, 4, 128);
    stream
        .submit(5, WorldEvent::ChunkRadiusUpdated(0))
        .expect("admit zero confirmed chunk radius");
    assert_eq!(stream.render_distance_blocks(), 0.0);
}

#[test]
fn invalid_confirmed_radius_does_not_change_fog_distance() {
    let mut stream = stream();
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(8))
        .expect("admit valid confirmed chunk radius");
    let invalid_before = stream.stats().normalization_reasons.invalid_chunk_radii;

    stream
        .submit(2, WorldEvent::ChunkRadiusUpdated(-1))
        .expect("sequence semantically invalid chunk radius");

    assert_eq!(stream.render_distance_blocks(), 128.0);
    assert_eq!(
        stream.stats().normalization_reasons.invalid_chunk_radii,
        invalid_before + 1
    );
}

#[test]
fn absent_confirmed_radius_preserves_existing_fallbacks() {
    let mut stream = stream();
    assert_eq!(
        stream.render_distance_blocks(),
        (render_api::UNGRANTED_VIEW_RADIUS_CHUNKS * 16) as f32
    );

    submit_publisher(&mut stream, 1, 32);
    assert_eq!(stream.render_distance_blocks(), 32.0);
}

/// The player's setting sets the render distance whether the server grants less or more.
#[test]
fn requested_radius_sets_render_distance_whatever_the_server_grants() {
    let mut stream = stream();
    stream.set_requested_radius(12);
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(4))
        .expect("admit a smaller granted radius");
    assert_eq!(stream.render_distance_blocks(), 192.0);

    stream
        .submit(2, WorldEvent::ChunkRadiusUpdated(16))
        .expect("admit a larger granted radius");
    stream.set_requested_radius(6);
    assert_eq!(stream.render_distance_blocks(), 96.0);
}

/// Retention keeps the wider radius: what the player asked for beyond a smaller grant, and every
/// column a larger grant still counts as sent.
#[test]
fn retention_keeps_the_wider_of_the_requested_and_granted_radius() {
    let mut stream = stream();
    let column = ChunkKey::new(0, 6, 0);
    stream.residency.loaded_columns.insert(column);
    stream.set_requested_radius(8);
    stream
        .submit(1, WorldEvent::ChunkRadiusUpdated(2))
        .expect("admit a smaller granted radius");
    assert!(
        stream.tracked_columns().contains(&column),
        "the player asked for 8"
    );

    stream
        .submit(2, WorldEvent::ChunkRadiusUpdated(8))
        .expect("admit a larger granted radius");
    stream.set_requested_radius(2);
    assert!(
        stream.tracked_columns().contains(&column),
        "the server still counts it sent"
    );

    stream
        .submit(3, WorldEvent::ChunkRadiusUpdated(2))
        .expect("admit a shrunk granted radius");
    assert!(!stream.tracked_columns().contains(&column));
}

/// A server can send the requested view before either radius notification.
#[test]
fn early_columns_survive_until_the_requested_view_moves() {
    let mut stream = stream();
    let radius = i32::from(render_api::MAX_DEVICE_VIEW_DISTANCE_CHUNKS);
    stream.set_requested_radius(radius);
    let early = ChunkKey::new(0, 80, 0);
    let requested = ChunkKey::new(0, 81, 0);
    stream.submit(1, inline_air_event(early.x)).unwrap();
    stream
        .submit(
            2,
            request_level_chunk_event(
                0,
                requested.x,
                0,
                LevelChunkMode::LimitedRequests { highest: 1 },
                1,
            ),
        )
        .unwrap();
    stream.submit(3, inline_air_event(150)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().is_chunk_loaded(early));
    assert!(
        !stream
            .authority
            .terrain()
            .is_chunk_loaded(ChunkKey::new(0, 150, 0))
    );
    assert_eq!(stream.pop_next_request().unwrap().chunk, requested);
    submit_publisher(&mut stream, 4, 32);
    let key = SubChunkKey::from_chunk(requested, -4);
    apply_sub_chunk_result(&mut stream, key, PreparedSubChunkResult::AllAir);
    stream
        .submit(5, WorldEvent::ChunkRadiusUpdated(radius))
        .unwrap();
    assert!(stream.authority.terrain().is_chunk_loaded(early));
    assert!(stream.authority.terrain().is_chunk_loaded(requested));
    stream.retain_local([-1600.0, 64.0, 0.0]);
    assert!(!stream.tracked_columns().contains(&early));
    assert!(!stream.tracked_columns().contains(&requested));
}

/// Moving before the grant must not accumulate provisional views.
#[test]
fn early_columns_are_bounded_without_a_radius_grant() {
    let mut stream = stream();
    let radius = i32::from(render_api::MAX_DEVICE_VIEW_DISTANCE_CHUNKS);
    stream.set_requested_radius(radius);
    stream.submit(1, inline_air_event(0)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.retain_local([3200.0, 64.0, 0.0]));
    assert!(stream.tracked_columns().is_empty());
    stream.submit(2, inline_air_event(200)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(
        stream
            .authority
            .terrain()
            .is_chunk_loaded(ChunkKey::new(0, 200, 0))
    );
}

/// Initial network ingress can precede both the settings system and the server grant.
#[test]
fn early_columns_before_settings_are_reconciled_with_server_interest() {
    let mut stream = stream();
    let x = i32::from(render_api::MAX_DEVICE_VIEW_DISTANCE_CHUNKS) - 1;
    let early = ChunkKey::new(0, x, 0);
    stream.submit(1, inline_air_event(x)).unwrap();
    stream.submit(2, inline_air_event(x * 2)).unwrap();
    complete_pending_decode_jobs(&mut stream);
    assert!(stream.authority.terrain().is_chunk_loaded(early));
    assert!(
        !stream
            .authority
            .terrain()
            .is_chunk_loaded(ChunkKey::new(0, x * 2, 0))
    );
    stream.submit(3, WorldEvent::ChunkRadiusUpdated(8)).unwrap();
    assert!(!stream.tracked_columns().contains(&early));
}
