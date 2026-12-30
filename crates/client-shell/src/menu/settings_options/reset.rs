//! Applies confirmed launcher resets to live menu state, and takes the last one back.

use std::sync::Arc;

#[cfg(test)]
use launcher::menu::settings_options::SettingsOptions;
use launcher::menu::settings_options::{
    OptionPreference, SETTINGS_OPTIONS, SettingId, SettingsGroup,
    reset::{Removed, Reset, UndoAction},
};
use launcher_host::video_settings::SavedVideoSettings;
use {
    crate::menu::MenuRuntime,
    launcher::menu::{MenuAction, MenuDialog},
};

/// The last reset and everything it replaced.
#[derive(Debug)]
pub(in crate::menu) struct UndoableReset {
    pub(in crate::menu) reset: Reset,
    removed: Removed,
    /// Saved choices that lay beneath the session overrides it dropped.
    overrides: Vec<OptionPreference>,
    video: SavedVideoSettings,
    gui_scale_preference: Option<u8>,
    /// The Graphics API revision, and the restart the player had put off.
    restart: (u64, Option<u64>),
}

impl MenuRuntime {
    pub(in crate::menu) fn reset_option(&mut self, id: SettingId) {
        let defaults = SavedVideoSettings::default();
        match id {
            SettingId::FullScreen => {
                self.activate_settings(MenuAction::SettingsFullscreen(defaults.fullscreen));
            }
            SettingId::GuiScale => {
                self.display.gui_scale_preference = None;
                self.display.gui_scale = defaults.gui_scale;
            }
            _ => {
                let before = self.preferences.session_overrides.len();
                self.preferences
                    .session_overrides
                    .retain(|p| p.index() != id.index());
                if Arc::make_mut(&mut self.preferences.settings_options).reset_one(id)
                    || before != self.preferences.session_overrides.len()
                {
                    self.preferences.settings_dirty = true;
                    self.preferences.settings_apply = true;
                }
            }
        }
        self.preferences.settings.slider_selected = None;
        self.preferences.settings.dropdown = None;
    }

    /// Clears the saved choices and session overrides `reset` covers, saving when any changed.
    /// Returns the dropped overrides and what the reset removed.
    pub(super) fn clear_settings(&mut self, reset: Reset) -> (Vec<OptionPreference>, Removed) {
        let (overrides, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.preferences.session_overrides)
                .into_iter()
                .partition(|preference| reset.restores(SETTINGS_OPTIONS[preference.index()].id));
        self.preferences.session_overrides = kept;
        let options = Arc::make_mut(&mut self.preferences.settings_options);
        let revision = options.graphics_api_revision();
        let removed = options.reset(reset);
        if !removed.is_empty()
            || !overrides.is_empty()
            || options.graphics_api_revision() != revision
        {
            self.preferences.settings_dirty = true;
            self.preferences.settings_apply = true;
        }
        (overrides, removed)
    }

    /// Applies a section reset only after its matching confirmation remains open.
    pub(in crate::menu) fn confirm_settings_reset(&mut self, group: SettingsGroup) {
        if self.nav.dialog != Some(MenuDialog::SettingsResetGroup(group)) {
            return;
        }
        self.nav.dialog = None;
        self.apply_reset(Reset::Settings(group));
    }

    /// Restores the defaults `reset` covers and offers to undo it if anything changed.
    pub(in crate::menu) fn apply_reset(&mut self, reset: Reset) {
        let restart = (
            self.preferences.settings_options.graphics_api_revision(),
            self.preferences.settings.renderer.answered,
        );
        let video = self.video_preferences();
        let gui_scale_preference = self.display.gui_scale_preference;
        let (overrides, removed) = self.clear_settings(reset);
        self.restore_display(reset, SavedVideoSettings::default(), None);
        self.preferences.settings.dropdown = None;
        self.preferences.settings.key_remap = None;
        let changed = !removed.is_empty()
            || !overrides.is_empty()
            || self.video_preferences() != video
            || self.display.gui_scale_preference != gui_scale_preference;
        self.preferences.undo = changed.then_some(UndoableReset {
            reset,
            removed,
            overrides,
            video,
            gui_scale_preference,
            restart,
        });
    }

    /// Sets the window mode and GUI scale, which the host stores, where `reset` covers them.
    fn restore_display(
        &mut self,
        reset: Reset,
        video: SavedVideoSettings,
        gui_scale_preference: Option<u8>,
    ) {
        if reset.restores(SettingId::GuiScale) {
            self.display.gui_scale_preference = gui_scale_preference;
            self.display.gui_scale = video.gui_scale;
        }
        if reset.restores(SettingId::FullScreen) {
            self.activate_settings(MenuAction::SettingsFullscreen(video.fullscreen));
        }
    }

    /// Takes the last reset back, or stops offering to.
    pub(in crate::menu) fn answer_undo(&mut self, action: UndoAction) {
        let Some(undo) = self.preferences.undo.take() else {
            return;
        };
        if action == UndoAction::Dismiss {
            return;
        }
        let options = Arc::make_mut(&mut self.preferences.settings_options);
        options.undo_reset(&undo.removed);
        let (revision, answered) = undo.restart;
        if options.graphics_api_revision() == revision {
            self.preferences.settings.renderer.answered = answered;
        }
        for preference in undo.overrides {
            let overridden = |later: &OptionPreference| later.index() == preference.index();
            if !self.preferences.session_overrides.iter().any(overridden) {
                self.preferences.session_overrides.push(preference);
            }
        }
        self.restore_display(undo.reset, undo.video, undo.gui_scale_preference);
        self.preferences.settings.slider_selected = None;
        self.preferences.settings.dropdown = None;
        self.preferences.settings_dirty = true;
        self.preferences.settings_apply = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Changes a registry option without introducing another copy of its default.
    fn change(options: &mut SettingsOptions, name: &str) -> i32 {
        let index = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.name == name)
            .unwrap();
        let option = SETTINGS_OPTIONS[index];
        let value = if option.default == option.min {
            option.max
        } else {
            option.min
        };
        assert!(options.set(index, value));
        value
    }

    #[test]
    fn reset_cancel_and_mismatched_confirmation_preserve_values() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".into());
        let value = change(
            std::sync::Arc::make_mut(&mut menu.preferences.settings_options),
            "field_of_view",
        );
        menu.activate(MenuAction::SettingsResetGroup(SettingsGroup::VIDEO));
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::FieldOfView),
            value
        );
        menu.activate(MenuAction::SettingsConfirmResetGroup(SettingsGroup::AUDIO));
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::FieldOfView),
            value
        );
        menu.activate(MenuAction::DismissDialog);
        menu.activate(MenuAction::SettingsConfirmResetGroup(SettingsGroup::VIDEO));
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::FieldOfView),
            value
        );
        menu.activate(MenuAction::SettingsResetGroup(SettingsGroup::VIDEO));
        menu.activate(MenuAction::SettingsConfirmResetGroup(SettingsGroup::VIDEO));
        assert!(menu.nav.dialog.is_none());
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::FieldOfView),
            SettingsOptions::default().value(SettingId::FieldOfView)
        );
        assert!(menu.preferences.settings_dirty && menu.preferences.settings_apply);
    }

    /// The chat popup's reset must not save today's defaults as player choices.
    #[test]
    fn chat_popup_reset_clears_saved_choices() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".into());
        let id = SettingId::ChatFontSize;
        menu.set_named_option(id, id.definition().max);
        menu.preferences.settings_dirty = false;
        menu.activate(MenuAction::SettingsResetChat);
        assert!(menu.preferences.settings_dirty);
        assert_eq!(
            menu.preferences
                .settings_options
                .option_preference(id.index()),
            SettingsOptions::default().option_preference(id.index())
        );
    }

    #[test]
    fn group_reset_replaces_session_baselines_and_saves_defaults() {
        use launcher::menu::settings_options::persistence::SETTINGS_FILE;

        let default = SettingId::Gamma.definition().default;
        for effective in [default, SettingId::Gamma.definition().max] {
            let layout = launcher::test_support::scratch("reset-session-overrides");
            let path = layout.server_file().with_file_name(SETTINGS_FILE);
            let skin = crate::player_skin::LocalPlayerSkin::generated_default("Reset");
            let mut menu =
                MenuRuntime::new_with_layout(true, Some(2), "Reset".into(), layout, skin);
            menu.set_named_option(SettingId::Gamma, SettingId::Gamma.definition().min);
            menu.set_named_option(SettingId::MainVolume, 30);
            menu.flush_user_settings().unwrap();
            menu.set_session_option(SettingId::Gamma, Some(effective));
            menu.set_session_option(SettingId::MainVolume, Some(40));
            menu.preferences.settings_dirty = false;
            menu.preferences.settings_apply = false;

            menu.activate(MenuAction::SettingsResetGroup(SettingsGroup::VIDEO));
            menu.activate(MenuAction::SettingsConfirmResetGroup(SettingsGroup::VIDEO));
            assert!(menu.preferences.settings_dirty && menu.preferences.settings_apply);
            assert_eq!(
                menu.preferences.settings_options.value(SettingId::Gamma),
                default
            );
            assert_eq!(
                menu.preferences
                    .settings_options
                    .value(SettingId::MainVolume),
                40
            );
            menu.flush_user_settings().unwrap();
            let loaded = SettingsOptions::load(&path);
            assert_eq!(loaded.value(SettingId::Gamma), default);
            assert_eq!(loaded.value(SettingId::MainVolume), 30);

            menu.set_session_option(SettingId::Gamma, None);
            assert_eq!(
                menu.preferences.settings_options.value(SettingId::Gamma),
                default
            );
            menu.set_session_option(SettingId::MainVolume, None);
            assert_eq!(
                menu.preferences
                    .settings_options
                    .value(SettingId::MainVolume),
                30
            );
            std::fs::remove_file(path).unwrap();
        }
    }

    const UNDO: MenuAction = MenuAction::SettingsUndoReset(UndoAction::Undo);

    /// Settings, after changing Video, a sound and a key.
    fn changed() -> MenuRuntime {
        let mut menu = MenuRuntime::new(true, 2, "Steve".into());
        menu.activate(MenuAction::Navigate(launcher::menu::MenuScreen::Settings));
        menu.set_gui_scale_percent(ui::GuiScalePercent::new(150).unwrap());
        menu.activate(MenuAction::SettingsFullscreen(true));
        menu.set_named_option(SettingId::FieldOfView, 80);
        menu.set_named_option(SettingId::MainVolume, 30);
        assert!(Arc::make_mut(&mut menu.preferences.settings_options).unbind_key(0));
        menu
    }

    fn reset(menu: &mut MenuRuntime, group: SettingsGroup) {
        menu.activate(MenuAction::SettingsResetGroup(group));
        menu.activate(MenuAction::SettingsConfirmResetGroup(group));
    }

    #[test]
    fn undo_restores_the_reset_and_keeps_later_edits() {
        for group in [SettingsGroup::VIDEO, SettingsGroup::All] {
            let mut menu = changed();
            let before = menu.view();
            reset(&mut menu, group);
            let view = menu.view();
            assert_eq!(view.settings.undo, Some(Reset::Settings(group)));
            assert!(!view.fullscreen && !view.gui_scale_modified);
            assert_ne!(view.settings_options, before.settings_options);
            menu.set_named_option(SettingId::DiscordPresence, 0);
            menu.preferences.settings_dirty = false;
            menu.activate(UNDO);
            let view = menu.view();
            assert_eq!(view.settings.undo, None);
            assert!(view.fullscreen);
            assert_eq!(view.gui_scale_percent, before.gui_scale_percent);
            for id in [SettingId::FieldOfView, SettingId::MainVolume] {
                assert_eq!(
                    view.settings_options.value(id),
                    before.settings_options.value(id)
                );
            }
            assert!(view.settings_options.key_modified(0));
            assert_eq!(view.settings_options.value(SettingId::DiscordPresence), 0);
            assert!(menu.preferences.settings_dirty && menu.preferences.settings_apply);
        }
    }

    #[test]
    fn mapping_resets_can_be_undone_too() {
        let mut menu = changed();
        menu.activate(MenuAction::SettingsResetBindings(false));
        menu.activate(MenuAction::SettingsConfirmResetBindings(false));
        assert!(!menu.preferences.settings_options.key_modified(0));
        assert_eq!(
            menu.view().settings.undo,
            Some(Reset::Mappings { gamepad: false })
        );
        menu.activate(UNDO);
        assert!(menu.preferences.settings_options.key_modified(0));
    }

    #[test]
    fn the_offer_ends_when_dismissed_or_on_leaving_and_needs_a_change() {
        let mut menu = changed();
        reset(&mut menu, SettingsGroup::CHAT);
        assert_eq!(menu.view().settings.undo, None, "Chat was not changed");
        reset(&mut menu, SettingsGroup::VIDEO);
        menu.activate(MenuAction::SettingsUndoReset(UndoAction::Dismiss));
        assert_eq!(menu.view().settings.undo, None);
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::FieldOfView),
            SettingsOptions::default().value(SettingId::FieldOfView)
        );
        reset(&mut menu, SettingsGroup::AUDIO);
        assert!(menu.view().settings.undo.is_some());
        menu.activate(MenuAction::AddBack);
        menu.activate(MenuAction::Navigate(launcher::menu::MenuScreen::Settings));
        assert_eq!(menu.view().settings.undo, None);
    }

    /// Undo must not ask again about a restart the player had already put off.
    #[test]
    fn undo_returns_to_the_restart_the_player_had_put_off() {
        use launcher::{
            graphics_backend::{Backend, Platform},
            menu::settings_options::restart::{RendererState, RestartAction},
        };
        let mut menu = MenuRuntime::new(true, 2, "Steve".into())
            .with_renderer_state(Some(RendererState::new(Backend::Dx12, None, 0, false)));
        Arc::make_mut(&mut menu.preferences.settings_options).set_platform(Platform::Windows);
        menu.activate(MenuAction::Navigate(launcher::menu::MenuScreen::Settings));
        menu.activate(MenuAction::SettingsOption(
            SettingId::GraphicsApi.index() as u16,
            Backend::Vulkan as i32 + 1,
        ));
        menu.activate(MenuAction::SettingsRestart(RestartAction::Later));
        let pending = menu.view().pending_restart();
        assert!(pending.is_some());
        reset(&mut menu, SettingsGroup::VIDEO);
        assert_eq!(menu.view().pending_restart(), None, "Auto runs already");
        menu.activate(UNDO);
        assert_eq!(menu.view().pending_restart(), pending);
        assert_eq!(menu.view().unanswered_restart(), None);
    }

    #[test]
    fn undo_puts_session_overrides_back_above_the_saved_choice() {
        let mut menu = changed();
        let gamma = SettingId::Gamma;
        menu.set_named_option(gamma, 20);
        menu.set_session_option(gamma, Some(90));
        reset(&mut menu, SettingsGroup::VIDEO);
        menu.activate(UNDO);
        assert_eq!(menu.preferences.settings_options.value(gamma), 90);
        menu.set_session_option(gamma, None);
        assert_eq!(menu.preferences.settings_options.value(gamma), 20);
    }
}
