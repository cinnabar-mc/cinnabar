use super::*;
use protocol::{WorldClockDefinition, WorldClockState, WorldClockUpdateEvent};

#[test]
fn named_clock_rows_keep_packet_fifo_and_survive_dimension_changes() {
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let initialize = WorldClockUpdateEvent::Initialize(WorldClockDefinition {
        id: 31,
        time: 6_000,
        paused: false,
    });
    let other = WorldClockUpdateEvent::Initialize(WorldClockDefinition {
        id: 32,
        time: 18_000,
        paused: true,
    });
    let sync = WorldClockUpdateEvent::Sync(WorldClockState {
        id: 31,
        time: 12_000,
        paused: true,
    });
    stream
        .submit(1, WorldEvent::WorldClocks(vec![initialize, other]))
        .expect("initialize clocks");
    stream
        .submit(2, WorldEvent::SetTime(SetTimeEvent { time: -1 }))
        .expect("legacy time");
    stream
        .submit(3, WorldEvent::WorldClocks(vec![sync]))
        .expect("clock state");
    let controls = stream.take_committed_controls();
    assert_eq!(
        controls,
        vec![
            CommittedControlEvent::WorldClocks {
                sequence: 1,
                update: initialize
            },
            CommittedControlEvent::WorldClocks {
                sequence: 1,
                update: other
            },
            CommittedControlEvent::SetTime {
                sequence: 2,
                update: SetTimeEvent { time: -1 }
            },
            CommittedControlEvent::WorldClocks {
                sequence: 3,
                update: sync
            },
        ]
    );
    assert!(stream.mesh.mesh_jobs.pending.is_empty());
    assert!(stream.mesh.mesh_changes.is_empty());
    stream
        .submit(
            4,
            WorldEvent::ChangeDimension(ChangeDimensionEvent {
                dimension: 1,
                position: [0.0; 3],
                ..Default::default()
            }),
        )
        .expect("dimension change");
    stream
        .submit(5, WorldEvent::WorldClocks(vec![sync]))
        .expect("clock remains session-scoped");
    assert!(matches!(
        stream.take_committed_controls().last(),
        Some(CommittedControlEvent::WorldClocks { sequence: 5, update }) if *update == sync
    ));
}

/// A large clock packet uses one bounded slot even when a partial drain restores its tail.
#[test]
fn clock_packet_larger_than_control_capacity_round_trips_in_order() {
    let mut stream = block_entity_visual_stream();
    let updates = (0..=client_world::COMMITTED_CONTROL_CAPACITY as u64)
        .map(|id| {
            WorldClockUpdateEvent::Sync(WorldClockState {
                id,
                time: 0,
                paused: false,
            })
        })
        .collect::<Vec<_>>();
    stream
        .submit(1, WorldEvent::WorldClocks(updates.clone()))
        .unwrap();
    stream
        .submit(2, WorldEvent::NetworkStackLatency(3))
        .unwrap();
    let rows = stream.take_committed_controls();
    assert_eq!(rows.len(), updates.len() + 1);
    for (row, update) in rows.iter().zip(updates) {
        assert_eq!(
            *row,
            CommittedControlEvent::WorldClocks {
                sequence: 1,
                update
            }
        );
    }
    stream.restore_committed_controls(rows.iter().copied().skip(1));
    assert_eq!(stream.take_committed_controls(), rows[1..]);
}
