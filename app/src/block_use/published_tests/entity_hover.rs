//! Hover reports share the retained attack pick and run at the local tick boundary.
use super::*;
use attack_progress_tests::{buttons, interaction_app, ticks};
use protocol::test_support::packets::entity_hover;

/// Creates the production interaction schedule with one previously published actor pick.
fn hover_app() -> (App, client_session::CapturedPackets) {
    let (mut world, captured) = attack_hit_position_tests::attack_fixture(7.5);
    buttons(&mut world, vec![]);
    (interaction_app(world), captured)
}

/// Advances one local tick and returns only its hover reports.
fn hover_tick(
    app: &mut App,
    captured: &mut client_session::CapturedPackets,
    tick: u64,
) -> Vec<(u64, Option<[f32; 3]>)> {
    ticks(app.world_mut(), tick, tick + 1);
    app.world_mut().run_schedule(Update);
    captured.drain().iter().filter_map(entity_hover).collect()
}

#[test]
fn entity_hover_new_actor_reports_the_retained_world_point_once() {
    let (mut app, mut captured) = hover_app();
    let point = attack_hit_position_tests::picked_point(app.world());
    assert_eq!(
        hover_tick(&mut app, &mut captured, 102),
        [(99, Some(point))]
    );
    assert!(hover_tick(&mut app, &mut captured, 103).is_empty());
}

#[test]
fn entity_hover_retains_completed_geometry_after_catchup() {
    let (mut app, mut captured) = hover_app();
    app.world_mut()
        .run_system_cached(crate::melee::prepare_melee)
        .unwrap();
    let before = attack_hit_position_tests::picked_point(app.world());
    attack_hit_position_tests::move_actor(app.world_mut(), [None, None, Some(6.66)], 2);
    let completed = attack_hit_position_tests::picked_point(app.world());
    assert_ne!(before, completed);
    app.world_mut()
        .run_system_cached(crate::melee::complete_melee_actor_frame)
        .unwrap();
    assert_eq!(
        hover_tick(&mut app, &mut captured, 102),
        [(99, Some(completed))]
    );
}

#[test]
fn entity_hover_retains_completed_geometry_while_hand_admission_waits() {
    let (mut app, mut captured) = hover_app();
    attack_hit_position_tests::defer_hand_admission(app.world_mut());
    attack_hit_position_tests::move_actor(app.world_mut(), [None, None, Some(6.66)], 2);
    let completed = attack_hit_position_tests::picked_point(app.world());
    app.world_mut()
        .run_system_cached(crate::melee::complete_melee_actor_frame)
        .unwrap();
    attack_hit_position_tests::resume_hand_admission(app.world_mut());
    assert_eq!(
        hover_tick(&mut app, &mut captured, 102),
        [(99, Some(completed))]
    );
}

#[test]
fn entity_hover_held_item_change_reports_the_same_actor_again() {
    let (mut app, mut captured) = hover_app();
    assert_eq!(hover_tick(&mut app, &mut captured, 102).len(), 1);
    item_use_tests::hold_snowball(app.world_mut());
    let point = attack_hit_position_tests::picked_point(app.world());
    assert_eq!(
        hover_tick(&mut app, &mut captured, 103),
        [(99, Some(point))]
    );
    // A different stack count does not change the held item identity.
    item_use_tests::hold_air_item(app.world_mut(), "minecraft:snowball", 8, [].into());
    assert!(hover_tick(&mut app, &mut captured, 104).is_empty());
}

#[test]
fn entity_hover_actor_data_update_reports_the_same_actor_again() {
    let (mut app, mut captured) = hover_app();
    assert_eq!(hover_tick(&mut app, &mut captured, 102).len(), 1);
    {
        let mut client = app.world_mut().resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        let sequence = stream.committed_sequence() + 1;
        stream
            .submit(
                sequence,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Metadata(
                    protocol::ActorMetadataUpdateEvent {
                        dimension: 0,
                        runtime_id: 99,
                        metadata: std::sync::Arc::from([]),
                        properties: std::sync::Arc::from([]),
                        tick: 0,
                    },
                )),
            )
            .unwrap();
        stream.poll([4.5, 2.620_01, 8.5], 0);
        assert_eq!(stream.committed_sequence(), sequence);
    }
    let point = attack_hit_position_tests::picked_point(app.world());
    assert_eq!(
        hover_tick(&mut app, &mut captured, 103),
        [(99, Some(point))]
    );
    assert!(hover_tick(&mut app, &mut captured, 104).is_empty());
}

#[test]
fn entity_hover_leaving_an_actor_clears_without_a_position() {
    let (mut app, mut captured) = hover_app();
    assert_eq!(hover_tick(&mut app, &mut captured, 102).len(), 1);
    {
        let mut origin = app.world_mut().resource_mut::<InteractionOriginSnapshot>();
        origin.assist_direction(Vec3::X);
    }
    // Publish the look-away frame; the next local tick reads that retained pick.
    app.world_mut().run_schedule(Update);
    captured.drain();
    assert_eq!(hover_tick(&mut app, &mut captured, 103), [(0, None)]);
    assert!(hover_tick(&mut app, &mut captured, 104).is_empty());
}

/// The server repeats its interact text only when it changes, so the first tick that hovers
/// nothing must drop it before the next actor is used.
#[test]
fn a_tick_that_hovers_nothing_drops_the_servers_interact_text() {
    use client_world::ActorUseOutcome::{Blocked, Interacts};
    let (mut app, mut captured) = hover_app();
    item_use_tests::hold_snowball(app.world_mut());
    actor_use_tests::sync_local_player(
        app.world_mut(),
        protocol_ids::ActorDataKey::InteractText,
        protocol::ActorMetadataValue::String("action.interact.trade".into()),
    );
    assert_eq!(hover_tick(&mut app, &mut captured, 102).len(), 1);
    assert_eq!(actor_use_tests::outcome(app.world()), Interacts);
    app.world_mut()
        .resource_mut::<InteractionOriginSnapshot>()
        .assist_direction(Vec3::X);
    // Publish the look-away frame; the next local tick reads that retained pick.
    app.world_mut().run_schedule(Update);
    captured.drain();
    assert_eq!(hover_tick(&mut app, &mut captured, 103), [(0, None)]);
    // The fixture's villager never takes a held item.
    assert_eq!(actor_use_tests::outcome(app.world()), Blocked);
}

#[test]
fn entity_hover_transport_resume_preserves_block_occlusion() {
    for pending_backing in [false, true] {
        for (actor_z, visible) in [(5.5, false), (7.5, true)] {
            let (mut world, mut captured) = attack_hit_position_tests::attack_fixture(actor_z);
            buttons(&mut world, vec![]);
            if pending_backing {
                item_use_tests::hold_snowball(&mut world);
            }
            {
                let mut player = world.resource_mut::<client_state::PlayerRuntime>();
                player.inventory.publish_local_runtime_id(7, 42).unwrap();
                if pending_backing {
                    let ledger = player.inventory.ledger_mut();
                    ledger.apply(&InventoryEvent::Authority(
                        protocol::InventoryAuthority::Server,
                    ));
                    ledger.begin_world_drop(0, Some(1)).unwrap();
                    assert!(ledger.slot_backing_transport_pending(0));
                } else {
                    let game_mode = player.facts.player_game_mode();
                    player.inventory.queue_local_hotbar_selection(1, game_mode);
                    assert_eq!(player.inventory.pending_hotbar_selection(), Some(1));
                }
                assert!(gameplay::mining::hand_interaction_selection(&player).is_none());
            }
            let mut app = interaction_app(world);
            ticks(app.world_mut(), 102, 103);
            app.world_mut()
                .run_system_cached(crate::melee::prepare_melee)
                .unwrap();

            // Transport resumes after the pick, before this frame's input sender.
            app.world_mut()
                .run_system_cached(crate::ui_runtime::outbound::flush_inventory_network)
                .unwrap();
            app.world_mut()
                .run_system_cached(crate::hotbar::flush_hotbar_selection)
                .unwrap();
            assert!(
                gameplay::mining::hand_interaction_selection(
                    app.world().resource::<client_state::PlayerRuntime>()
                )
                .is_some()
            );
            app.world_mut()
                .run_system_cached(crate::runtime::telemetry::send_player_auth_inputs)
                .unwrap();
            let packets = captured.drain();
            assert!(packets.iter().any(|packet| {
                protocol::player_auth_input_trace_sample(packet)
                    .is_some_and(|sample| sample.tick == 102)
            }));
            assert!(
                packets.iter().all(|packet| entity_hover(packet).is_none()),
                "a deferred pick must not publish hover when transport resumes"
            );

            // A new pick restores hover only for the actor in front of the block.
            let reports = hover_tick(&mut app, &mut captured, 103);
            if visible {
                assert_eq!(
                    reports,
                    [(
                        99,
                        Some(attack_hit_position_tests::picked_point(app.world()))
                    )]
                );
            } else {
                assert_eq!(
                    reports,
                    [(0, None)],
                    "the known block must still occlude the actor"
                );
            }
        }
    }
}

#[test]
fn entity_hover_follows_attack_swing_before_movement() {
    let (mut app, mut captured) = hover_app();
    let point = attack_hit_position_tests::picked_point(app.world());
    buttons(app.world_mut(), vec![1]);
    ticks(app.world_mut(), 102, 103);
    app.world_mut().run_schedule(Update);
    let packets = captured.drain();
    let attack = packets
        .iter()
        .position(|packet| {
            protocol::test_support::transactions::observe_transaction(packet)
                .is_some_and(|tx| tx.actor_use().is_some())
        })
        .unwrap();
    let swings: Vec<_> = packets
        .iter()
        .enumerate()
        .filter(|(_, packet)| {
            packet.kind() == protocol::swing_arm_packet(42, protocol::SwingSource::Attack).kind()
        })
        .map(|(index, _)| index)
        .collect();
    let hover = packets
        .iter()
        .position(|packet| entity_hover(packet).is_some())
        .unwrap();
    let movement = packets
        .iter()
        .position(|packet| protocol::player_auth_input_trace_sample(packet).is_some())
        .unwrap();
    assert_eq!(swings, [attack - 1, attack + 1]);
    assert!(attack + 1 < hover && hover < movement);
    assert_eq!(entity_hover(&packets[hover]), Some((99, Some(point))));
    assert_eq!(
        protocol::test_support::transactions::observe_transaction(&packets[attack])
            .unwrap()
            .actor_use()
            .unwrap()
            .hit_position,
        point
    );
}

#[test]
fn entity_hover_reports_only_an_actor_within_the_survival_cap() {
    for (z, within) in [(5.6, true), (4.1, false)] {
        let (mut world, mut captured) = attack_hit_position_tests::unpublished_attack_fixture(z);
        actor_use_tests::clear_line(&mut world);
        let (point, distance) = actor_use_tests::ray_hit(&world);
        assert_eq!(distance + 0.1 < 3.0, within, "distance {distance}");
        world
            .run_system_cached(crate::melee::prepare_melee)
            .unwrap();
        buttons(&mut world, vec![]);
        let mut app = interaction_app(world);
        let expected = if within {
            vec![(99, Some(point))]
        } else {
            vec![(0, None)]
        };
        assert_eq!(hover_tick(&mut app, &mut captured, 102), expected);
    }
}
