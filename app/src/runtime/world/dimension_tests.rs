use super::*;
use crate::runtime::network::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use protocol::Packet;

fn transfer(id: Option<u32>) -> DimensionTransfer {
    let mut transfer = DimensionTransfer::default();
    transfer.begin(
        7,
        11,
        ChangeDimensionEvent {
            dimension: 1,
            position: [8.0, 64.0, 8.0],
            loading_screen_id: id,
            ..Default::default()
        },
        42,
        true,
        Duration::ZERO,
    );
    transfer
}

fn collect(transfer: &mut DimensionTransfer) -> Vec<Packet> {
    collect_at(transfer, Duration::ZERO, true)
}

fn collect_at(
    transfer: &mut DimensionTransfer,
    now: Duration,
    destination_ready: bool,
) -> Vec<Packet> {
    let mut packets = Vec::new();
    transfer
        .send_before_presentation(now, destination_ready, |packet| {
            packets.push(packet);
            Ok(())
        })
        .unwrap();
    packets
}

fn phase(transfer: &DimensionTransfer) -> TransferPhase {
    transfer.active.as_ref().unwrap().phase
}

/// Supersedes a transfer without replacing its local player or session.
fn replace_transfer(transfer: &mut DimensionTransfer, epoch: u64, id: Option<u32>) {
    transfer.begin(
        7,
        epoch,
        ChangeDimensionEvent {
            dimension: 2,
            loading_screen_id: id,
            ..Default::default()
        },
        42,
        true,
        Duration::from_secs(1),
    );
}

/// A respawn into another dimension arrives while the player is dead; vanilla then shows no
/// dimension loading screen, so no Start or End report reaches a server that never expects one.
#[test]
fn transfer_while_dead_sends_only_the_dimension_acknowledgement() {
    let mut transfer = DimensionTransfer::default();
    transfer.begin(
        7,
        11,
        ChangeDimensionEvent {
            dimension: 0,
            position: [0.0, 32_767.0, 0.0],
            ..Default::default()
        },
        42,
        false,
        Duration::ZERO,
    );
    assert!(collect(&mut transfer).is_empty(), "no loading-screen start");
    transfer.acknowledge(11);
    assert_eq!(
        collect(&mut transfer),
        [protocol::dimension_change_done_packet(42)]
    );
    assert!(
        transfer
            .complete_with(|packet| panic!("unexpected {packet:?}"))
            .unwrap()
    );
    assert!(!transfer.active());
}

/// A replacement updates an active screen without another start report.
#[test]
fn overlapping_dimension_transfers_keep_one_loading_screen() {
    for id in [None, Some(0), Some(88)] {
        let mut transfer = transfer(Some(77));
        assert_eq!(collect(&mut transfer).len(), 1);
        replace_transfer(&mut transfer, 12, id);
        assert!(collect(&mut transfer).is_empty());
        transfer.acknowledge(12);
        assert_eq!(
            collect(&mut transfer),
            [protocol::dimension_change_done_packet(42)]
        );
        transfer
            .complete_with(|packet| {
                assert_eq!(
                    packet,
                    protocol::loading_screen_packet(LoadingScreenPhase::End, id.or(Some(77)))
                );
                Ok(())
            })
            .unwrap();
    }
}

/// Only the final pending replacement can change an already-active screen's ID.
#[test]
fn pending_dimension_replacements_coalesce_before_loading_updates() {
    let mut active = transfer(Some(77));
    collect(&mut active);
    replace_transfer(&mut active, 12, Some(88));
    replace_transfer(&mut active, 13, None);
    assert!(collect(&mut active).is_empty());
    active.acknowledge(13);
    collect(&mut active);
    active
        .complete_with(|packet| {
            assert_eq!(
                packet,
                protocol::loading_screen_packet(LoadingScreenPhase::End, Some(77))
            );
            Ok(())
        })
        .unwrap();

    let mut unstarted = transfer(Some(77));
    replace_transfer(&mut unstarted, 12, None);
    assert_eq!(
        collect(&mut unstarted),
        [protocol::loading_screen_packet(
            LoadingScreenPhase::Start,
            None
        )]
    );
}

#[test]
fn dimension_done_waits_for_start_server_and_terrain_then_keeps_loading_until_presentation_end() {
    let mut transfer = transfer(Some(0));
    assert!(transfer.take_presentation_reset());
    assert!(!transfer.take_presentation_reset());
    assert!(
        !transfer
            .complete_with(|_| panic!("End before switch"))
            .unwrap()
    );
    assert_eq!(
        collect(&mut transfer),
        [protocol::loading_screen_packet(
            LoadingScreenPhase::Start,
            Some(0)
        )]
    );
    assert_eq!(phase(&transfer), TransferPhase::AwaitServerAck);
    assert!(collect(&mut transfer).is_empty());
    transfer.acknowledge(11);
    assert!(collect_at(&mut transfer, Duration::ZERO, false).is_empty());
    assert!(transfer.waiting_for_switch());
    assert_eq!(
        collect(&mut transfer),
        [protocol::dimension_change_done_packet(42)]
    );
    assert!(transfer.active(), "loading remains up after dimension-done");
    assert!(!transfer.waiting_for_switch());
    assert!(
        collect(&mut transfer).is_empty(),
        "dimension-done is sent once"
    );
    let mut end = None;
    assert!(
        transfer
            .complete_with(|packet| {
                end = Some(packet);
                Ok(())
            })
            .unwrap()
    );
    assert_eq!(
        end,
        Some(protocol::loading_screen_packet(
            LoadingScreenPhase::End,
            Some(0)
        ))
    );
    assert!(!transfer.active());
}

#[test]
fn server_acknowledgement_is_epoch_bounded_and_does_not_repeat_control_packets() {
    let mut transfer = transfer(None);
    assert_eq!(
        collect(&mut transfer),
        [protocol::loading_screen_packet(
            LoadingScreenPhase::Start,
            None
        )]
    );
    transfer.acknowledge(10);
    assert_eq!(phase(&transfer), TransferPhase::AwaitServerAck);
    assert!(collect(&mut transfer).is_empty());
    transfer.acknowledge(11);
    transfer.acknowledge(11);
    assert_eq!(phase(&transfer), TransferPhase::AwaitTerrain);
    assert_eq!(
        collect(&mut transfer),
        [protocol::dimension_change_done_packet(42)]
    );
    assert!(collect(&mut transfer).is_empty());
    assert!(
        transfer
            .complete_with(|packet| {
                assert_eq!(
                    packet,
                    protocol::loading_screen_packet(LoadingScreenPhase::End, None)
                );
                Ok(())
            })
            .unwrap()
    );
    transfer.acknowledge(11);
    assert!(!transfer.active(), "late server ack cannot restart loading");
    assert!(collect(&mut transfer).is_empty());
}

#[test]
fn outbound_backpressure_before_start_keeps_both_steps_pending() {
    let mut transfer = transfer(Some(99));
    assert!(matches!(
        transfer.send_before_presentation(Duration::ZERO, true, |packet| Err(
            PacketSendError::Full(packet)
        )),
        Err(PacketSendError::Full(_))
    ));
    assert!(transfer.waiting_for_switch());
    assert!(
        !transfer
            .complete_with(|_| panic!("End before accepted Start and Switch"))
            .unwrap()
    );
    assert_eq!(
        collect(&mut transfer),
        [protocol::loading_screen_packet(
            LoadingScreenPhase::Start,
            Some(99)
        )]
    );
    transfer.acknowledge(11);
    assert_eq!(
        collect(&mut transfer),
        [protocol::dimension_change_done_packet(42)]
    );
}

#[test]
fn outbound_backpressure_retries_each_unsent_step_without_duplicating_accepted_packets() {
    let mut transfer = transfer(Some(99));
    transfer.acknowledge(11);
    let mut packets = collect(&mut transfer);
    assert!(
        transfer.waiting_for_switch(),
        "Start cannot queue Switch in the same update"
    );
    let result = transfer.send_before_presentation(Duration::ZERO, true, |packet| {
        Err(PacketSendError::Full(packet))
    });
    assert!(matches!(result, Err(PacketSendError::Full(_))));
    assert!(transfer.waiting_for_switch());
    packets.extend(collect(&mut transfer));
    assert_eq!(
        packets,
        [
            protocol::loading_screen_packet(LoadingScreenPhase::Start, Some(99)),
            protocol::dimension_change_done_packet(42),
        ]
    );
    assert!(matches!(
        transfer.complete_with(|packet| Err(PacketSendError::Full(packet))),
        Err(PacketSendError::Full(_))
    ));
    assert!(
        transfer.active(),
        "queue saturation cannot clear loading-screen identity"
    );
    assert!(
        transfer
            .complete_with(|packet| {
                packets.push(packet);
                Ok(())
            })
            .unwrap()
    );
    assert_eq!(
        packets.last(),
        Some(&protocol::loading_screen_packet(
            LoadingScreenPhase::End,
            Some(99)
        ))
    );
    assert!(!transfer.active());
}

#[test]
fn session_replacement_and_superseding_transfer_drop_obsolete_loading_identity() {
    let mut transfer = transfer(Some(77));
    collect(&mut transfer);
    transfer.synchronize_session(Some(8));
    assert!(!transfer.active());
    assert!(collect(&mut transfer).is_empty());
    assert!(
        transfer
            .complete_with(|_| panic!("End for replaced session"))
            .unwrap()
    );
    transfer.begin(
        8,
        20,
        ChangeDimensionEvent {
            loading_screen_id: Some(78),
            ..Default::default()
        },
        55,
        true,
        Duration::from_secs(19),
    );
    collect(&mut transfer);
    transfer.begin(
        8,
        21,
        ChangeDimensionEvent {
            loading_screen_id: Some(88),
            ..Default::default()
        },
        56,
        true,
        Duration::from_secs(20),
    );
    transfer.acknowledge(11);
    transfer.acknowledge(20);
    assert_eq!(
        phase(&transfer),
        TransferPhase::AnnounceStart {
            server_acknowledged: false
        }
    );
    assert_eq!(
        collect(&mut transfer),
        [protocol::loading_screen_packet(
            LoadingScreenPhase::Start,
            Some(88)
        )]
    );
    assert!(transfer.waiting_for_switch());
    assert!(collect(&mut transfer).is_empty());
    transfer.acknowledge(21);
    assert_eq!(
        collect(&mut transfer),
        [protocol::dimension_change_done_packet(56)]
    );
    assert!(collect(&mut transfer).is_empty());
    assert!(
        transfer
            .complete_with(|packet| {
                assert_eq!(
                    packet,
                    protocol::loading_screen_packet(LoadingScreenPhase::End, Some(88))
                );
                Ok(())
            })
            .unwrap()
    );
}

#[test]
fn dimension_start_progresses_without_a_window_but_done_waits_for_server_and_terrain() {
    use crate::runtime::world::ClientWorld;
    use bevy::prelude::{App, Update};
    use client_presentation::environment::WorldClock;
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
    assert_eq!(phase(transfer), TransferPhase::AwaitServerAck);
    assert!(transfer.waiting_for_switch());
    assert!(transfer.active(), "presentation still holds local movement");
    assert!(transfer.active.as_ref().unwrap().presentation_pending);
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
}

#[test]
fn server_wait_timeout_defers_one_update_and_still_requires_destination_terrain() {
    let mut transfer = transfer(Some(5));
    assert_eq!(collect(&mut transfer).len(), 1);
    assert!(collect_at(&mut transfer, SERVER_ACK_TIMEOUT, true).is_empty());
    assert_eq!(phase(&transfer), TransferPhase::AwaitServerAck);
    let expired = SERVER_ACK_TIMEOUT + Duration::from_nanos(1);
    assert!(collect_at(&mut transfer, expired, true).is_empty());
    assert_eq!(phase(&transfer), TransferPhase::AwaitTerrain);
    assert!(collect_at(&mut transfer, expired, false).is_empty());
    assert_eq!(
        collect_at(&mut transfer, expired, true),
        [protocol::dimension_change_done_packet(42)]
    );
    assert!(
        transfer.active(),
        "presentation is a separate readiness gate"
    );
}

/// Each update takes at most one step, and a repeated acknowledgement never moves a later one back.
#[test]
fn transfer_phases_advance_one_step_per_update() {
    let mut transfer = transfer(Some(5));
    collect(&mut transfer);
    assert_eq!(phase(&transfer), TransferPhase::AwaitServerAck);
    collect(&mut transfer);
    assert_eq!(phase(&transfer), TransferPhase::AwaitServerAck);
    transfer.acknowledge(11);
    assert_eq!(phase(&transfer), TransferPhase::AwaitTerrain);
    collect_at(&mut transfer, Duration::ZERO, false);
    assert_eq!(phase(&transfer), TransferPhase::AwaitTerrain);
    collect(&mut transfer);
    assert_eq!(phase(&transfer), TransferPhase::AwaitPresentation);
    transfer.acknowledge(11);
    collect(&mut transfer);
    assert_eq!(phase(&transfer), TransferPhase::AwaitPresentation);
    replace_transfer(&mut transfer, 12, None);
    assert_eq!(
        phase(&transfer),
        TransferPhase::AnnounceStart {
            server_acknowledged: false
        }
    );
}

/// An acknowledgement that beats the start report skips the server wait, not the report.
#[test]
fn early_acknowledgement_is_kept_until_start_is_accepted() {
    let mut transfer = transfer(Some(5));
    transfer.acknowledge(11);
    let early = TransferPhase::AnnounceStart {
        server_acknowledged: true,
    };
    assert_eq!(phase(&transfer), early);
    assert!(
        transfer
            .send_before_presentation(Duration::ZERO, true, |packet| Err(PacketSendError::Full(
                packet
            )))
            .is_err()
    );
    assert_eq!(phase(&transfer), early);
    assert_eq!(collect(&mut transfer).len(), 1);
    assert_eq!(phase(&transfer), TransferPhase::AwaitTerrain);
}

/// Control packets advance without a window, so the reset can still be owed after dimension-done.
#[test]
fn presentation_reset_is_owed_once_in_any_phase() {
    let mut transfer = transfer(None);
    transfer.acknowledge(11);
    collect(&mut transfer);
    collect(&mut transfer);
    assert_eq!(phase(&transfer), TransferPhase::AwaitPresentation);
    assert!(transfer.take_presentation_reset());
    assert!(!transfer.take_presentation_reset());
}
