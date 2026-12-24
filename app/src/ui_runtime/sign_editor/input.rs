//! Keyboard and pointer handling for the sign editor, and the request that opens it.

use crate::runtime::network::resource_packs::PackApplication;
use bevy::{
    input::{ButtonState, keyboard::KeyboardInput, mouse::AccumulatedMouseMotion},
    prelude::{
        ButtonInput, KeyCode, Local, MessageReader, MouseButton, Res, ResMut, Single, Window, With,
    },
    window::{CursorOptions, PrimaryWindow},
};
use client_runtime::network::NetworkHandle;
use client_shell::physical_input::set_cursor_capture;

use crate::ui_runtime::{
    input_owner::InputOwner,
    interaction::{chat_modifiers::submit_key, input_capture::restore_gameplay_input_after_chat},
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::{scene_stack::Scene, sign_editor::SignEdit};
use {
    crate::block_entities::{BlockEntityFont, BlockEntityRuntime},
    client_shell::menu::MenuRuntime,
    session_world::ClientWorld,
};

/// Design pixels each visible character is assumed to take when no font is loaded.
const FALLBACK_ADVANCE_PIXELS: usize = 6;

/// Applies desktop ownership before accepting sign-editor input.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SignInputAuthority<'w> {
    focus: Option<ResMut<'w, client_state::CursorFocus>>,
    driven: Option<Res<'w, client_state::DrivenInput>>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_sign_editor(
    player_runtime: bevy::prelude::Res<client_state::PlayerRuntime>,
    window: Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut motion: ResMut<AccumulatedMouseMotion>,
    mut keyboard: MessageReader<KeyboardInput>,
    menu: Option<Res<MenuRuntime>>,
    presentation: Res<UiPresentationResource>,
    network: Option<Res<NetworkHandle<PackApplication>>>,
    font: Option<Res<BlockEntityFont>>,
    measure: Option<ResMut<BlockEntityRuntime>>,
    mut client_world: ResMut<ClientWorld>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut owned_last_frame: Local<bool>,
    collisions: Option<Res<client_interaction::movement::PhysicsCollisionRegistries>>,
    (authority, owner): (SignInputAuthority, InputOwner),
) {
    let SignInputAuthority { mut focus, driven } = authority;
    let (window, mut cursor) = window.into_inner();
    let input_available = driven.is_some()
        || (window.focused && focus.as_ref().is_none_or(|focus| focus.available()));
    let frame = owner.frame(&runtime, &player_runtime, menu.as_deref());
    if menu.as_ref().is_some_and(|menu| menu.is_visible()) {
        if runtime.sign_editor().is_open() {
            runtime.sign_editor_mut().close();
        }
        keyboard.clear();
        *owned_last_frame = false;
        return;
    }
    // A screen above the editor owns the keys: an editor under it waits, and a sign edit
    // requested meanwhile opens once that screen closes.
    if frame.covers(Scene::SignEditor) {
        keyboard.clear();
        *owned_last_frame = false;
        return;
    }
    if !runtime.sign_editor().is_open()
        && let Some(stream) = client_world.stream_mut()
        && let Some(request) = stream.take_pending_sign_edit()
    {
        let [x, y, z] = request.position;
        let base = stream
            .collision_store()
            .block_entity(world::BlockEntityKey::new(
                stream.current_dimension(),
                x,
                y,
                z,
            ))
            .and_then(|nbt| nbt.parse())
            .unwrap_or_default();
        // The keyboard events of the frame that opened the editor belong to the game.
        keyboard.clear();
        runtime
            .sign_editor_mut()
            .open(SignEdit::new(request.position, request.front, base));
    }
    if !runtime.sign_editor().is_open() {
        keyboard.clear();
        if *owned_last_frame && !runtime.ui_focused(&player_runtime) && input_available {
            restore_gameplay_input_after_chat(&mut cursor, &mut keys, &mut mouse, &mut motion);
        }
        *owned_last_frame = false;
        return;
    }
    if let Some(edit) = runtime.sign_editor_mut().active_mut()
        && let Some(stream) = client_world.stream()
        && let Some(collisions) = collisions.as_deref()
    {
        edit.resolve_block(|[x, y, z]| {
            let key = world::BlockEntityKey::new(stream.current_dimension(), x, y, z);
            let runtime_id = stream
                .collision_store()
                .sub_chunk(key.sub_chunk())?
                .runtime_id(0, (x & 15) as u8, (y & 15) as u8, (z & 15) as u8)?;
            collisions.block_identifier(stream.network_id_mode(), runtime_id)
        });
    }
    *owned_last_frame = true;
    set_cursor_capture(&mut cursor, false);
    let mut measure = measure;
    let mut finish = runtime.sign_editor_mut().take_finish_request();
    let mut explicit_finish = false;
    if input_available && frame.reads(|scene| scene == Scene::SignEditor) {
        // The editor takes every typed key, so only a mouse Menu Cancel finishes it here.
        if client_shell::menu::settings_options::control_bindings::menu_cancel_mouse(
            menu.as_deref(),
            &mouse,
        )
        .is_some()
        {
            finish = true;
            explicit_finish = true;
        }
        for event in keyboard
            .read()
            .filter(|event| event.state == ButtonState::Pressed)
        {
            let Some(edit) = runtime.sign_editor_mut().active_mut() else {
                break;
            };
            let wrap_pixels = edit.look().wrap_pixels();
            let mut fits = |line: &str| match (font.as_deref(), measure.as_deref_mut()) {
                (Some(font), Some(measure)) => measure
                    .line_width_design_pixels(&font.0, line)
                    .is_some_and(|width| width <= wrap_pixels as f32),
                _ => ui::parse_bedrock_text(line, line.len()).is_ok_and(|spans| {
                    spans.plain_text().chars().count() * FALLBACK_ADVANCE_PIXELS
                        <= wrap_pixels as usize
                }),
            };
            match event.key_code {
                KeyCode::Escape => {
                    finish = true;
                    explicit_finish = true;
                }
                _ if submit_key(event) => {
                    let last_line = edit.newline();
                    finish |= last_line;
                    explicit_finish |= last_line;
                }
                KeyCode::Backspace => edit.backspace(fits),
                KeyCode::Delete => edit.delete(fits),
                KeyCode::ArrowLeft => edit.left(),
                KeyCode::ArrowRight => edit.right(),
                KeyCode::ArrowUp => edit.up(),
                KeyCode::ArrowDown => edit.down(),
                KeyCode::Home => edit.home(),
                KeyCode::End => edit.end(),
                _ => {
                    for character in event.text.iter().flat_map(|text| text.chars()) {
                        edit.insert(character, &mut fits);
                    }
                }
            }
        }
        if mouse.just_pressed(MouseButton::Left)
            && let Some(point) = window
                .cursor_position()
                .and_then(|point| ui::UiPoint::new(point.x, point.y).ok())
            && presentation.sign_editor_exit_hit(point)
        {
            finish = true;
            explicit_finish = true;
        }
    } else {
        keyboard.clear();
    }
    if explicit_finish && let Some(focus) = focus.as_deref_mut() {
        focus.authorize_screen_return();
    }
    keys.reset_all();
    motion.delta = bevy::math::Vec2::ZERO;
    if !finish {
        return;
    }
    if !runtime.sign_editor_mut().finish(|packet| {
        network
            .as_deref()
            .ok_or(())?
            .send_inventory_packet(packet)
            .map_err(|_| ())
    }) {
        return;
    }
    if !runtime.ui_focused(&player_runtime) {
        restore_gameplay_input_after_chat(&mut cursor, &mut keys, &mut mouse, &mut motion);
        *owned_last_frame = false;
    }
}

#[cfg(test)]
mod tests;
