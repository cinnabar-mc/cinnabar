//! Routes cancel input through selected controls before leaving the menu.

use super::*;
use bevy::prelude::DetectChangesMut;
use launcher::menu::flow::MenuInputOwner;

impl GuiScaleDrag {
    /// Whether the current finger owns the GUI-scale slider.
    pub(super) fn touch_holds_gui_scale(&self) -> bool {
        matches!(
            self.touch_press,
            Some((_, launcher::menu::MenuAction::SettingsScale(_), _))
        )
    }

    /// Drops the original track and pointer feedback when the scale drag is over.
    pub(super) fn finish_gui_scale_drag(&mut self, menu: &mut MenuRuntime) {
        self.captured = false;
        self.gui_scale_track = None;
        if self.touch_holds_gui_scale() {
            self.touch_press = None;
        }
        if menu
            .preferences
            .settings
            .slider_pointer
            .is_some_and(|pointer| usize::from(pointer.option) == SettingId::GuiScale.index())
        {
            menu.preferences.settings.slider_pointer = None;
        }
    }

    /// Handles Back and ends a scale drag even if Settings consumes Back locally.
    pub(super) fn back_from_input(
        &mut self,
        menu: &mut MenuRuntime,
        presentation: &mut impl DetectChangesMut<Inner = UiPresentationResource>,
    ) {
        menu.go_back_from_input();
        if self.gui_scale_track.is_some() {
            self.cancel_pointer(menu, presentation);
        }
    }

    /// Drops every pointer and finger capture on the menu. The physical button state
    /// (`left_held`, `pointer_down`) and the pressed action stay for the caller to settle.
    /// The presentation is marked changed only when it held a gesture, so idle frames leave
    /// the UI frame's revision alone.
    pub(super) fn release_captures(
        &mut self,
        menu: &mut MenuRuntime,
        presentation: &mut impl DetectChangesMut<Inner = UiPresentationResource>,
    ) {
        crate::ui_resources::update(presentation, |presentation| {
            let scrolling = presentation.menu_touch_scrolling();
            if scrolling {
                presentation.move_menu_touch_scroll(None, false);
            }
            scrolling
                | presentation.cancel_touch_editor_pointer()
                | presentation.cancel_menu_player_preview_input()
                | presentation.cancel_menu_server_list_input()
        });
        self.captured = false;
        self.gui_scale_track = None;
        self.pending_press = None;
        self.touch_press = None;
        self.touch_slider = None;
        self.preview_touch = None;
        self.server_list_touch = None;
        self.scroll_touch = None;
        self.menu_touch = None;
        self.editor_touch = None;
        menu.preferences.settings.slider_pointer = None;
        menu.preferences.settings_input.slider_drag = None;
        menu.preferences.settings_input.shader_slider_drag = None;
    }

    /// Releases gestures and the held button when Back replaces the screen beneath the pointer.
    pub(super) fn cancel_pointer(
        &mut self,
        menu: &mut MenuRuntime,
        presentation: &mut impl DetectChangesMut<Inner = UiPresentationResource>,
    ) {
        self.release_captures(menu, presentation);
        self.left_held = false;
        menu.nav.pointer_down = false;
        menu.nav.pressed = None;
    }
}

impl MenuRuntime {
    /// A selected vanilla edit box consumes cancel before the screen handles it, unless another
    /// layer covers that screen.
    pub(in crate::menu) fn go_back_from_input(&mut self) {
        if self.input_owner() != MenuInputOwner::Screen {
            self.go_back();
            return;
        }
        if self.cancel_setting_value() {
            return;
        }
        if self.nav.screen == launcher::menu::MenuScreen::Settings
            && !self.is_connecting()
            && self.preferences.touch_layout.close_preview()
        {
            return;
        }
        if self.nav.screen == launcher::menu::MenuScreen::Settings
            && (!self.text.settings_query.as_str().is_empty()
                || self.preferences.settings.filter != Default::default())
            && self.preferences.settings.slider_selected.is_none()
            && self.preferences.settings.key_remap.is_none()
            && self.preferences.settings.dropdown.is_none()
        {
            if self.text.settings_query.as_str().is_empty() {
                self.activate(launcher::menu::MenuAction::SettingsFilter(
                    self.preferences.settings.filter,
                ));
            } else {
                self.activate(launcher::menu::MenuAction::ClearSettingsSearch);
            }
            return;
        }
        if self.nav.screen == launcher::menu::MenuScreen::Settings
            && self.preferences.settings.section == launcher::menu::settings_storage::SECTION_INDEX
            && !self.text.storage_query.as_str().is_empty()
        {
            self.activate(launcher::menu::MenuAction::SettingsStorage(
                launcher::menu::settings_storage::StorageAction::ClearSearch,
            ));
            return;
        }
        if self.clear_settings_slider_selection() {
            return;
        }
        if self.nav.screen == launcher::menu::MenuScreen::Inbox
            && (self.catalog.feeds.inbox_state.opened.is_some()
                || self.catalog.feeds.inbox_state.delete_pending.is_some()
                || self.catalog.feeds.inbox_state.filters)
        {
            self.activate_inbox(launcher::menu::inbox::Action::Cancel);
            return;
        }
        if self.nav.screen == launcher::menu::MenuScreen::AddServer && self.text.field.is_some() {
            self.edit_field(|editor| editor.place_cursor(editor.cursor_byte()));
            self.text.field = None;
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
        menu.preferences.settings.section = launcher::menu::settings_storage::SECTION_INDEX;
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
                menu.nav.screen = MenuScreen::AddServer;
                menu.text.field = Some(MenuField::Name);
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
                app.world_mut().resource_mut::<MenuRuntime>().text.field = Some(MenuField::Name);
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

    /// With this file loaded, every click used to go back instead of reaching the menu.
    #[test]
    fn a_saved_left_button_menu_cancel_does_not_turn_clicks_into_back() {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.preferences.settings_options = std::sync::Arc::new(
            launcher::menu::settings_options::SettingsOptions::decode(
                br#"{"keys":{"key.menuCancel":257}}"#,
            )
            .unwrap(),
        );
        menu.show_world();
        menu.open_pause();
        menu.activate(MenuAction::PauseSettings);
        let mut app = harness(menu);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        let menu = app.world().resource::<MenuRuntime>();
        assert_eq!(menu.screen(), MenuScreen::Settings);
        assert!(
            menu.nav.pointer_down,
            "the menu's own pointer sees the press"
        );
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

    /// A field missed here leaves a lifted finger owning later input.
    #[test]
    fn releasing_captures_drops_every_finger_and_only_back_drops_the_held_button() {
        for back in [false, true] {
            let mut world = World::new();
            world.insert_resource(UiPresentationResource(Box::new(
                UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap(),
            )));
            let mut presentation = world.resource_mut::<UiPresentationResource>();
            let mut menu = MenuRuntime::new(true, 2, "Player".into());
            menu.nav.pointer_down = true;
            menu.nav.pressed = Some(MenuAction::AddBack);
            menu.preferences.settings_input.slider_drag = Some(0);
            let finger = Some(7);
            let mut drag = GuiScaleDrag {
                left_held: true,
                captured: true,
                touch_slider: Some((7, 0, None)),
                pending_press: Some(MenuAction::AddBack),
                touch_press: Some((7, MenuAction::AddBack, UiPoint::new(0.0, 0.0).unwrap())),
                preview_touch: finger,
                server_list_touch: finger,
                scroll_touch: finger,
                menu_touch: finger,
                editor_touch: Some(touch_editor::Capture::begin(&mut presentation, 7, [0.0; 2])),
                ..Default::default()
            };
            if back {
                drag.cancel_pointer(&mut menu, &mut presentation);
            } else {
                drag.release_captures(&mut menu, &mut presentation);
            }
            assert_eq!(drag.scroll_touch, None);
            assert_eq!(drag.server_list_touch, None);
            assert!(drag.editor_touch.is_none());
            assert_eq!(drag.preview_touch, None);
            assert_eq!(drag.menu_touch, None);
            assert_eq!(drag.touch_slider, None);
            assert_eq!(drag.pending_press, None);
            assert!(drag.touch_press.is_none());
            assert!(!drag.captured);
            assert_eq!(menu.preferences.settings_input.slider_drag, None);
            assert_eq!(drag.left_held, !back);
            assert_eq!(menu.nav.pointer_down, !back);
            assert_eq!(menu.nav.pressed.is_some(), !back);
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
            .insert_resource(UiPresentationResource(Box::new(
                UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap(),
            )))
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
