//! Settings actions stay separate from launcher navigation.

use std::sync::Arc;
use {
    crate::menu::MenuRuntime,
    launcher::menu::{
        MenuAction, MenuField,
        settings_options::{SettingId, macro_row},
    },
};

impl MenuRuntime {
    /// Whether the settings category is replaced by search results.
    pub(in crate::menu) fn settings_search_active(&self) -> bool {
        self.preferences
            .settings
            .filter
            .search_active(self.text.settings_query.as_str())
    }

    pub(in crate::menu) fn focus_settings_search(&mut self) -> bool {
        if self.nav.screen != launcher::menu::MenuScreen::Settings
            || self.nav.dialog.is_some()
            || self.preferences.settings.dropdown.is_some()
            || self.sign_in_focus().is_some()
            || self.join_request_prompted()
            || self.has_shader_option_work()
            || self.preferences.settings.key_remap.is_some()
            || self.content.global_resources.settings.is_some()
        {
            return false;
        }
        self.activate(MenuAction::SearchSettings);
        self.focus_pointer(MenuAction::SearchSettings);
        true
    }

    /// Whether binding capture currently owns desktop input.
    pub fn is_remapping_key(&self) -> bool {
        self.preferences.settings.key_remap.is_some()
    }

    /// Applies settings navigation and edits without starting a game session.
    pub(in crate::menu) fn activate_settings(&mut self, action: MenuAction) {
        match action {
            MenuAction::GyroRecenter => self.preferences.settings.gyro.recenter = true,
            MenuAction::GyroCalibrate | MenuAction::GyroReset => {
                let gyro = &mut self.preferences.settings.gyro;
                gyro.revision = gyro.revision.wrapping_add(1);
                gyro.progress = 0.;
                gyro.recommended = None;
                gyro.calibrating = action == MenuAction::GyroCalibrate;
                gyro.status = if gyro.calibrating {
                    "Hold still for 2 seconds"
                } else {
                    "Calibration reset"
                };
                if action == MenuAction::GyroReset {
                    self.save_gyro_bias([0.; 3]);
                }
            }
            MenuAction::TouchLayout(action) => self.activate_touch_layout(action),
            MenuAction::EditTouchControls
                if self.nav.touch_available
                    && self.nav.screen == launcher::menu::MenuScreen::Settings =>
            {
                self.text.field = None;
                self.preferences.touch_layout.close_preview();
                self.nav.touch_editor_open = true;
            }
            MenuAction::SearchSettings => {
                self.preferences.settings.slider_selected = None;
                self.preferences.settings.dropdown = None;
                self.preferences.settings.key_remap = None;
            }
            MenuAction::SettingsTab(tab) => {
                self.preferences.settings.video_tab = tab;
                self.preferences.settings.slider_selected = None;
                self.preferences.settings.dropdown = None;
            }
            MenuAction::SettingsFilter(filter) => {
                self.preferences.settings.filter = if self.preferences.settings.filter == filter {
                    Default::default()
                } else {
                    filter
                };
                if self.settings_search_active() {
                    self.clear_website_link();
                }
                self.preferences.settings.slider_selected = None;
                self.preferences.settings.key_remap = None;
                self.preferences.settings.dropdown = None;
            }
            MenuAction::SettingsFavorite(id) => {
                Arc::make_mut(&mut self.preferences.settings_options).toggle_favorite(id);
                if let Some(external) = &mut self.external {
                    external.preferences_dirty = true;
                } else {
                    self.preferences.settings_dirty = true;
                }
            }
            MenuAction::SettingsResetOption(id) => self.reset_option(id),
            MenuAction::SettingsLocate(..) | MenuAction::SettingsLocateKey(_) => {
                let (panel, target) = action.settings_destination().unwrap();
                self.activate_settings_section(panel.section().definition().index);
                if let Some(tab) = panel.video_tab() {
                    self.preferences.settings.video_tab = tab;
                }
                let target = if let MenuAction::SettingsLocate(_, id) = target {
                    let index = id.index() as u16;
                    let current = self.preferences.settings_options.value(id);
                    let edit =
                        self.live_settings_action(MenuAction::SettingsOption(index, current));
                    self.preferences
                        .settings_input
                        .actions
                        .iter()
                        .copied()
                        .find_map(|action| match action {
                            MenuAction::SettingsFullscreen(_) if id == SettingId::FullScreen => {
                                Some(self.live_settings_action(action))
                            }
                            MenuAction::SettingsScale(_) if id == SettingId::GuiScale => {
                                Some(action)
                            }
                            MenuAction::SettingsDropdown(row) if row == index => Some(action),
                            _ => crate::menu::focus::same_control(action, edit).then_some(edit),
                        })
                        .unwrap_or(MenuAction::SettingsSection(
                            self.preferences.settings.section,
                        ))
                } else {
                    target
                };
                self.preferences.settings_input.actions = vec![target];
                self.nav.focused = 0;
            }
            MenuAction::ClearSettingsSearch => {
                self.text.settings_query.set_text("");
                self.preferences.settings.slider_selected = None;
                self.preferences.settings.dropdown = None;
                self.focus_field(MenuField::SettingsQuery);
                self.preferences.settings_input.actions = vec![MenuAction::SearchSettings];
                self.nav.focused = 0;
            }
            MenuAction::SettingsResetChat => self.reset_chat_settings(),
            MenuAction::SettingsScale(percent) => self.set_gui_scale_percent(percent),
            MenuAction::SettingsFullscreen(fullscreen) => {
                self.display.fullscreen = fullscreen;
                self.display.fullscreen_change = Some(fullscreen);
            }
            MenuAction::SettingsSection(section) => {
                if section != self.preferences.settings.section {
                    self.leave_settings_page();
                }
                self.text.settings_query.set_text("");
                self.preferences.settings.slider_selected = None;
                self.preferences.settings.filter = Default::default();
                self.preferences.settings.section = section;
                if section == launcher::menu::settings_storage::SECTION_INDEX {
                    self.refresh_storage();
                }
                self.preferences.settings.dropdown = None;
                self.preferences.settings.key_remap = None;
            }
            MenuAction::SettingsOption(index, value) => {
                if self.preferences.settings.dropdown == Some(index) {
                    self.preferences.settings_input.actions =
                        vec![MenuAction::SettingsDropdown(index)];
                    self.nav.focused = 0;
                }
                self.set_option(index, value);
                self.preferences.settings.dropdown = None;
            }
            MenuAction::SettingsVideoPreset(preset) => {
                let overrides = self.preferences.session_overrides.len();
                self.preferences.session_overrides.retain(|preference| {
                    !launcher::menu::settings_options::video_presets::VideoPreset::controls(
                        launcher::menu::settings_options::SETTINGS_OPTIONS[preference.index()].id,
                    )
                });
                let changed = Arc::make_mut(&mut self.preferences.settings_options)
                    .apply_video_preset(preset);
                if changed || overrides != self.preferences.session_overrides.len() {
                    self.preferences.settings_dirty = true;
                    self.preferences.settings_apply = true;
                }
                self.preferences.settings.dropdown = None;
                self.preferences.settings.slider_selected = None;
            }
            MenuAction::SettingsLanguage(index) => self.set_language(index),
            MenuAction::SettingsDropdown(index) => {
                self.preferences.settings.dropdown =
                    (self.preferences.settings.dropdown != Some(index)).then_some(index);
                self.preferences.settings_input.actions =
                    vec![if self.preferences.settings.dropdown.is_some() {
                        MenuAction::SettingsOption(
                            index,
                            self.preferences.settings_options.get(usize::from(index)),
                        )
                    } else {
                        MenuAction::SettingsDropdown(index)
                    }];
                self.nav.focused = 0;
            }
            MenuAction::SettingsResetGroup(group) => {
                self.nav.dialog = Some(launcher::menu::MenuDialog::SettingsResetGroup(group))
            }
            MenuAction::SettingsConfirmResetGroup(group) => self.confirm_settings_reset(group),
            MenuAction::SettingsResetBindings(gamepad) => {
                self.nav.dialog = Some(launcher::menu::MenuDialog::SettingsResetBindings(gamepad));
            }
            MenuAction::SettingsConfirmResetBindings(gamepad) => {
                if self.nav.dialog
                    != Some(launcher::menu::MenuDialog::SettingsResetBindings(gamepad))
                {
                    return;
                }
                self.nav.dialog = None;
                Arc::make_mut(&mut self.preferences.settings_options).reset_bindings(gamepad);
                self.preferences.settings.key_remap = None;
                self.preferences.settings_dirty = true;
                self.preferences.settings_apply = true;
            }
            MenuAction::SettingsKey(index) => self.preferences.settings.key_remap = Some(index),
            MenuAction::SettingsMacroCommand(slot) => {
                self.focus_field(MenuField::MacroCommand(slot));
            }
            MenuAction::SettingsResetKey(index) => {
                if let Some(slot) = macro_row(usize::from(index)) {
                    if Arc::make_mut(&mut self.preferences.settings_options).reset_macro(slot) {
                        self.preferences.settings_dirty = true;
                        self.preferences.settings_apply = true;
                    } else {
                        self.message = Some("That macro key was not assigned.".to_owned());
                    }
                } else if Arc::make_mut(&mut self.preferences.settings_options)
                    .reset_key(usize::from(index))
                {
                    self.preferences.settings_dirty = true;
                    self.preferences.settings_apply = true;
                } else {
                    self.message = Some("That default control could not be restored.".to_owned());
                }
            }
            _ => {}
        }
    }

    /// Captures a desktop key or pointer button for the pending remap operation.
    pub(in crate::menu) fn capture_key(&mut self, control: semantic_input::PhysicalControl) {
        let Some(index) = self.preferences.settings.key_remap.take() else {
            return;
        };
        let settings = Arc::make_mut(&mut self.preferences.settings_options);
        if let Some(slot) = macro_row(usize::from(index)) {
            if settings.remap_macro(slot, control) {
                self.preferences.settings_dirty = true;
                self.preferences.settings_apply = true;
            } else {
                self.message = Some("That control cannot be assigned to this action.".to_owned());
            }
        } else if settings.remap(usize::from(index), control) {
            self.preferences.settings_dirty = true;
            self.preferences.settings_apply = true;
        } else {
            self.message = Some("That control cannot be assigned to this action.".to_owned());
        }
    }

    /// Ends capture, clearing only a selected keyboard row's assignments.
    pub(in crate::menu) fn capture_escape(&mut self) {
        let Some(index) = self.preferences.settings.key_remap.take().map(usize::from) else {
            return;
        };
        if macro_row(index).is_none()
            && Arc::make_mut(&mut self.preferences.settings_options).unbind_key(index)
        {
            self.preferences.settings_dirty = true;
            self.preferences.settings_apply = true;
        }
    }
}
