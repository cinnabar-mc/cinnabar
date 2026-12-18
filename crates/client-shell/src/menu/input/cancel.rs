//! Routes cancel input through selected controls before leaving the menu.

use super::*;

impl GuiScaleDrag {
    /// Releases gestures when Back replaces the screen beneath the pointer.
    pub(super) fn cancel_pointer(
        &mut self,
        menu: &mut MenuRuntime,
        presentation: &mut UiPresentationRuntime,
    ) {
        presentation.cancel_menu_player_preview_input();
        presentation.cancel_menu_server_list_input();
        self.captured = false;
        self.left_held = false;
        self.pending_press = None;
        self.touch_press = None;
        self.touch_slider = None;
        self.preview_touch = None;
        self.server_list_touch = None;
        self.menu_touch = None;
        self.scroll_touch = None;
        presentation.move_menu_touch_scroll(None, false);
        menu.pointer_down = false;
        menu.pressed = None;
        menu.settings.slider_pointer = None;
        menu.settings_input.slider_drag = None;
        menu.settings_input.shader_slider_drag = None;
    }
}

impl MenuRuntime {
    /// A selected vanilla edit box consumes cancel before the screen handles it.
    pub(super) fn go_back_from_input(&mut self) {
        if self.touch_layout.preview.take().is_some() {
            self.touch_layout.copied = false;
            return;
        }
        if self.sign_in_focus().is_some() || self.join_request_prompted() {
            self.go_back();
            return;
        }
        if self.screen == launcher::menu::MenuScreen::Settings
            && self.dialog.is_none()
            && (!self.settings_query.as_str().is_empty()
                || self.settings.filter != Default::default())
            && self.settings.slider_selected.is_none()
            && self.settings.key_remap.is_none()
            && self.settings.dropdown.is_none()
        {
            if self.settings_query.as_str().is_empty() {
                self.activate(launcher::menu::MenuAction::SettingsFilter(
                    self.settings.filter,
                ));
            } else {
                self.activate(launcher::menu::MenuAction::ClearSettingsSearch);
            }
            return;
        }
        if self.screen == launcher::menu::MenuScreen::Settings
            && self.settings.section == launcher::menu::settings_storage::SECTION_INDEX
            && self.dialog.is_none()
            && !self.storage_query.as_str().is_empty()
        {
            self.activate(launcher::menu::MenuAction::SettingsStorage(
                launcher::menu::settings_storage::StorageAction::ClearSearch,
            ));
            return;
        }
        if self.clear_settings_slider_selection() {
            return;
        }
        if self.screen == launcher::menu::MenuScreen::Inbox
            && (self.feeds.inbox_state.opened.is_some()
                || self.feeds.inbox_state.delete_pending.is_some()
                || self.feeds.inbox_state.filters)
        {
            self.activate_inbox(launcher::menu::inbox::Action::Cancel);
            return;
        }
        if self.screen == launcher::menu::MenuScreen::AddServer && self.field.is_some() {
            self.edit_field(|editor| editor.place_cursor(editor.cursor_byte()));
            self.field = None;
            return;
        }
        self.go_back();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;
    use launcher::menu::{MenuAction, MenuScreen};

    #[test]
    fn escape_clears_pack_search_and_leaving_settings_resets_it() {
        use launcher::menu::{MenuAction, MenuField, MenuScreen, settings_storage::StorageAction};
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.settings.section = launcher::menu::settings_storage::SECTION_INDEX;
        menu.activate(MenuAction::SettingsStorage(StorageAction::Search));
        menu.edit_text("islands");
        assert_eq!(menu.view().storage_query, "islands");
        assert_eq!(menu.view().field, Some(MenuField::StorageQuery));
        menu.go_back_from_input();
        assert_eq!(menu.view().screen, MenuScreen::Settings);
        assert!(menu.view().storage_query.is_empty());
        menu.edit_text("harbor");
        menu.activate(MenuAction::AddBack);
        assert!(menu.view().storage_query.is_empty());
    }
    #[test]
    fn escape_clears_search_before_leaving_settings_and_reopening_starts_empty() {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.activate(MenuAction::SearchSettings);
        menu.edit_text("vsync");
        menu.go_back_from_input();
        assert_eq!(menu.view().screen, MenuScreen::Settings);
        assert!(menu.view().settings_query.is_empty());
        menu.edit_text("gamma");
        menu.activate(MenuAction::AddBack);
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        assert!(menu.view().settings_query.is_empty());
    }

    #[test]
    fn mouse_back_retains_held_menu_modifiers_and_observes_releases() {
        use bevy::input::keyboard::Key;
        for key in [KeyCode::ControlLeft, KeyCode::SuperLeft, KeyCode::ShiftLeft] {
            for release_with_back in [false, true] {
                let mut menu = MenuRuntime::new(true, 2, "Player".into());
                menu.screen = MenuScreen::AddServer;
                menu.field = Some(MenuField::Name);
                menu.edit_text("abcd");
                let mut app = harness(menu);
                let window = app
                    .world_mut()
                    .query_filtered::<Entity, With<PrimaryWindow>>()
                    .single(app.world())
                    .unwrap();
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .press(key);
                app.update();
                if release_with_back {
                    app.world_mut().write_message(KeyboardInput {
                        key_code: key,
                        logical_key: Key::Unidentified(
                            bevy::input::keyboard::NativeKey::Unidentified,
                        ),
                        state: ButtonState::Released,
                        text: None,
                        repeat: false,
                        window,
                    });
                }
                app.world_mut()
                    .resource_mut::<ButtonInput<MouseButton>>()
                    .press(MouseButton::Back);
                app.update();
                assert_eq!(
                    app.world().resource::<MenuRuntime>().screen(),
                    MenuScreen::AddServer
                );
                app.world_mut().resource_mut::<MenuRuntime>().field = Some(MenuField::Name);
                let shortcut = if key == KeyCode::ShiftLeft {
                    KeyCode::ArrowLeft
                } else {
                    KeyCode::KeyA
                };
                app.world_mut().write_message(KeyboardInput {
                    key_code: shortcut,
                    logical_key: Key::Character("a".into()),
                    state: ButtonState::Pressed,
                    text: (shortcut == KeyCode::KeyA).then(|| "a".into()),
                    repeat: false,
                    window,
                });
                app.update();
                let menu = app.world().resource::<MenuRuntime>();
                assert_eq!(
                    menu.selected_text().is_some(),
                    !release_with_back,
                    "key={key:?}, release={release_with_back}"
                );
            }
        }
    }

    #[test]
    fn mouse_back_returns_one_menu_level_without_a_keyboard_binding() {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.show_world();
        menu.open_pause();
        menu.activate(MenuAction::PauseSettings);
        assert_eq!(menu.screen(), MenuScreen::Settings);
        let mut app = harness(menu);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Back);
        app.update();
        let menu = app.world().resource::<MenuRuntime>();
        assert_eq!(menu.screen(), MenuScreen::Pause);
        assert!(
            menu.is_visible(),
            "one Back press does not also dismiss pause"
        );
        app.update();
        assert!(app.world().resource::<MenuRuntime>().is_visible());
    }

    #[test]
    fn chat_settings_back_consumes_same_frame_enter_without_reopening_home() {
        use bevy::input::keyboard::{Key, NativeKey};
        use client_state::CursorFocus;

        for enter in [KeyCode::Enter, KeyCode::NumpadEnter] {
            let mut menu = MenuRuntime::new(false, 2, "Player".into());
            menu.open_chat_settings();
            let mut app = harness(menu);
            let window = app
                .world_mut()
                .query_filtered::<Entity, With<PrimaryWindow>>()
                .single(app.world())
                .unwrap();
            let mut focus = CursorFocus::default();
            focus.begin_frame(false);
            focus.begin_frame(true);
            focus.record_activation(true);
            app.insert_resource(focus);
            for key_code in [KeyCode::Escape, enter] {
                app.world_mut().write_message(KeyboardInput {
                    key_code,
                    logical_key: Key::Unidentified(NativeKey::Unidentified),
                    state: ButtonState::Pressed,
                    text: None,
                    repeat: false,
                    window,
                });
            }
            app.update();
            assert!(!app.world().resource::<MenuRuntime>().is_visible());
            assert!(app.world().resource::<CursorFocus>().capture_allowed());

            app.world_mut().resource_mut::<MenuRuntime>().open_pause();
            app.update();
            assert_eq!(
                app.world().resource::<MenuRuntime>().scene(),
                Some(MenuScreen::Pause),
                "the consumed Enter must not activate Resume on the next frame"
            );
        }
    }

    /// Runs production menu input with an original font fixture and a focused window.
    fn harness(menu: MenuRuntime) -> App {
        let mut app = App::new();
        app.add_message::<KeyboardInput>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Touches>()
            .init_resource::<MenuClipboard>()
            .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
                1,
            )))
            .insert_resource(menu)
            .insert_resource(UiPresentationResource(
                UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap(),
            ))
            .add_systems(Update, drive_menu_input);
        app.world_mut().spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ));
        app
    }
}
