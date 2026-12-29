//! Ordered selection and tick equipment share one accepted announcement.

use super::*;
use Admission::{Attack, Equipment, Hover, Input, Swing};

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Swing,
    Hover(u64),
    Equipment(u8),
    Attack(i32),
    Input(u64),
}

/// Observes selection, actor attacks and movement in their actual FIFO order.
fn admissions(packets: &[protocol::Packet]) -> Vec<Admission> {
    let mut order = tick_order(packets);
    order.retain(|admission| !matches!(admission, Swing | Hover(_)));
    order
}

/// Observes the same packets with the attack swings and hover reports around them.
fn tick_order(packets: &[protocol::Packet]) -> Vec<Admission> {
    packets
        .iter()
        .filter_map(|packet| {
            if let Some(report) = equipment(packet) {
                assert_eq!(report.actor_runtime_id, 42);
                assert_eq!(
                    i32::from(report.container_id),
                    protocol::PLAYER_INVENTORY_WINDOW_ID
                );
                return Some(Admission::Equipment(report.selected_slot));
            }
            if *packet == protocol::swing_arm_packet(42, protocol::SwingSource::Attack) {
                return Some(Admission::Swing);
            }
            if let Some((runtime_id, _)) = protocol::test_support::packets::entity_hover(packet) {
                return Some(Admission::Hover(runtime_id));
            }
            if let Some(actor) = observe_transaction(packet).and_then(|tx| tx.actor_use().cloned())
                && actor.action == Some(ActorUseAction::Attack)
            {
                assert_eq!(actor.runtime_id, 99);
                return Some(Admission::Attack(actor.slot));
            }
            protocol::player_auth_input_trace_sample(packet)
                .map(|sample| Admission::Input(sample.tick))
        })
        .collect()
}

#[test]
fn ordered_equipment_selection_is_not_repeated_by_the_next_completed_tick() {
    let (mut app, mut captured) = app_fixture(8);
    next_slot(app.world_mut());
    before_physics(&mut app);
    assert_eq!(
        app.world()
            .resource::<client_state::PlayerRuntime>()
            .selected_hotbar_slot(),
        Some(1),
        "the ordered selection must be accepted before physics completes",
    );

    attack_progress_tests::ticks(app.world_mut(), 102, 103);
    after_physics(&mut app);
    assert_eq!(
        admissions(&captured.drain()),
        [Admission::Equipment(1), Admission::Input(102)],
        "one accepted selection must not become a second tick equipment announcement",
    );

    attack_progress_tests::ticks(app.world_mut(), 103, 104);
    frame(&mut app);
    assert_eq!(admissions(&captured.drain()), [Admission::Input(103)]);
}

#[test]
fn ordered_equipment_full_prefix_keeps_only_accepted_actions_before_movement() {
    const CAPACITY: usize = 8;
    for available in [0, 1, 4] {
        let (mut app, mut captured) = app_fixture(CAPACITY);
        fill(&app, CAPACITY - available);
        next_slot(app.world_mut());
        tap(app.world_mut(), MouseButton::Left);
        frame(&mut app);
        let mut packets = captured.drain();
        let expected_prefix = match available {
            0 | 1 => vec![],
            _ => vec![Admission::Attack(1)],
        };
        assert_eq!(
            admissions(&packets),
            expected_prefix,
            "available: {available}"
        );
        assert_eq!(
            app.world()
                .resource::<client_state::PlayerRuntime>()
                .selected_hotbar_slot(),
            Some(1),
            "selection is local even while its announcement waits",
        );

        for _ in 0..3 {
            frame(&mut app);
            packets.extend(captured.drain());
        }
        assert!(!crate::ordered_interactions::pending(app.world()));
        assert_eq!(
            admissions(&packets),
            expected_prefix,
            "later frames must preserve only the admitted prefix: {available}",
        );

        attack_progress_tests::ticks(app.world_mut(), 102, 103);
        frame(&mut app);
        packets.extend(captured.drain());
        // The selection reaches the server on the next tick, whether or not its attack did.
        let mut expected = expected_prefix;
        expected.extend([Admission::Equipment(1), Admission::Input(102)]);
        assert_eq!(
            admissions(&packets),
            expected,
            "the completed tick must preserve the accepted prefix: {available}",
        );
    }
}

/// Several selections before a tick announce only the final slot, once, ahead of that tick's input.
#[test]
fn ordered_scroll_within_one_tick_announces_only_the_final_slot() {
    let (mut app, mut captured) = app_fixture(8);
    for _ in 0..2 {
        next_slot(app.world_mut());
        frame(&mut app);
    }
    assert_eq!(
        app.world()
            .resource::<client_state::PlayerRuntime>()
            .selected_hotbar_slot(),
        Some(2)
    );
    assert_eq!(admissions(&captured.drain()), []);

    attack_progress_tests::ticks(app.world_mut(), 102, 103);
    frame(&mut app);
    let packets = captured.drain();
    let reports: Vec<_> = packets.iter().filter_map(equipment).collect();
    let [report] = &reports[..] else {
        panic!("expected one equipment report: {reports:?}");
    };
    assert_eq!(report.slot, 2);
    assert_eq!(report.selected_slot, 2);
    assert_eq!(report.stack_network_id, None);
    assert_eq!(
        admissions(&packets),
        [Admission::Equipment(2), Admission::Input(102)],
    );
}

/// Vanilla sends a tick's hits before its hover report and its changed hand.
#[test]
fn ordered_equipment_follows_an_attack_made_in_the_selection_frame() {
    let (mut app, mut captured) = app_fixture(16);
    next_slot(app.world_mut());
    tap(app.world_mut(), MouseButton::Left);
    before_physics(&mut app);
    attack_progress_tests::ticks(app.world_mut(), 102, 103);
    after_physics(&mut app);
    assert_eq!(
        tick_order(&captured.drain()),
        [Swing, Attack(1), Swing, Hover(99), Equipment(1), Input(102)],
    );
}

/// A button still down between two clicks must not announce the slot ahead of the second one.
#[test]
fn ordered_equipment_follows_every_attack_made_between_two_ticks() {
    let (mut app, mut captured) = app_fixture(16);
    next_slot(app.world_mut());
    frame(&mut app);
    frame_boundary::hold_button(app.world_mut(), MouseButton::Left);
    frame(&mut app);
    frame(&mut app);
    frame_boundary::release_button(app.world_mut(), MouseButton::Left);
    tap(app.world_mut(), MouseButton::Left);
    frame(&mut app);
    attack_progress_tests::ticks(app.world_mut(), 102, 103);
    frame(&mut app);
    assert_eq!(
        tick_order(&captured.drain()),
        [
            Swing,
            Attack(1),
            Swing,
            Attack(1),
            Swing,
            Hover(99),
            Equipment(1),
            Input(102)
        ],
    );
}

/// Controllers and touch attack without ordered edges and keep the same packet order.
#[test]
fn unordered_attack_goes_before_its_frames_equipment() {
    let (mut app, mut captured) = app_fixture(16);
    // The fixture starts with Use held; its release is not part of this frame.
    attack_progress_tests::buttons(app.world_mut(), vec![]);
    attack_progress_tests::buttons(app.world_mut(), vec![1]);
    {
        let mut player = app
            .world_mut()
            .resource_mut::<client_state::PlayerRuntime>();
        let mode = player.facts.player_game_mode();
        player.inventory.queue_local_hotbar_selection(1, mode);
    }
    app.world_mut()
        .run_system_cached(crate::hotbar::flush_hotbar_selection)
        .unwrap();
    attack_progress_tests::ticks(app.world_mut(), 102, 103);
    after_physics(&mut app);
    let sent = tick_order(&captured.drain());
    assert_eq!(sent[..3], [Swing, Attack(1), Swing]);
    assert_eq!(sent[sent.len() - 2..], [Equipment(1), Input(102)]);
}

/// Mining travels in the tick's input, so the server knows the new tool before it starts.
#[test]
fn ordered_equipment_goes_before_the_tick_that_mines_with_it() {
    let (mut app, mut captured) = app_fixture(16);
    remove_actor(app.world_mut());
    app.world_mut()
        .resource_mut::<client_state::PlayerRuntime>()
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    next_slot(app.world_mut());
    frame_boundary::hold_button(app.world_mut(), MouseButton::Left);
    before_physics(&mut app);
    attack_progress_tests::ticks(app.world_mut(), 102, 103);
    after_physics(&mut app);
    let packets = captured.drain();
    let mined = packets
        .iter()
        .position(|packet| !protocol::test_support::packets::input_block_actions(packet).is_empty())
        .expect("the press must start mining on its tick");
    let announced = packets
        .iter()
        .position(|packet| equipment(packet).is_some())
        .expect("the tick must announce the new slot");
    assert!(announced < mined);
}
