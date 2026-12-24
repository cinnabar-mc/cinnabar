//! The command block editor's input, and the server request that opens it.

use crate::runtime::network::resource_packs::PackApplication;
use bevy::{
    ecs::message::{MessageCursor, Messages},
    input::{
        ButtonState,
        gamepad::Gamepad,
        keyboard::KeyboardInput,
        mouse::{AccumulatedMouseMotion, MouseButtonInput, MouseWheel},
    },
    prelude::{
        ButtonInput, KeyCode, Local, MessageReader, MouseButton, Query, Res, ResMut, Single, Time,
        Window, With,
    },
    time::Real,
    window::{CursorOptions, PrimaryWindow},
};
use client_runtime::network::NetworkHandle;
use client_shell::{
    menu::MenuRuntime,
    physical_input::{keyboard_key, set_cursor_capture},
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use client_ui::ui_runtime::command_block::{CommandBlockEdit, conditional_bit, mode_of_block};
use client_ui::ui_runtime::forms::engine_input;
use client_ui::ui_runtime::scene_stack::Scene;

use crate::ui_runtime::forms::{engine_frame_input, read_pointer_edges};
use crate::ui_runtime::input_owner::InputOwner;
use crate::ui_runtime::interaction::{
    chat_modifiers, input_capture::restore_gameplay_input_after_chat,
};
use session_world::ClientWorld;

/// The frame's owner, and the input the editor reads as owner.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct CommandBlockInputSources<'w, 's> {
    owner: InputOwner<'w>,
    keys: ResMut<'w, ButtonInput<KeyCode>>,
    mouse: ResMut<'w, ButtonInput<MouseButton>>,
    wheel: MessageReader<'w, 's, MouseWheel>,
    keyboard: MessageReader<'w, 's, KeyboardInput>,
    /// Modifiers held down, which the key reset each editor frame ends with would forget.
    modifiers: Local<'s, ButtonInput<KeyCode>>,
    button_messages: Option<Res<'w, Messages<MouseButtonInput>>>,
    button_cursor: Local<'s, MessageCursor<MouseButtonInput>>,
    held: Local<'s, bool>,
    stick: Local<'s, [bool; 4]>,
    pads: Query<'w, 's, &'static Gamepad>,
    time: Option<Res<'w, Time<Real>>>,
    pointer_source: Option<Res<'w, crate::ui_runtime::touch_pointer::UiPointerSource>>,
}

impl CommandBlockInputSources<'_, '_> {
    /// Drops this frame's input and every edge in progress.
    fn clear(&mut self) {
        self.wheel.clear();
        self.keyboard.clear();
        self.modifiers.reset_all();
        if let Some(messages) = self.button_messages.as_deref() {
            self.button_cursor.clear(messages);
        }
        *self.held = false;
        *self.stick = [false; 4];
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn drive_command_block(
    (player_runtime, window, mut focus, driven): (
        Res<client_state::PlayerRuntime>,
        Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
        Option<ResMut<client_state::CursorFocus>>,
        Option<Res<client_state::DrivenInput>>,
    ),
    mut motion: ResMut<AccumulatedMouseMotion>,
    mut sources: CommandBlockInputSources,
    menu: Option<Res<MenuRuntime>>,
    presentation: Res<UiPresentationResource>,
    network: Option<Res<NetworkHandle<PackApplication>>>,
    mut client_world: ResMut<ClientWorld>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut owned_last_frame: Local<bool>,
    collisions: Option<Res<client_interaction::movement::PhysicsCollisionRegistries>>,
) {
    let (window, mut cursor) = window.into_inner();
    let input_available = driven.is_some()
        || (window.focused && focus.as_ref().is_none_or(|focus| focus.available()));
    if menu.as_ref().is_some_and(|menu| menu.is_visible()) {
        if runtime.command_block().is_open() {
            runtime.command_block_mut().close();
        }
        sources.clear();
        *owned_last_frame = false;
        return;
    }
    let owned = sources
        .owner
        .frame(&runtime, &player_runtime, menu.as_deref());
    // A screen above the editor owns the keys: an editor under it waits, and a request made
    // meanwhile opens once that screen closes.
    if owned.covers(Scene::CommandBlock) {
        client_shell::ui_resources::update(&mut runtime, |runtime| {
            runtime.command_block_mut().cancel_pointer_input()
        });
        sources.clear();
        *owned_last_frame = false;
        return;
    }
    let mut opened = false;
    if let Some(stream) = client_world.stream_mut()
        && runtime.command_block().has_request()
        && let Some(position @ [x, y, z]) = runtime.command_block_mut().take_request()
    {
        let key = world::BlockEntityKey::new(stream.current_dimension(), x, y, z);
        let actor = stream
            .collision_store()
            .block_entity(key)
            .and_then(|nbt| nbt.parse())
            .unwrap_or_default();
        let runtime_id = stream
            .collision_store()
            .sub_chunk(key.sub_chunk())
            .and_then(|chunk| chunk.runtime_id(0, (x & 15) as u8, (y & 15) as u8, (z & 15) as u8));
        let mode_id = stream.network_id_mode();
        let block = runtime_id.zip(collisions.as_deref());
        let name = block.and_then(|(id, registries)| registries.block_identifier(mode_id, id));
        let conditional = block
            .and_then(|(id, registries)| registries.block_canonical_state(mode_id, id))
            .and_then(conditional_bit);
        let translator = runtime.translator();
        let edit =
            CommandBlockEdit::load(position, mode_of_block(name), conditional, &actor, |key| {
                translator.lookup(key)
            });
        // The events of the frame that opened the editor belong to the game, and a click held in
        // the button state must not reach this block through a replaced editor's retained frame.
        sources.clear();
        runtime.command_block_mut().open(edit);
        opened = true;
    }
    if !runtime.command_block().is_open() {
        sources.clear();
        if *owned_last_frame && !runtime.ui_focused(&player_runtime) && input_available {
            restore_gameplay_input_after_chat(
                &mut cursor,
                &mut sources.keys,
                &mut sources.mouse,
                &mut motion,
            );
        }
        *owned_last_frame = false;
        return;
    }
    *owned_last_frame = true;
    set_cursor_capture(&mut cursor, false);
    let pointer = read_pointer_edges(
        &sources.mouse,
        sources.button_messages.as_deref(),
        &mut sources.button_cursor,
        &mut sources.held,
    );
    let keyboard: Vec<_> = sources.keyboard.read().cloned().collect();
    chat_modifiers::capture_before_events(&mut sources.modifiers, &sources.keys, &keyboard);
    let mut press_shortcuts = Vec::new();
    for input in &keyboard {
        chat_modifiers::track(&mut sources.modifiers, input);
        if input.state == ButtonState::Pressed {
            press_shortcuts.push(chat_modifiers::text_modified(&sources.modifiers));
        }
    }
    let frame = presentation.command_block_frame().cloned();
    if input_available
        && !opened
        && owned.reads(|scene| scene == Scene::CommandBlock)
        && let Some(frame) = frame
    {
        let held: Vec<_> = sources
            .modifiers
            .get_pressed()
            .map(|key| keyboard_key(*key))
            .collect();
        let key_presses: Vec<_> = keyboard
            .iter()
            .filter(|input| input.state == ButtonState::Pressed)
            .collect();
        let input = engine_input::EngineInput {
            keys: &held,
            press_shortcuts,
            ..engine_frame_input(
                window,
                sources
                    .pointer_source
                    .as_ref()
                    .is_some_and(|source| source.0),
                pointer,
                sources.wheel.read(),
                &key_presses,
                &sources.mouse,
                menu.as_deref(),
                (sources.pads.iter(), &mut sources.stick),
                sources
                    .time
                    .as_ref()
                    .map_or(0.0, |time| time.elapsed_secs_f64()),
            )
        };
        runtime.command_block_mut().drive(&frame, input);
    } else {
        sources.wheel.clear();
        if !input_available {
            sources.modifiers.reset_all();
        }
        *sources.stick = [false; 4];
        runtime.command_block_mut().cancel_pointer_input();
    }
    sources.keys.reset_all();
    motion.delta = bevy::math::Vec2::ZERO;
    if !runtime.command_block().exit_requested() {
        return;
    }
    if let Some(focus) = focus.as_deref_mut() {
        focus.authorize_screen_return();
    }
    if !runtime.command_block_mut().finish(|packet| {
        network
            .as_deref()
            .ok_or(())?
            .send_inventory_packet(packet)
            .map_err(|_| ())
    }) {
        return;
    }
    if !runtime.ui_focused(&player_runtime) {
        restore_gameplay_input_after_chat(
            &mut cursor,
            &mut sources.keys,
            &mut sources.mouse,
            &mut motion,
        );
        *owned_last_frame = false;
    }
}

#[cfg(test)]
mod tests;
