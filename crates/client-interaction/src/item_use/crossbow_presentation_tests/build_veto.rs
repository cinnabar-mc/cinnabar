//! The item-in-use build veto reads the crossbow charge item use predicts.
use super::*;

/// Firing a loaded crossbow predicts it empty, so pressing again starts charging before the
/// server restates the stack; that charge vetoes block use although the server's stack is still
/// loaded.
#[test]
fn recharging_after_a_predicted_shot_vetoes_build_actions() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let (stream, mut ui) = fixture(&mut player_runtime, "minecraft:crossbow");
    publish(
        &mut player_runtime,
        &mut ui,
        2,
        ContainerIdentity::window(0),
        2,
        charged_stack(),
    );
    let mut runtime = ItemUseRuntime::default();
    runtime.observe_press(true);
    let fired = runtime.step(&use_frame(&player_runtime, &stream, &ui, 10));
    assert!(!fired.started, "the loaded crossbow fires");
    runtime.observe_press(true);
    let charging = runtime.step(&use_frame(&player_runtime, &stream, &ui, 40));
    assert!(charging.started, "the predicted-empty crossbow charges");
    assert!(runtime.vetoes_build_action(&player_runtime, Some(stream.authority())));
}

#[test]
fn offhand_draw_and_charge_follow_the_same_predictions_as_attacks() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let (stream, mut ui) = fixture(&mut player, "minecraft:crossbow");
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    player.inventory.ledger_mut().set_offhand_parity(true);
    publish(
        &mut player,
        &mut ui,
        2,
        ContainerIdentity::window(0),
        2,
        stack(ARROW),
    );
    let off = ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID);
    publish(&mut player, &mut ui, 3, off, 0, charged_stack());
    let mut runtime = ItemUseRuntime::default();
    let input = |runtime: &ItemUseRuntime, tick| {
        let main = use_frame(&player, &stream, &ui, tick);
        let (hand, selection, inventory_revision, air_use, main_miss) = runtime.air_selection(
            &player,
            stream.authority(),
            main.selection,
            main.inventory_revision,
            main.air_use,
        );
        assert_eq!(hand, protocol::ItemUseHand::Offhand);
        UseFrame {
            main_miss,
            hand,
            selection,
            inventory_revision,
            air_use,
            charge_projectile: Some(assets::item_use::ItemProjectileRole::Arrow.into()),
            ..main
        }
    };
    runtime.observe_press(true);
    let fire = input(&runtime, 10);
    let shot = runtime.step(&fire);
    assert_eq!(kinds(&shot), ["use", "use"]);
    assert!(!shot.started);
    runtime.observe_press(true);
    let reload = input(&runtime, 40);
    assert!(runtime.step(&reload).started);
    let draw = runtime.render_input(&player, &stream, &ui, 55, 0.0);
    assert_eq!(draw.for_hand(false).animation_frame, 0);
    assert!(draw.for_hand(true).animation_frame > 0);
    assert!(!draw.for_hand(true).hand_charged);
    assert!(runtime.vetoes_build_action(&player, Some(stream.authority())));
    let finish = input(&runtime, 65);
    runtime.step(&finish);
    let loaded = runtime.render_input(&player, &stream, &ui, 66, 0.0);
    assert_eq!(loaded.for_hand(true).animation_frame, 4);
    assert!(loaded.for_hand(true).hand_charged);
    assert!(!loaded.for_hand(false).hand_charged);
    publish(&mut player, &mut ui, 4, off, 0, stack(BOW));
    let corrected = runtime.render_input(&player, &stream, &ui, 67, 0.0);
    assert_eq!(corrected.for_hand(true).animation_frame, 0);
    assert!(!corrected.for_hand(true).hand_charged);
}
