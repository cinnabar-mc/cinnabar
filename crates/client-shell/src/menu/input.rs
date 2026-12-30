use launcher::menu::settings_options::SettingId;
mod cancel;
pub(super) mod clipboard;
pub(super) mod command_macros;
pub mod context;
mod death;
pub(super) mod mode;
mod modifiers;
mod pause;
use modifiers::MenuModifiers;
pub(super) mod fields;
mod ime;
pub use ime::drive_window_ime;
mod preview;
mod remapping;
mod scroll;
mod server_list;
mod setting_values;
mod settings_pointer;
mod touch;
mod touch_editor;

use clipboard::MenuClipboard;
use context::MenuInputContext;
use mode::MenuInputMode;
use settings_pointer::{native_release_action, update_slider};

use bevy::{
    ecs::message::{MessageCursor, Messages},
    input::{
        ButtonState,
        gamepad::{Gamepad, GamepadButton},
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel},
        touch::Touches,
    },
    prelude::{ButtonInput, Entity, KeyCode, Local, MouseButton, Query, Res, ResMut, Single, With},
    window::{CursorGrabMode, CursorOptions, PrimaryWindow, Window},
};
use ui::{ChatEditor, UiPoint};

use super::{MenuRuntime, settings_options::control_bindings::menu_cancel_mouse};
use crate::ui_resources::{UiPresentationResource, UiRuntimeResource, update};
use client_ui::ui_runtime::{presentation::UiPresentationRuntime, scene_stack::Scene};
use launcher::menu::MenuField;
use launcher::menu::view::MenuCaret;

/// Vanilla's fixed desktop option hotkeys.
pub const HOTKEY_OPTIONS: [(KeyCode, SettingId); 2] = [
    (KeyCode::F1, SettingId::HideHud),
    (KeyCode::F8, SettingId::HidePaperdoll),
];

/// Retains physical button state because menu input clears Bevy's buttons
/// after consumption, and retains slider capture across UI scale relayout.
#[derive(Default)]
pub struct GuiScaleDrag {
    mouse_cursor: MessageCursor<MouseButtonInput>,
    left_held: bool,
    captured: bool,
    /// The GUI-scale track as laid out when the press captured it. Each step relayouts the
    /// menu, so following the live track could flip between two stops at a boundary.
    gui_scale_track: Option<ui::UiRect>,
    previous_pointer: Option<bevy::prelude::Vec2>,
    pointer_anchor: Option<bevy::prelude::Vec2>,
    /// A finger, the slider it holds, and the stop it grabbed that on until it reaches another.
    touch_slider: Option<(u64, u16, Option<launcher::menu::MenuAction>)>,
    pending_press: Option<launcher::menu::MenuAction>,
    touch_press: Option<(u64, launcher::menu::MenuAction, UiPoint)>,
    touch_press_sound: touch::TouchPressSound,
    preview_touch: Option<u64>,
    server_list_touch: Option<u64>,
    scroll_touch: Option<u64>,
    menu_touch: Option<u64>,
    outside_field_tap: Option<(u64, u64)>,
    editor_touch: Option<touch_editor::Capture>,
    editor_mode: bool,
}

impl MenuRuntime {
    /// Back has no destination on Home until a dialog or another flow takes input.
    fn at_home_root(&self) -> bool {
        self.screen() == launcher::menu::MenuScreen::Home
            && self.nav.history.screens().len() == 1
            && !self.is_connecting()
            && !self.worlds.local_ui.progress_open()
            && self.input_owner() == launcher::menu::flow::MenuInputOwner::Screen
    }

    /// Focus `field` with its caret after the text, as a newly selected box.
    pub(super) fn focus_field(&mut self, field: MenuField) {
        if self.text.field != Some(field) && self.open_setting_value(field) {
            return;
        }
        if field == MenuField::WebsiteCode && !self.website_code_editable() {
            self.text.field = None;
            return;
        }
        if let MenuField::WorldOption(id) = field {
            self.worlds
                .local_ui
                .begin_option_edit(id, self.nav.screen == launcher::menu::MenuScreen::Settings);
        }
        self.text.field_activation = self.text.field_activation.wrapping_add(1);
        self.text.field = Some(field);
        self.edit_field(|editor| editor.move_end(false));
    }

    fn has_focused_field(&self) -> bool {
        self.text.field.is_some()
    }

    pub(super) fn caret(&self) -> MenuCaret {
        MenuCaret {
            byte: self
                .text
                .field
                .map_or(0, |field| self.editor(field).cursor_byte()),
            selection: self
                .text
                .field
                .and_then(|field| self.editor(field).selection())
                .map(|range| [range.start, range.end]),
            revision: self.text.caret_revision,
            shown: true,
        }
    }

    /// Apply `edit` to the focused field; every edit or caret move restarts the blink,
    /// as vanilla's text edit box shows its caret again after typing.
    fn edit_field(&mut self, edit: impl FnOnce(&mut ChatEditor)) {
        let Some(field) = self.text.field else {
            return;
        };
        if field == MenuField::SkinName && self.skins.dressing_room.busy {
            return;
        }
        edit(self.editor_mut(field));
        if let MenuField::MacroCommand(slot) = field {
            self.sync_macro_command(slot);
        }
        if field == MenuField::RealmCode
            && let Some(state) = &mut self.catalog.realm_membership.state
        {
            state.code = self.catalog.realm_membership.code.as_str().to_owned();
            state.error = None;
        }
        self.text.caret_revision = self.text.caret_revision.wrapping_add(1);
        if field == MenuField::SkinName {
            self.sync_skin_name_draft();
        }
        if field == MenuField::SettingsQuery && self.settings_search_active() {
            self.clear_website_link();
        }
    }

    /// A press inside the focused field puts its caret at `byte`.
    pub fn place_caret(&mut self, byte: usize) {
        self.edit_field(|editor| editor.place_cursor(byte));
    }

    pub(super) fn select_all_text(&mut self) {
        self.edit_field(|editor| {
            editor.move_home(false);
            editor.move_end(true);
        });
    }

    fn selected_text(&self) -> Option<&str> {
        let editor = self.editor(self.text.field?);
        editor.selection().map(|range| &editor.as_str()[range])
    }

    fn remaining_text_capacity(&self) -> usize {
        self.text
            .field
            .map_or(0, |field| self.editor(field).remaining_insert_capacity())
    }

    /// Insert what fits of `text` at the caret, replacing any selection.
    pub(super) fn edit_text(&mut self, text: &str) {
        let Some(field) = self.text.field else {
            return;
        };
        // The port box takes number characters only, as vanilla's `NumberChars` text type.
        let accepts = |character: &char| !field.digits_only() || character.is_ascii_digit();
        self.edit_field(|editor| {
            let capacity = editor.remaining_insert_capacity();
            let mut insertion = String::new();
            for character in text
                .chars()
                .filter(|character| !character.is_control())
                .filter(accepts)
            {
                if insertion.len() + character.len_utf8() > capacity {
                    break;
                }
                insertion.push(character);
            }
            // Within the remaining capacity, so the insert cannot be refused; nothing
            // accepted leaves a selection standing.
            if !insertion.is_empty() {
                let _ = editor.insert(&insertion);
            }
        });
    }

    /// A caret or deletion key in the focused field, acting on whole words when `by_word`;
    /// `false` leaves it to focus navigation.
    fn edit_key(&mut self, key: KeyCode, selecting: bool, by_word: bool) -> bool {
        let edit: fn(&mut ChatEditor, bool) = match key {
            KeyCode::ArrowLeft if by_word => ChatEditor::move_word_left,
            KeyCode::ArrowRight if by_word => ChatEditor::move_word_right,
            KeyCode::Backspace if by_word => |editor, _| editor.backspace_word(),
            KeyCode::Delete if by_word => |editor, _| editor.delete_word(),
            KeyCode::ArrowLeft => |editor, selecting| {
                if selecting {
                    editor.select_left();
                } else {
                    editor.move_left();
                }
            },
            KeyCode::ArrowRight => |editor, selecting| {
                if selecting {
                    editor.select_right();
                } else {
                    editor.move_right();
                }
            },
            KeyCode::Home => ChatEditor::move_home,
            KeyCode::End => ChatEditor::move_end,
            KeyCode::Backspace => |editor, _| editor.backspace(),
            KeyCode::Delete => |editor, _| editor.delete(),
            _ => return false,
        };
        if !self.has_focused_field() {
            return false;
        }
        self.edit_field(|editor| edit(editor, selecting));
        true
    }
}

/// Selects the focused control by keyboard or gamepad, which sounds as it activates.
fn select_focused(menu: &mut MenuRuntime, presentation: &UiPresentationRuntime) {
    if let Some(action) = menu.focused_action() {
        presentation.play_menu_press_sound(action);
    }
    menu.activate_focused();
}

#[allow(clippy::too_many_arguments)]
pub fn drive_menu_input(
    context: MenuInputContext,
    wheel_messages: Option<Res<Messages<MouseWheel>>>,
    mut wheel_cursor: Local<MessageCursor<MouseWheel>>,
    window: Single<(Entity, &Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse_buttons: ResMut<ButtonInput<MouseButton>>,
    touches: Res<Touches>,
    gamepads: Query<&Gamepad>,
    mut presentation: ResMut<UiPresentationResource>,
    mut clipboard: ResMut<MenuClipboard>,
    mut menu: ResMut<MenuRuntime>,
    runtime: Option<Res<UiRuntimeResource>>,
    mut modifiers: Local<MenuModifiers>,
    consent: Option<Res<client_state::ConsentInput>>,
    mouse_messages: Option<Res<Messages<MouseButtonInput>>>,
    mut gui_scale_drag: Local<GuiScaleDrag>,
) {
    let MenuInputContext {
        player_runtime,
        time,
        mut keyboard_messages,
        touch_messages,
        mut touch_cursor,
        mut focus,
        driven,
        owner,
    } = context;
    let touch_events: Vec<_> = touch_messages
        .as_deref()
        .map(|messages| {
            touch_cursor
                .read(messages)
                .filter(|event| event.window == window.0)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let pack_cover = runtime
        .as_ref()
        .is_some_and(|runtime| runtime.resource_pack_loading());
    if driven.is_none()
        && (!window.1.focused || focus.as_ref().is_some_and(|focus| !focus.available()))
        || pack_cover
        || !menu.is_visible()
        || consent.as_ref().is_some_and(|consent| consent.0)
        || runtime.as_ref().is_some_and(|runtime| {
            runtime.server_forms().owns_input() || runtime.credits().owns_input()
        })
    {
        scroll::drive(
            &mut presentation,
            &touches,
            false,
            None,
            &mut gui_scale_drag.scroll_touch,
        );
    }
    let now = time.as_ref().map_or(0.0, |time| time.elapsed_secs_f64());
    if let Some(time) = time {
        menu.advance_death_controls(time.delta_secs_f64());
    }
    menu.preferences.settings.slider_hovered = None;
    if consent.is_some_and(|consent| consent.0) || pack_cover {
        gui_scale_drag.release_captures(&mut menu, &mut presentation);
        keyboard_messages.clear();
        menu.nav.pressed = None;
        menu.nav.hovered = None;
        menu.nav.pointer_down = false;
        *modifiers = MenuModifiers::default();
        if pack_cover {
            keys.reset_all();
            mouse_buttons.reset_all();
        }
        gui_scale_drag.left_held = false;
        if let Some(messages) = mouse_messages.as_deref() {
            gui_scale_drag.mouse_cursor.clear(messages);
        }
        if let Some(messages) = wheel_messages.as_deref() {
            wheel_cursor.clear(messages);
        }
        return;
    }
    menu.refresh_presented_focus(&presentation);
    let (window_entity, window, mut cursor) = window.into_inner();
    if let Some(messages) = mouse_messages.as_deref() {
        let GuiScaleDrag {
            mouse_cursor,
            left_held,
            ..
        } = &mut *gui_scale_drag;
        for input in mouse_cursor.read(messages) {
            if input.window == window_entity && input.button == MouseButton::Left {
                *left_held = input.state == ButtonState::Pressed;
            }
        }
    }
    let wheel: Vec<(f32, bool)> = wheel_messages
        .as_deref()
        .map(|messages| {
            wheel_cursor
                .read(messages)
                .map(|wheel| (wheel.y, wheel.unit == MouseScrollUnit::Pixel))
                .collect()
        })
        .unwrap_or_default();
    if gui_scale_drag.observe_death(
        runtime.as_deref().map(|runtime| &runtime.0),
        &mut menu,
        &mut presentation,
        &mut keyboard_messages,
    ) {
        *modifiers = MenuModifiers::default();
        keys.reset_all();
        mouse_buttons.reset_all();
        crate::physical_input::release_cursor(&mut cursor);
        return;
    }
    if runtime.as_ref().is_some_and(|runtime| {
        runtime.credits().owns_input()
            || runtime.server_forms().owns_input()
                && (!menu.is_visible() || runtime.server_forms().settings_form_active())
            || runtime.data_driven_ui().owns_input() && !menu.is_visible()
    }) {
        gui_scale_drag.release_captures(&mut menu, &mut presentation);
        gui_scale_drag.left_held = false;
        keyboard_messages.clear();
        return;
    }
    menu.nav.pressed = None;
    if driven.is_none()
        && (!window.focused || focus.as_ref().is_some_and(|focus| !focus.available()))
    {
        gui_scale_drag.release_captures(&mut menu, &mut presentation);
        gui_scale_drag.left_held = false;
        if !menu.is_visible()
            && menu
                .preferences
                .settings_options
                .value(SettingId::PauseMenuOnFocusLost)
                != 0
            && !crate::screen_policy::absorbs_input(
                &player_runtime,
                runtime.as_deref().map(|runtime| &runtime.0),
                Some(&menu),
                Some(&presentation),
            )
        {
            menu.open_pause();
            crate::physical_input::release_cursor(&mut cursor);
        }
        *modifiers = MenuModifiers::default();
        keyboard_messages.clear();
        menu.nav.pointer_down = false;
        return;
    }
    if menu.touch_editor_active() {
        if !gui_scale_drag.editor_mode {
            let held = gui_scale_drag.left_held;
            gui_scale_drag.cancel_pointer(&mut menu, &mut presentation);
            gui_scale_drag.left_held = held;
            gui_scale_drag.editor_mode = true;
        }
        modifiers.capture_pressed(&keys);
        if menu_cancel_mouse(Some(&menu), &mouse_buttons).is_some() {
            presentation.touch_editor_key("Escape", modifiers.field());
        }
        for input in keyboard_messages.read() {
            modifiers.observe(input);
            if input.state == ButtonState::Pressed {
                presentation.touch_editor_key(&format!("{:?}", input.key_code), modifiers.field());
            }
        }
        presentation.touch_editor_modifiers(modifiers.field());
        touch_editor::drive(
            &mut menu,
            &mut presentation,
            &touches,
            &touch_events,
            &mut gui_scale_drag,
            window.cursor_position().map(|at| [at.x, at.y]),
            &mouse_buttons,
        );
        keyboard_messages.clear();
        keys.reset_all();
        mouse_buttons.reset_all();
        crate::physical_input::release_cursor(&mut cursor);
        return;
    }
    if !menu.touch_editor_shown() {
        menu.nav.touch_editor_open = false;
        update(&mut presentation, |presentation| {
            presentation.close_touch_editor()
        });
    } else if gui_scale_drag.editor_mode {
        // A popup covers the draft: end its gesture and keep the edits beneath.
        gui_scale_drag.cancel_pointer(&mut menu, &mut presentation);
    }
    gui_scale_drag.editor_touch = None;
    gui_scale_drag.editor_mode = false;
    if !menu.is_visible()
        && runtime
            .as_ref()
            .is_none_or(|runtime| !runtime.ui_focused(&player_runtime))
    {
        // Vanilla desktop input uses fixed F1/F8 shortcuts.
        for (key, option) in HOTKEY_OPTIONS {
            if keys.just_pressed(key) {
                let value = 1 - menu.preferences.settings_options.value(option);
                if menu.preferences.transient_toggles {
                    menu.set_session_option(option, Some(value));
                } else {
                    menu.set_named_option(option, value);
                }
            }
        }
    }
    if !menu.is_visible() {
        gui_scale_drag.release_captures(&mut menu, &mut presentation);
        // Gameplay/chat handled these messages already. In particular, do not
        // replay the Escape that opens pause as "back" on the following frame.
        *modifiers = MenuModifiers::default();
        menu.nav.hovered = None;
        menu.nav.pointer_down = false;
        // Only controller Start consults scene ownership. Escape still drains its ordered keys.
        let world_owns_input = !gamepads.is_empty()
            && owner.is_none_or(|owner| owner.0 == Scene::Gameplay)
            && !(runtime.as_ref()).is_some_and(|runtime| {
                presentation.absorbs_gameplay_input(&player_runtime, runtime, &*menu)
            });
        if menu.open_pause_from_input(&keys, &mut keyboard_messages, &gamepads, world_owns_input) {
            modifiers.capture_pressed(&keys);
            crate::physical_input::release_cursor(&mut cursor);
            keys.reset_all();
        } else if cursor.grab_mode == CursorGrabMode::None
            && mouse_buttons.just_pressed(MouseButton::Left)
            && let Some(press) = window
                .cursor_position()
                .and_then(|position| UiPoint::new(position.x, position.y).ok())
                .and_then(|point| presentation.toast_press_at(point))
        {
            // A free cursor pressing an actionable toast runs its press, and nothing beneath;
            // the held press is not a new one for the menu.
            menu.press_toast(press);
            menu.nav.pointer_down = true;
            mouse_buttons.reset(MouseButton::Left);
        }
        return;
    }

    if menu.preferences.settings.key_remap.is_some() {
        remapping::capture(
            &mut menu,
            &mut keyboard_messages,
            &mut keys,
            &mut mouse_buttons,
            &gamepads,
        );
        return;
    }

    if menu_cancel_mouse(Some(&menu), &mouse_buttons).is_some() && !menu.at_home_root() {
        menu.go_back_from_input();
        gui_scale_drag.cancel_pointer(&mut menu, &mut presentation);
        modifiers.capture_pressed(&keys);
        for input in keyboard_messages.read() {
            modifiers.observe(input);
        }
        keys.reset_all();
        mouse_buttons.reset_all();
        if !menu.is_visible()
            && !menu.play.intents.disconnect
            && let Some(focus) = focus.as_deref_mut()
        {
            focus.authorize_screen_return();
        }
        return;
    }

    let gameplay_pending = menu.gameplay_return_pending();
    let respawn_pending = menu.death.death_loading;
    modifiers.capture_pressed(&keys);
    crate::physical_input::release_cursor(&mut cursor);
    // The join request popup takes the keyboard from any box focused beneath it.
    if menu.join_request_prompted() {
        menu.leave_field();
    }
    let native_settings = presentation.uses_oreui_settings();
    let cursor_position = window.cursor_position();
    let pointer = cursor_position.and_then(|p| UiPoint::new(p.x, p.y).ok());
    menu.preferences.settings.pointer = pointer
        .filter(|_| native_settings)
        .map(|point| presentation.settings_pointer(point));
    let pointer_moved = cursor_position != gui_scale_drag.previous_pointer;
    gui_scale_drag.previous_pointer = cursor_position;
    menu.nav.hovered = pointer.and_then(|position| presentation.hit_test_menu(position));
    menu.preferences.settings.slider_hovered = native_settings
        .then(|| pointer.and_then(|point| presentation.settings_slider_thumb_hit_test(point)))
        .flatten();
    let slider_hovered = menu.preferences.settings.slider_hovered;
    let pointer_can_focus = |action| {
        !native_settings
            || match action {
                launcher::menu::MenuAction::SettingsOption(index, _)
                    if launcher::menu::settings_options::SETTINGS_OPTIONS
                        .get(usize::from(index))
                        .is_some_and(|option| {
                            matches!(
                                option.kind,
                                launcher::menu::settings_options::SettingKind::Slider
                            )
                        }) =>
                {
                    slider_hovered == Some(index)
                }
                _ => true,
            }
    };
    let pointer_pressed = mouse_buttons.pressed(MouseButton::Left) || gui_scale_drag.left_held;
    let pointer_just_pressed = mouse_buttons.just_pressed(MouseButton::Left)
        || (pointer_pressed && !menu.nav.pointer_down);
    if gui_scale_drag.menu_touch.is_none() {
        gui_scale_drag.menu_touch = touches.iter_just_pressed().next().map(|touch| touch.id());
    }
    let touch_owner = gui_scale_drag.menu_touch;
    let server_list_owns_pointer = update(&mut presentation, |presentation| {
        server_list::drive(
            presentation,
            &mut menu,
            pointer,
            pointer_pressed,
            pointer_just_pressed,
            &touches,
            touch_owner,
            &mut gui_scale_drag.server_list_touch,
        )
    });
    let mut preview_owns_pointer = false;
    update(&mut presentation, |presentation| {
        let before = presentation.menu_player_preview_input();
        // A new mouse press on a Home button takes over from a finger rotating the character.
        let home_click = pointer_just_pressed && menu.nav.hovered.is_some() && menu.at_home_root();
        if menu.nav.dialog.is_some()
            || (menu.is_connecting() && menu.catalog.feeds.server_trust.is_some())
            || home_click
        {
            gui_scale_drag.preview_touch = None;
            presentation.menu_player_preview_pointer(Some(menu.screen()), pointer, false, false);
        } else {
            preview_owns_pointer = preview::drive(
                presentation,
                menu.screen(),
                pointer,
                pointer_pressed,
                pointer_just_pressed,
                &touches,
                touch_owner,
                &mut gui_scale_drag.preview_touch,
            );
        }
        before != presentation.menu_player_preview_input()
    });
    if preview_owns_pointer {
        menu.nav.hovered = None;
    }
    let pointer_switch = match (gui_scale_drag.pointer_anchor, cursor_position) {
        (Some(anchor), Some(position)) => anchor.distance_squared(position) > 100.0,
        _ => false,
    };
    if gui_scale_drag.pointer_anchor.is_none() || pointer_switch {
        gui_scale_drag.pointer_anchor = cursor_position;
    }
    if pointer_switch || pointer_just_pressed || !wheel.is_empty() {
        menu.nav.input_mode = MenuInputMode::Mouse;
    }
    if (pointer_moved || pointer_just_pressed)
        && let Some(action) = menu.nav.hovered.filter(|action| pointer_can_focus(*action))
    {
        menu.focus_pointer(action);
    }
    if native_settings
        && let Some(point) = pointer
        && let Some(row) = presentation.settings_slider_thumb_hit_test(point)
    {
        menu.nav.hovered = Some(settings_pointer::slider_thumb_action(&menu, row));
    }
    menu.nav.pointer_down = pointer_pressed;
    if menu.screen() == launcher::menu::MenuScreen::Settings
        && !pointer_pressed
        && gui_scale_drag.captured
        && let Some(point) = pointer
    {
        // Movement can arrive in the same frame as the release.
        settings_pointer::gui_scale_drag(
            &mut menu,
            &presentation,
            point,
            gui_scale_drag.gui_scale_track,
            true,
        );
    }
    if menu.screen() != launcher::menu::MenuScreen::Settings
        || !pointer_pressed && gui_scale_drag.captured
    {
        gui_scale_drag.finish_gui_scale_drag(&mut menu);
    }
    if let Some(point) = pointer {
        for (notches, pixels) in wheel {
            presentation.scroll_menu(point, notches, pixels);
        }
    }
    // A scrollbar press or drag scrolls instead of pressing what lies beneath.
    let on_scrollbar = server_list_owns_pointer
        || preview_owns_pointer
        || (presentation.menu_scroll_dragging()
            && presentation.drag_menu_scroll(pointer, pointer_pressed))
        || (pointer_just_pressed
            && pointer.is_some_and(|point| presentation.press_menu_scrollbar(point)));
    if on_scrollbar {
        menu.nav.hovered = None;
    }
    let scrolled = scroll::drive(
        &mut presentation,
        &touches,
        !server_list_owns_pointer && !preview_owns_pointer,
        touch_owner,
        &mut gui_scale_drag.scroll_touch,
    );
    if scrolled.is_some() {
        gui_scale_drag.touch_press = None;
        menu.nav.pressed = None;
    }
    let press = |menu: &mut MenuRuntime, action, sound: bool| {
        let action = if native_settings {
            menu.live_settings_action(action)
        } else {
            action
        };
        if sound {
            presentation.play_menu_press_sound(action);
        }
        menu.activate_from_input(action);
    };
    update_slider(
        &mut menu,
        &presentation,
        pointer,
        pointer_pressed,
        pointer_just_pressed && !on_scrollbar,
        gui_scale_drag.touch_slider.is_some() || gui_scale_drag.touch_holds_gui_scale(),
        native_settings,
    );
    if pointer_just_pressed
        && !on_scrollbar
        && !gui_scale_drag.touch_holds_gui_scale()
        && matches!(
            menu.nav.hovered,
            Some(launcher::menu::MenuAction::SettingsScale(_))
        )
        && pointer.is_some_and(|point| presentation.gui_scale_drag_fraction(point, None).is_some())
    {
        gui_scale_drag.captured = pointer_pressed;
        gui_scale_drag.gui_scale_track = presentation.gui_scale_slider_track();
        if native_settings && let Some(action) = menu.nav.hovered {
            menu.leave_field();
            menu.focus_pointer(action);
        }
    }
    if gui_scale_drag.captured
        && pointer_pressed
        && let Some(point) = pointer
        && let Some(action) = settings_pointer::gui_scale_drag(
            &mut menu,
            &presentation,
            point,
            gui_scale_drag.gui_scale_track,
            true,
        )
    {
        menu.nav.hovered = Some(action);
    }
    // A press inside a text box also puts its caret at the nearest character.
    let mut caret_press = None;
    if pointer_just_pressed
        && !on_scrollbar
        && !gui_scale_drag.captured
        && !gui_scale_drag.touch_holds_gui_scale()
        && let Some(action) = menu.nav.hovered
    {
        if native_settings {
            gui_scale_drag.pending_press = (menu.preferences.settings_input.slider_drag.is_none()
                && menu.preferences.settings_input.shader_slider_drag.is_none())
            .then_some(action);
            menu.nav.pressed = Some(action);
            if pointer_can_focus(action) {
                menu.focus_pointer(action);
            }
            // The press sounds now, though the control only acts on its release.
            presentation.play_menu_press_sound(action);
        } else {
            press(&mut menu, action, true);
            caret_press = pointer.zip(action.text_field());
        }
    }
    if pointer_pressed {
        if let Some(action) = gui_scale_drag.pending_press
            && native_release_action(action, menu.nav.hovered).is_some()
        {
            menu.nav.pressed = Some(action);
        }
    } else if let Some(action) = gui_scale_drag.pending_press.take()
        && native_settings
        && let Some(action) = native_release_action(action, menu.nav.hovered)
    {
        press(&mut menu, action, false);
        caret_press = pointer.zip(action.text_field());
    }
    caret_press = touch::drive(
        &mut menu,
        &presentation,
        &touches,
        &touch_events,
        &mut gui_scale_drag,
        native_settings,
        server_list_owns_pointer,
        scrolled,
        now,
    )
    .or(caret_press);
    if let Some((point, field)) = caret_press
        && menu.text.field == Some(field)
        && let Some(byte) = presentation.menu_caret_at(point, field, menu.field_text(field))
    {
        menu.place_caret(byte);
    }
    menu.resume_from_start(&gamepads);
    for gamepad in &gamepads {
        if gamepad.get_just_pressed().next().is_some() {
            menu.nav.input_mode = MenuInputMode::Gamepad;
        }
        if gamepad.just_pressed(GamepadButton::DPadLeft) {
            menu.move_horizontal_focus(-1);
        }
        if gamepad.just_pressed(GamepadButton::DPadRight) {
            menu.move_horizontal_focus(1);
        }
        if gamepad.just_pressed(GamepadButton::LeftTrigger) {
            menu.step_play_tab(-1);
        }
        if gamepad.just_pressed(GamepadButton::RightTrigger) {
            menu.step_play_tab(1);
        }
        if gamepad.just_pressed(GamepadButton::DPadUp) {
            menu.move_directional_focus(launcher::menu::view::SettingsFocusAxis::Vertical, -1);
        }
        if gamepad.just_pressed(GamepadButton::DPadDown) {
            menu.move_directional_focus(launcher::menu::view::SettingsFocusAxis::Vertical, 1);
        }
        if gamepad.just_pressed(
            crate::menu::settings_options::control_bindings::gamepad_button(
                &menu.preferences.settings_options,
                GamepadButton::South,
            ),
        ) {
            select_focused(&mut menu, &presentation);
        }
        if gamepad.just_pressed(
            crate::menu::settings_options::control_bindings::gamepad_button(
                &menu.preferences.settings_options,
                GamepadButton::East,
            ),
        ) {
            gui_scale_drag.back_from_input(&mut menu, &mut presentation);
        }
    }
    for input in keyboard_messages.read() {
        modifiers.observe(input);
        if input.state != ButtonState::Pressed || !menu.is_visible() {
            continue;
        }
        if matches!(
            input.key_code,
            KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
                | KeyCode::Tab
                | KeyCode::BracketLeft
                | KeyCode::BracketRight
        ) {
            menu.nav.input_mode = MenuInputMode::Keyboard;
        }
        if input.key_code == KeyCode::KeyF && modifiers.shortcut() && menu.focus_settings_search() {
            continue;
        }
        // Caret and deletion keys come first: Backspace and Delete carry control
        // text that the shortcut guard below would otherwise swallow.
        if menu.edit_key(input.key_code, modifiers.shift(), modifiers.shortcut()) {
            continue;
        }
        if modifiers.shortcut() && menu.has_focused_field() {
            match input.key_code {
                KeyCode::KeyA => {
                    menu.select_all_text();
                    continue;
                }
                KeyCode::KeyC => {
                    if let Some(text) = menu.selected_text() {
                        let _ = clipboard.write_text(text.to_owned());
                    }
                    continue;
                }
                KeyCode::KeyV => {
                    let maximum = menu.remaining_text_capacity();
                    if let Some(text) = clipboard.read_text_bounded(maximum) {
                        menu.edit_text(&text);
                    }
                    continue;
                }
                _ => {}
            }
            if input.text.is_some() {
                continue;
            }
        }
        match input.key_code {
            // A held key's repeats keep moving focus and typing but never go back or activate.
            KeyCode::Escape | KeyCode::Backspace | KeyCode::Enter | KeyCode::NumpadEnter
                if input.repeat => {}
            KeyCode::Space if input.repeat && !menu.has_focused_field() => {}
            KeyCode::Escape => gui_scale_drag.back_from_input(&mut menu, &mut presentation),
            // A Menu Cancel key goes back like Escape unless a field or slider takes typed keys.
            key if !input.repeat
                && !menu.has_focused_field()
                && menu.typed_slider(input.text.as_deref()).is_none()
                && crate::menu::settings_options::control_bindings::menu_cancel_key(
                    Some(&*menu),
                    key,
                ) =>
            {
                gui_scale_drag.back_from_input(&mut menu, &mut presentation)
            }
            KeyCode::Backspace if native_settings => {
                gui_scale_drag.back_from_input(&mut menu, &mut presentation)
            }
            KeyCode::ArrowUp => {
                menu.move_directional_focus(launcher::menu::view::SettingsFocusAxis::Vertical, -1)
            }
            KeyCode::ArrowLeft => menu.move_horizontal_focus(-1),
            KeyCode::ArrowDown => {
                menu.move_directional_focus(launcher::menu::view::SettingsFocusAxis::Vertical, 1)
            }
            KeyCode::ArrowRight => menu.move_horizontal_focus(1),
            KeyCode::Tab => menu.move_focus(if modifiers.shift() { -1 } else { 1 }),
            KeyCode::BracketLeft if !input.repeat && !menu.has_focused_field() => {
                menu.step_play_tab(-1)
            }
            KeyCode::BracketRight if !input.repeat && !menu.has_focused_field() => {
                menu.step_play_tab(1)
            }
            KeyCode::Enter | KeyCode::NumpadEnter
                if menu.text.field == Some(MenuField::WebsiteCode) =>
            {
                menu.submit_website_link();
            }
            KeyCode::Enter | KeyCode::NumpadEnter
                if menu.text.field == Some(MenuField::TouchLayoutCode) =>
            {
                menu.activate(launcher::menu::MenuAction::TouchLayout(
                    launcher::menu::settings_options::touch_layout::TouchLayoutAction::PreviewCode,
                ));
            }
            KeyCode::Enter | KeyCode::NumpadEnter
                if menu.text.field == Some(MenuField::SkinName) =>
            {
                menu.activate(launcher::menu::MenuAction::DressingRoom(
                    launcher::dressing_room::Action::SaveRename,
                ));
            }
            KeyCode::Enter | KeyCode::NumpadEnter => select_focused(&mut menu, &presentation),
            KeyCode::Space if native_settings && !menu.has_focused_field() => {
                select_focused(&mut menu, &presentation)
            }
            _ if !modifiers.shortcut() => {
                if let Some(text) = input.text.as_deref()
                    && (menu.has_focused_field() || menu.type_slider_value(text))
                {
                    menu.edit_text(text);
                }
            }
            _ => {}
        }
    }
    if let Some((point, notches)) = menu.nav.navigation_focus.regions.take_scroll() {
        presentation.scroll_menu(point, notches, false);
    }
    if (!menu.is_visible()
        || (!gameplay_pending && menu.gameplay_return_pending())
        || (!respawn_pending && menu.death.death_loading)
        || menu.nav.pressed == Some(launcher::menu::MenuAction::ServerTrust(true)))
        && !menu.play.intents.disconnect
        && let Some(focus) = focus.as_deref_mut()
    {
        focus.authorize_screen_return();
    }
    if menu.screen() != launcher::menu::MenuScreen::Settings
        || !gui_scale_drag.captured && !gui_scale_drag.touch_holds_gui_scale()
    {
        gui_scale_drag.finish_gui_scale_drag(&mut menu);
    }
    let mouse_input = menu.nav.input_mode.mouse();
    if let Some(pointer) = menu.preferences.settings.slider_pointer.as_mut()
        && usize::from(pointer.option) != SettingId::GuiScale.index()
    {
        pointer.mouse_input = mouse_input;
    }
    // The menu owns the pointer and keyboard for this frame. This also keeps
    // the camera's recapture-on-click path from turning a menu click into a
    // gameplay attack or mouse grab.
    keys.reset_all();
    mouse_buttons.reset_all();
}

#[cfg(test)]
mod gui_scale_drag_tests;

#[cfg(test)]
mod settings_search_tests;

#[cfg(test)]
mod settings_slider_tests;

#[cfg(test)]
mod sign_in_tests;

#[cfg(test)]
mod death_tests;

#[cfg(test)]
mod play_tab_tests;

#[cfg(test)]
mod press_sound_tests;

#[cfg(test)]
mod server_list_tests;
