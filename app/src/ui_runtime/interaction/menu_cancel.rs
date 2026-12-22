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

/// Cancels the open container when a controller freshly pressed its cancel button, honouring the
/// A/B swap setting. Every pad's edges this frame end with it, so no gameplay action bound to one
/// also runs once the container is closed.
pub(super) fn cancel_container_from_controller(
    pads: &mut Query<&mut Gamepad>,
    menu: Option<&MenuRuntime>,
    player: &mut player_state::PlayerState,
    runtime: &mut UiRuntime,
    presentation: Option<&UiPresentationRuntime>,
) -> bool {
    let button = menu.map_or(GamepadButton::East, |menu| {
        gamepad_button(&menu.settings_snapshot().0, GamepadButton::East)
    });
    let cancelled = pads.iter().any(|pad| pad.just_pressed(button))
        && inventory::handle_menu_cancel(player, runtime, presentation);
    if cancelled {
        end_pad_edges(pads);
    }
    cancelled
}

/// Ends every pad's edges this frame, so the press that closed a screen does nothing else.
pub(super) fn end_pad_edges(pads: &mut Query<&mut Gamepad>) {
    for mut pad in pads.iter_mut() {
        pad.digital_mut().clear();
    }
}
