//! Presses that cancel the open container or chat popup from outside the keyboard.
use bevy::{
    input::gamepad::{Gamepad, GamepadButton},
    prelude::Query,
};
use client_shell::menu::{MenuRuntime, settings_options::control_bindings::gamepad_button};
use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};

use super::{chat, inventory};

/// Which screen took a Menu Cancel press.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cancelled {
    Inventory,
    Chat,
}

/// Cancels the open container, or the chat popup when no container takes the press.
pub(super) fn cancel_screen(
    player: &mut player_state::PlayerState,
    runtime: &mut UiRuntime,
    presentation: Option<&mut UiPresentationRuntime>,
) -> Option<Cancelled> {
    if inventory::handle_menu_cancel(player, runtime, presentation.as_deref()) {
        Some(Cancelled::Inventory)
    } else {
        chat::handle_menu_cancel(runtime, presentation).then_some(Cancelled::Chat)
    }
}

/// Whether a controller freshly pressed its cancel button, honouring the A/B swap setting.
pub(super) fn controller_cancel_pressed(
    menu: Option<&MenuRuntime>,
    pads: &Query<&Gamepad>,
) -> bool {
    let button = menu.map_or(GamepadButton::East, |menu| {
        gamepad_button(&menu.settings_snapshot().0, GamepadButton::East)
    });
    pads.iter().any(|pad| pad.just_pressed(button))
}
