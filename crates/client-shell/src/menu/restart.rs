//! Restarts the client for a saved setting this launch cannot apply.

use super::MenuRuntime;
use launcher::menu::{
    MenuDialog,
    settings_options::restart::{
        PendingRestart, RendererState, RestartAction, RestartPrompt, can_relaunch,
    },
};

impl MenuRuntime {
    /// Publishes what renderer startup chose, which decides whether a saved change still waits.
    #[must_use]
    pub fn with_renderer_state(mut self, renderer: Option<RendererState>) -> Self {
        self.preferences.settings.renderer.launch = renderer;
        self
    }

    /// Publishes whether the launch environment turns packet recording off.
    #[must_use]
    pub fn with_capture_disabled(mut self, disabled: bool) -> Self {
        self.preferences.settings.renderer.capture_disabled = disabled;
        self
    }

    /// Publishes whether the loaded shader pack draws Far Terrain.
    pub fn sync_pack_far_terrain(&mut self, drawn: bool) {
        self.preferences.settings.renderer.pack_far_terrain = drawn;
    }

    /// The pending change the player has not answered yet.
    fn unanswered_restart(&self) -> Option<PendingRestart> {
        let renderer = &self.preferences.settings.renderer;
        self.preferences
            .settings_options
            .pending_restart(renderer.launch.as_ref()?)
            .filter(|pending| renderer.answered != Some(pending.revision))
    }

    /// Asks once per change before Settings closes with a restart unanswered; true while asking.
    pub(super) fn ask_restart_before_leaving(&mut self) -> bool {
        if self.unanswered_restart().is_none() {
            return false;
        }
        self.ask_restart(RestartPrompt::LeavingSettings);
        true
    }

    fn ask_restart(&mut self, prompt: RestartPrompt) {
        self.nav.dialog = Some(MenuDialog::SettingsRestart(prompt));
        self.nav.focused = 0;
    }

    /// Answers the restart bar or an open restart question.
    pub(super) fn activate_restart(&mut self, action: RestartAction) {
        match action {
            RestartAction::Now if self.over_world() => {
                self.ask_restart(RestartPrompt::LeavingWorld);
            }
            RestartAction::Now => self.restart(),
            RestartAction::Confirm => {
                if matches!(self.nav.dialog, Some(MenuDialog::SettingsRestart(_))) {
                    self.nav.dialog = None;
                    self.restart();
                }
            }
            RestartAction::Later => {
                let leaving = self.nav.dialog
                    == Some(MenuDialog::SettingsRestart(RestartPrompt::LeavingSettings));
                self.nav.dialog = None;
                if let Some(pending) = self.unanswered_restart() {
                    self.preferences.settings.renderer.answered = Some(pending.revision);
                }
                if leaving {
                    self.go_back();
                }
            }
        }
    }

    /// Saves every setting, then exits with a relaunch queued. A failed save keeps the client
    /// open, because the next launch would read the old choice.
    fn restart(&mut self) {
        if !can_relaunch(self.preferences.settings_options.platform()) {
            return;
        }
        match self.flush_user_settings() {
            Ok(()) => {
                launcher_host::lifecycle::update::relaunch_after_exit();
                self.play.intents.exit = true;
            }
            Err(error) => {
                // The writer that failed is gone; the next frame queues the edit again.
                self.preferences.settings_dirty = true;
                self.show_notice(&format!(
                    "{} did not restart because your settings could not be saved: {error}",
                    launcher::PRODUCT_NAME
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::{
        graphics_backend::{Backend, Platform},
        menu::{
            MenuAction, MenuScreen,
            settings_options::{SETTINGS_FILE, SettingId, SettingsOptions},
        },
    };

    const NOW: MenuAction = MenuAction::SettingsRestart(RestartAction::Now);
    const CONFIRM: MenuAction = MenuAction::SettingsRestart(RestartAction::Confirm);
    const LATER: MenuAction = MenuAction::SettingsRestart(RestartAction::Later);

    /// Settings on Windows after a launch that runs DirectX 12.
    fn menu() -> MenuRuntime {
        let mut menu = MenuRuntime::new(true, 2, "Steve".into())
            .with_renderer_state(Some(RendererState::new(Backend::Dx12, None, 0, false)));
        std::sync::Arc::make_mut(&mut menu.preferences.settings_options)
            .set_platform(Platform::Windows);
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu
    }

    fn choose(menu: &mut MenuRuntime, choice: Option<Backend>) {
        let value = choice.map_or(0, |backend| backend as i32 + 1);
        menu.activate(MenuAction::SettingsOption(
            SettingId::GraphicsApi.index() as u16,
            value,
        ));
    }

    fn dialog(prompt: RestartPrompt) -> Option<MenuDialog> {
        Some(MenuDialog::SettingsRestart(prompt))
    }

    #[test]
    fn restarting_saves_the_choice_before_it_exits() {
        let mut menu = menu();
        choose(&mut menu, Some(Backend::Vulkan));
        assert!(menu.view().unanswered_restart().is_some());
        menu.activate(NOW);
        assert!(menu.exit_requested());
        let path = menu.preferences.config_path.with_file_name(SETTINGS_FILE);
        let saved = SettingsOptions::load(&path);
        assert_eq!(
            saved.graphics_api_revision(),
            menu.preferences.settings_options.graphics_api_revision()
        );
    }

    #[test]
    fn a_failed_save_blocks_the_restart_and_is_shown() {
        let mut menu = menu();
        let blocked = menu.layout.user_config_root.join("blocked");
        std::fs::create_dir_all(&menu.layout.user_config_root).unwrap();
        std::fs::write(&blocked, b"a file where a directory must go").unwrap();
        menu.preferences.config_path = blocked.join("servers.json");
        choose(&mut menu, Some(Backend::Vulkan));
        menu.activate(NOW);
        assert!(!menu.exit_requested());
        assert_eq!(menu.nav.dialog, Some(MenuDialog::Notice));
        assert!(
            menu.message
                .as_deref()
                .unwrap()
                .contains("could not be saved")
        );
        assert!(menu.preferences.settings_dirty, "the edit is saved again");
        std::fs::remove_file(&blocked).unwrap();
        menu.activate(MenuAction::DismissDialog);
        menu.activate(NOW);
        assert!(menu.exit_requested());
    }

    #[test]
    fn a_world_is_left_only_after_confirming() {
        let mut menu = MenuRuntime::new(false, 2, "Steve".into())
            .with_renderer_state(Some(RendererState::new(Backend::Dx12, None, 0, false)));
        std::sync::Arc::make_mut(&mut menu.preferences.settings_options)
            .set_platform(Platform::Windows);
        menu.open_pause();
        menu.activate(MenuAction::PauseSettings);
        choose(&mut menu, Some(Backend::Vulkan));
        menu.activate(CONFIRM);
        assert!(!menu.exit_requested(), "no question is open");
        menu.activate(NOW);
        assert!(!menu.exit_requested());
        assert_eq!(menu.nav.dialog, dialog(RestartPrompt::LeavingWorld));
        menu.activate(MenuAction::DismissDialog);
        assert!(menu.view().unanswered_restart().is_some());
        menu.activate(NOW);
        menu.activate(CONFIRM);
        assert!(menu.exit_requested());
    }

    #[test]
    fn leaving_settings_asks_once_for_each_change() {
        let mut menu = menu();
        choose(&mut menu, Some(Backend::Vulkan));
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.nav.dialog, dialog(RestartPrompt::LeavingSettings));
        assert_eq!(menu.screen(), MenuScreen::Settings);
        // Back answers Later, then leaves as the first Back meant to.
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.nav.dialog, None);
        assert_eq!(menu.screen(), MenuScreen::Home);
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        assert_eq!(menu.view().unanswered_restart(), None);
        assert!(menu.view().pending_restart().is_some());
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.screen(), MenuScreen::Home, "the change was answered");
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        choose(&mut menu, Some(Backend::Gl));
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.nav.dialog, dialog(RestartPrompt::LeavingSettings));
        menu.activate(CONFIRM);
        assert!(menu.exit_requested());
    }

    /// The page's focus region once reached under the bar, so Up skipped the whole page.
    #[test]
    fn up_from_the_restart_bar_enters_the_page_above_it() {
        use launcher::menu::view::SettingsFocusAxis;
        let mut menu = menu();
        choose(&mut menu, Some(Backend::Vulkan));
        menu.activate(MenuAction::SettingsSection(
            launcher::menu::settings_sections::SettingSection::Video
                .definition()
                .index,
        ));
        let mut presentation = client_ui::test_support::mini_engine_presentation();
        let player = player_state::PlayerState::new(1);
        client_ui::test_support::draw_menu_actions(&player, &mut presentation, &menu.view());
        menu.refresh_presented_focus(&presentation);
        for button in [NOW, LATER] {
            menu.focus_pointer(button);
            assert_eq!(menu.view().focused_action, Some(button));
            menu.move_directional_focus(SettingsFocusAxis::Vertical, -1);
            let focused = menu.view().focused_action;
            assert!(
                matches!(
                    focused,
                    Some(
                        MenuAction::SettingsVideoPreset(_)
                            | MenuAction::SettingsOption(..)
                            | MenuAction::SettingsFavorite(_)
                            | MenuAction::SettingsResetOption(_)
                    )
                ),
                "{button:?} led to {focused:?}"
            );
        }
    }

    #[test]
    fn later_on_the_bar_stays_in_settings_and_leaving_stays_quiet() {
        let mut menu = menu();
        choose(&mut menu, Some(Backend::Vulkan));
        menu.activate(LATER);
        assert_eq!(menu.screen(), MenuScreen::Settings);
        assert_eq!(menu.view().unanswered_restart(), None);
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.nav.dialog, None);
        assert_eq!(menu.screen(), MenuScreen::Home);
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        choose(&mut menu, None);
        assert_eq!(menu.view().pending_restart(), None);
    }
}
