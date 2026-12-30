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
    /// The window mode, if the reset changed it.
    fullscreen: Option<bool>,
    /// The GUI scale and its fixed override, if the reset changed either.
    gui_scale: Option<(ui::GuiScaleModifier, Option<u8>)>,
    /// The Graphics API revision, and the restart the player had put off.
    restart: (u64, Option<u64>),
}

impl UndoableReset {
    /// The saved choice the reset replaced for the option at `index`.
    fn saved(&self, index: usize) -> Option<OptionPreference> {
        self.overrides
            .iter()
            .chain(self.removed.choices())
            .find(|preference| preference.index() == index)
            .copied()
    }

    /// Whether the reset replaced a saved Graphics API.
    fn replaced_graphics_api(&self) -> bool {
        self.saved(SettingId::GraphicsApi.index()).is_some()
    }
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

    /// Restores the defaults `reset` covers and offers to undo it. A reset that changes nothing
    /// leaves the previous offer.
    pub(in crate::menu) fn apply_reset(&mut self, reset: Reset) {
        let restart = (
            self.preferences.settings_options.graphics_api_revision(),
            self.preferences.settings.renderer.answered,
        );
        let (overrides, removed) = self.clear_settings(reset);
        let undo = UndoableReset {
            reset,
            removed,
            overrides,
            fullscreen: self.reset_fullscreen(reset),
            gui_scale: self.reset_gui_scale(reset),
            restart,
        };
        self.preferences.settings.dropdown = None;
        self.preferences.settings.key_remap = None;
        if !undo.replaced_graphics_api() {
            // The same restart still waits, under a new revision.
            let revision = self.preferences.settings_options.graphics_api_revision();
            self.renumber_restart_answer(restart.0, revision);
        }
        if !undo.removed.is_empty()
            || !undo.overrides.is_empty()
            || undo.fullscreen.is_some()
            || undo.gui_scale.is_some()
        {
            self.preferences.undo = Some(undo);
        }
    }

    /// Leaves fullscreen if `reset` covers it, and returns the mode that replaced.
    fn reset_fullscreen(&mut self, reset: Reset) -> Option<bool> {
        let default = SavedVideoSettings::default().fullscreen;
        let before = self.display.fullscreen;
        let changed = reset.restores(SettingId::FullScreen) && before != default;
        if changed {
            self.activate_settings(MenuAction::SettingsFullscreen(default));
        }
        changed.then_some(before)
    }

    /// Restores the default GUI scale if `reset` covers it, and returns the scale that replaced.
    fn reset_gui_scale(&mut self, reset: Reset) -> Option<(ui::GuiScaleModifier, Option<u8>)> {
        let before = (self.display.gui_scale, self.display.gui_scale_preference);
        let changed =
            reset.restores(SettingId::GuiScale) && (before.1.is_some() || !before.0.is_default());
        if changed {
            self.display.gui_scale = SavedVideoSettings::default().gui_scale;
            self.display.gui_scale_preference = None;
        }
        changed.then_some(before)
    }

    /// Keeps a restart put off when its Graphics API revision changes but its change does not.
    fn renumber_restart_answer(&mut self, from: u64, to: u64) {
        let answered = &mut self.preferences.settings.renderer.answered;
        if *answered == Some(from) {
            *answered = Some(to);
        }
    }

    /// Takes the last reset back, or stops offering to. Later edits stay, except to what the reset
    /// itself replaced.
    pub(in crate::menu) fn answer_undo(&mut self, action: UndoAction) {
        let Some(undo) = self.preferences.undo.take() else {
            return;
        };
        if action == UndoAction::Dismiss {
            return;
        }
        self.undo_choices(&undo);
        if let Some(fullscreen) = undo.fullscreen {
            self.activate_settings(MenuAction::SettingsFullscreen(fullscreen));
        }
        if let Some((gui_scale, fixed)) = undo.gui_scale {
            self.display.gui_scale = gui_scale;
            self.display.gui_scale_preference = fixed;
        }
        self.preferences.settings.slider_selected = None;
        self.preferences.settings.dropdown = None;
        self.preferences.settings_dirty = true;
        self.preferences.settings_apply = true;
    }

    /// Restores the choices a reset replaced, beneath any session override in force now.
    fn undo_choices(&mut self, undo: &UndoableReset) {
        let options = Arc::make_mut(&mut self.preferences.settings_options);
        let current = options.graphics_api_revision();
        let in_force: Vec<_> = self
            .preferences
            .session_overrides
            .iter()
            .filter_map(|preference| options.option_preference(preference.index()))
            .collect();
        options.undo_reset(&undo.removed);
        for preference in in_force {
            options.restore_option_preference(preference);
        }
        let returned = options.graphics_api_revision();
        let overrides = &mut self.preferences.session_overrides;
        for preference in overrides.iter_mut() {
            if let Some(saved) = undo.saved(preference.index()) {
                *preference = saved;
            }
        }
        for preference in &undo.overrides {
            if !overrides
                .iter()
                .any(|later| later.index() == preference.index())
            {
                overrides.push(*preference);
            }
        }
        let (revision, answered) = undo.restart;
        if !undo.replaced_graphics_api() {
            self.renumber_restart_answer(current, returned);
        } else if returned == revision {
            self.preferences.settings.renderer.answered = answered;
        }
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

    /// Undo once returned the window mode and GUI scale to where they were before the reset, even
    /// if the reset had not changed them.
    #[test]
    fn undo_keeps_later_edits_to_what_the_reset_left_alone() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".into());
        menu.activate(MenuAction::Navigate(launcher::menu::MenuScreen::Settings));
        menu.set_gui_scale_percent(ui::GuiScalePercent::DEFAULT);
        menu.set_named_option(SettingId::FieldOfView, 80);
        reset(&mut menu, SettingsGroup::All);
        let percent = ui::GuiScalePercent::new(150).unwrap();
        menu.activate(MenuAction::SettingsScale(percent));
        menu.activate(MenuAction::SettingsFullscreen(true));
        assert!(Arc::make_mut(&mut menu.preferences.settings_options).unbind_key(0));
        menu.activate(UNDO);
        let view = menu.view();
        assert_eq!(view.settings_options.value(SettingId::FieldOfView), 80);
        assert_eq!(view.gui_scale_percent, percent);
        assert!(view.fullscreen);
        assert!(view.settings_options.key_modified(0));
    }

    #[test]
    fn a_reset_that_changes_nothing_keeps_the_earlier_offer() {
        let mut menu = changed();
        reset(&mut menu, SettingsGroup::VIDEO);
        reset(&mut menu, SettingsGroup::CHAT);
        assert_eq!(
            menu.view().settings.undo,
            Some(Reset::Settings(SettingsGroup::VIDEO))
        );
        menu.activate(UNDO);
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::FieldOfView),
            80
        );
    }

    /// Windows settings that run Vulkan while a chosen DirectX 12 waits for a restart.
    fn waiting() -> MenuRuntime {
        use launcher::{
            graphics_backend::{Backend, Platform},
            menu::settings_options::restart::RendererState,
        };
        let mut menu = MenuRuntime::new(true, 2, "Steve".into())
            .with_renderer_state(Some(RendererState::new(Backend::Vulkan, None, 0, false)));
        Arc::make_mut(&mut menu.preferences.settings_options).set_platform(Platform::Windows);
        menu.activate(MenuAction::Navigate(launcher::menu::MenuScreen::Settings));
        menu.activate(MenuAction::SettingsOption(
            SettingId::GraphicsApi.index() as u16,
            Backend::Dx12 as i32 + 1,
        ));
        menu
    }

    /// Undoing a sound reset once asked again about a restart put off in the meantime.
    #[test]
    fn undoing_an_unrelated_reset_keeps_a_restart_put_off() {
        use launcher::menu::settings_options::restart::RestartAction;
        const LATER: MenuAction = MenuAction::SettingsRestart(RestartAction::Later);
        let mut menu = waiting();
        menu.set_named_option(SettingId::MainVolume, 30);
        reset(&mut menu, SettingsGroup::AUDIO);
        assert!(menu.view().unanswered_restart().is_some());
        menu.activate(LATER);
        menu.activate(UNDO);
        assert_eq!(
            menu.preferences
                .settings_options
                .value(SettingId::MainVolume),
            30
        );
        assert!(menu.view().pending_restart().is_some());
        assert_eq!(menu.view().unanswered_restart(), None);
        // A choice made between a reset and its undo keeps its own answer.
        reset(&mut menu, SettingsGroup::AUDIO);
        menu.activate(MenuAction::SettingsOption(
            SettingId::GraphicsApi.index() as u16,
            launcher::graphics_backend::Backend::Gl as i32 + 1,
        ));
        menu.activate(LATER);
        menu.activate(UNDO);
        assert!(menu.view().pending_restart().is_some());
        assert_eq!(menu.view().unanswered_restart(), None);
    }

    /// Resetting Video renumbers a waiting return to Auto, which once asked about it again.
    #[test]
    fn a_reset_that_keeps_the_graphics_api_keeps_its_restart_put_off() {
        use launcher::{
            graphics_backend::{Backend, Platform},
            menu::settings_options::restart::{RendererState, RestartAction},
        };
        let vulkan = Some(Backend::Vulkan);
        let mut menu = MenuRuntime::new(true, 2, "Steve".into())
            .with_renderer_state(Some(RendererState::new(Backend::Vulkan, vulkan, 0, false)));
        Arc::make_mut(&mut menu.preferences.settings_options).set_platform(Platform::Windows);
        menu.activate(MenuAction::Navigate(launcher::menu::MenuScreen::Settings));
        menu.activate(MenuAction::SettingsResetOption(SettingId::GraphicsApi));
        menu.activate(MenuAction::SettingsRestart(RestartAction::Later));
        menu.set_named_option(SettingId::FieldOfView, 80);
        reset(&mut menu, SettingsGroup::VIDEO);
        for undone in [false, true] {
            if undone {
                menu.activate(UNDO);
            }
            assert!(menu.view().pending_restart().is_some(), "undone: {undone}");
            assert_eq!(menu.view().unanswered_restart(), None, "undone: {undone}");
        }
    }

    /// A camera script that hid the hand after a reset once made Undo forget the saved choice.
    #[test]
    fn undo_restores_the_saved_choice_beneath_a_later_override() {
        let id = SettingId::HideHand;
        for beneath in [false, true] {
            let mut menu = changed();
            menu.set_named_option(id, 1);
            if beneath {
                // An override that the reset itself drops hides the same saved choice.
                menu.set_session_option(id, Some(0));
            }
            reset(&mut menu, SettingsGroup::VIDEO);
            menu.set_session_option(id, Some(0));
            menu.activate(UNDO);
            assert_eq!(
                menu.preferences.settings_options.value(id),
                0,
                "the override in force stays"
            );
            assert_eq!(menu.persistent_settings().value(id), 1);
            menu.set_session_option(id, None);
            assert_eq!(menu.preferences.settings_options.value(id), 1);
        }
    }
}
