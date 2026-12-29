//! Macro presses consume one control even when the chat queue cannot accept a send.
use bevy::prelude::{MouseButton, ResMut};
use client_shell::physical_input::mouse_button_code;
use client_ui::ui_runtime::{UiRuntime, interaction::PointerRouter};
use semantic_input::PhysicalControl;

use crate::semantic_controls::SemanticInputRuntime;
use client_shell::{menu::MenuRuntime, ui_resources::UiRuntimeResource};

/// Sends the matching gameplay macro and retires only the press that ran it, which had `later`
/// more presses of its control in this frame. A press that runs no macro leaves the runtime
/// unchanged.
pub(super) fn dispatch(
    menu: Option<&MenuRuntime>,
    runtime: &mut ResMut<UiRuntimeResource>,
    player: &player_state::PlayerState,
    modifiers: semantic_input::ModifierChord,
    (control, later): (Option<PhysicalControl>, usize),
    now_millis: u64,
    semantic: Option<&mut SemanticInputRuntime>,
) -> bool {
    let Some(control) = control else {
        return false;
    };
    let Some(command) = command(menu, runtime, player, modifiers, Some(control)) else {
        return false;
    };
    let _ = runtime.queue_chat_message(&command, now_millis);
    if let Some(semantic) = semantic {
        semantic.consume_press(control, later);
    }
    true
}

/// Resolves an armed gameplay shortcut before ordinary bindings claim its press. Macros
/// stay quiet while any screen is up.
pub(in crate::ui_runtime) fn command(
    menu: Option<&MenuRuntime>,
    runtime: &UiRuntime,
    player: &player_state::PlayerState,
    modifiers: semantic_input::ModifierChord,
    control: Option<PhysicalControl>,
) -> Option<String> {
    if menu.is_some_and(MenuRuntime::is_visible) || runtime.screen_open_besides(player, None) {
        return None;
    }
    client_shell::menu::settings_options::control_bindings::binding_macro_command(
        menu, control?, modifiers,
    )
}

/// Matches pointer presses using the same binding codes as capture and gameplay.
pub(super) fn dispatch_mouse(
    menu: Option<&MenuRuntime>,
    runtime: &mut ResMut<UiRuntimeResource>,
    player: &player_state::PlayerState,
    modifiers: semantic_input::ModifierChord,
    (button, router): (MouseButton, Option<&PointerRouter<MouseButton>>),
    now_millis: u64,
    semantic: Option<&mut SemanticInputRuntime>,
) -> bool {
    let Some(code) = mouse_button_code(button) else {
        return false;
    };
    // Injected and native buttons can have different raw numbers for one binding.
    let later = router.map_or(0, |router| {
        router.later_matching(|candidate| mouse_button_code(candidate) == Some(code))
    });
    dispatch(
        menu,
        runtime,
        player,
        modifiers,
        (Some(PhysicalControl::MouseButton(code)), later),
        now_millis,
        semantic,
    )
}
