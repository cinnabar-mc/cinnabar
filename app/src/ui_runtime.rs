//! App systems driving client-ui; the app retains system ordering and services.
use bevy::prelude::DetectChangesMut;
use client_shell::ui_resources::UiRuntimeResource;
use client_ui::ui_runtime::UiRuntime;
#[cfg(not(target_arch = "wasm32"))]
use client_ui::ui_runtime::inventory_drag;
#[cfg(not(target_arch = "wasm32"))]
pub mod command_block;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod data_driven;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod emotes;
#[cfg(not(target_arch = "wasm32"))]
pub mod forms;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod gameplay_touch;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod idle_screens;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod input_owner;
#[cfg(not(target_arch = "wasm32"))]
pub mod interaction;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod mob_effects;
pub(crate) mod outbound;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod platform_back;
pub mod presentation;
#[cfg(not(target_arch = "wasm32"))]
pub mod scene_stack;
#[cfg(not(target_arch = "wasm32"))]
pub mod sign_editor;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod touch_pointer;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use command_block::drive_command_block;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use forms::{drive_server_form_input, flush_server_form_network};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use interaction::{
    drive_chat_keyboard_input, drive_chat_ui_actions, drive_inventory_ui_actions,
    inventory::drive_world_inventory_keys,
};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use sign_editor::drive_sign_editor;

#[cfg(test)]
pub(crate) mod tests;

/// Drains inventory ingress before movement and UI observations at the existing phase.
pub(crate) fn drain_inventory_authority(
    mut player_runtime: bevy::prelude::ResMut<client_state::PlayerRuntime>,
    mut runtime: bevy::prelude::ResMut<UiRuntimeResource>,
    world: Option<bevy::prelude::Res<session_world::ClientWorld>>,
) {
    let inventory_changed = runtime
        .bypass_change_detection()
        .drain_pending_inventory(player_runtime.bypass_change_detection());
    // Replacing a window resets its mount metadata. Input in this frame needs the new
    // chest limit before publication observes the replacement.
    let mount_changed = world
        .as_deref()
        .and_then(session_world::ClientWorld::stream)
        .is_some_and(|stream| {
            client_ui::ui_runtime::presentation::forms::containers::observe_mount_window(
                &player_runtime,
                runtime.bypass_change_detection(),
                stream.authority().inventory_ui(),
            )
        });
    if inventory_changed || mount_changed {
        runtime.set_changed();
    }
    if inventory_changed {
        player_runtime.set_changed();
    }
}
