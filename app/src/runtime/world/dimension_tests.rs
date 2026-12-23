use super::*;
use crate::runtime::world::ClientWorld;
use bevy::prelude::{App, Update};
use client_presentation::environment::WorldClock;
use protocol::ChangeDimensionEvent;
use std::time::Duration;

#[test]
fn dimension_start_progresses_without_a_window_but_done_waits_for_server_and_terrain() {
    let clock = WorldClock::default();
    let session = clock.session_generation();
    let mut world = ClientWorld {
        stream: Some(chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 1,
            local_player_runtime_id: 42,
            local_player_unique_id: 42,
            player_position: [8.0, 64.0, 8.0],
            world_spawn_position: [8, 64, 8],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        })),
        ..ClientWorld::default()
    };
    world.dimension_transfer.begin(
        session,
        11,
        ChangeDimensionEvent {
            dimension: 1,
            loading_screen_id: Some(91),
            ..Default::default()
        },
        42,
        true,
        Duration::ZERO,
    );
    let position = world
        .stream
        .as_ref()
        .unwrap()
        .resolved_server_position()
        .position;
    assert!(
        !world
            .stream
            .as_ref()
            .unwrap()
            .dimension_transfer_ready(position)
    );
    assert!(
        !world
            .stream
            .as_ref()
            .unwrap()
            .dimension_transfer_presentable(position)
    );
    let (network, _queue_guard) = NetworkHandle::<PackApplication>::with_command_capacity(2);
    let mut app = App::new();
    app.insert_resource(world)
        .init_resource::<crate::runtime::shutdown::FatalError>()
        .insert_resource(network)
        .insert_resource(clock)
        .init_resource::<bevy::prelude::Time<bevy::time::Real>>()
        .add_systems(Update, advance_dimension_transfer);
    app.update();
    let transfer = &app.world().resource::<ClientWorld>().dimension_transfer;
    assert!(transfer.waiting_for_switch());
    assert!(transfer.active(), "presentation still holds local movement");
    assert_eq!(
        app.world()
            .resource::<NetworkHandle<PackApplication>>()
            .pending_command_count(),
        1
    );
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .dimension_transfer
        .acknowledge(11);
    app.update();
    assert_eq!(
        app.world()
            .resource::<NetworkHandle<PackApplication>>()
            .pending_command_count(),
        1
    );
    assert!(
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .dimension_transfer
            .take_presentation_reset(),
        "no frame has presented the restart yet"
    );
}
