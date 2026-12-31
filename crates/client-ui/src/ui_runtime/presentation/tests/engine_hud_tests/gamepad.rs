//! Gameplay prompts follow the active device, selected stack and controller layout.

use super::*;
use crate::ui_runtime::presentation::forms::{pack_harness, snapshot};
use launcher::menu::settings_options::{BindingId, SettingsOptions};
use semantic_input::{InputMode, PhysicalControl};

/// Checks the rendered HUD for a button image from the installed resource pack.
fn button(presentation: &UiPresentationRuntime, texture: &str) -> bool {
    presentation
        .hud_draw_nodes()
        .iter()
        .any(|node| matches!(&node.draw, Draw::Sprite { texture: path, .. } if path == texture))
}

#[test]
fn gameplay_controller_prompts_follow_input_and_bindings() {
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!("skipping gameplay_controller_prompts: missing UI carrier (make assets)");
        return;
    };
    let mut runtime = pack_harness::menu_runtime();
    if runtime.translation("hudScreen.tooltip.inventory").is_none() {
        eprintln!("skipping gameplay_controller_prompts: missing language carrier (make assets)");
        return;
    }
    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    player.inventory.set_local_selected_slot(0);
    full_stats(&mut player, &mut runtime, 1);
    *presentation.hud_frame_mut() = first_person();
    presentation.set_gui_scale_preference(Some(3));

    runtime.set_input_mode(InputMode::GamePad);
    let frame = build(&player, &mut presentation, &runtime, 0);
    snapshot::write(&frame, "gamepad");
    let labels = pack_harness::drawn_texts(pack_harness::menu_nodes(&presentation));
    assert!(
        labels.iter().any(|s| s == "Emote"),
        "expected Emote in {labels:?}"
    );
    assert!(
        labels.iter().any(|s| s == "Inventory"),
        "expected Inventory in {labels:?}"
    );
    assert!(button(&presentation, "textures/ui/xbox_dpad_left"));
    assert!(button(&presentation, "textures/ui/xbox_face_button_up"));
    assert!(!button(&presentation, "textures/ui/xbox_dpad_down"));

    presentation.hud_frame_mut().hotbar_stacks[0] = Some(item(1, 1));
    build(&player, &mut presentation, &runtime, 1);
    assert!(button(&presentation, "textures/ui/xbox_dpad_down"));
    let labels = pack_harness::drawn_texts(pack_harness::menu_nodes(&presentation));
    assert!(
        labels.iter().any(|s| s == "Drop"),
        "expected Drop in {labels:?}"
    );

    let mut settings = SettingsOptions::default();
    assert!(settings.set(SettingId::SwapGamepadXyButtons.index(), 1));
    assert!(settings.remap(
        BindingId::Emote.row(true).unwrap(),
        PhysicalControl::GamepadButton(9)
    ));
    presentation.set_chat_settings_snapshot((Arc::new(settings), None));
    build(&player, &mut presentation, &runtime, 2);
    assert!(!button(&presentation, "textures/ui/xbox_dpad_left"));
    assert!(button(&presentation, "textures/ui/xbox_stick_right"));
    assert!(!button(&presentation, "textures/ui/xbox_face_button_up"));
    assert!(button(&presentation, "textures/ui/xbox_face_button_left"));

    player.inventory.set_local_selected_slot(1);
    build(&player, &mut presentation, &runtime, 3);
    assert!(!button(&presentation, "textures/ui/xbox_dpad_down"));

    for (time, mode) in [(4, InputMode::Touch), (6, InputMode::KeyboardMouse)] {
        runtime.set_input_mode(mode);
        build(&player, &mut presentation, &runtime, time);
        assert!(!button(&presentation, "textures/ui/xbox_face_button_left"));
        assert!(!button(&presentation, "textures/ui/xbox_stick_right"));
        runtime.set_input_mode(InputMode::GamePad);
        build(&player, &mut presentation, &runtime, time + 1);
        assert!(button(&presentation, "textures/ui/xbox_face_button_left"));
    }
    player
        .facts
        .publish_player_game_mode(PlayerGameMode::Spectator);
    build(&player, &mut presentation, &runtime, 8);
    assert!(!button(&presentation, "textures/ui/xbox_face_button_left"));
    assert!(!button(&presentation, "textures/ui/xbox_stick_right"));
}
