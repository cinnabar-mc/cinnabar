//! The Shader Pack Settings screen in the Shaders tab: presses queue for the app, which owns
//! the pack's options and publishes the screen back.

use std::sync::Arc;

use launcher::menu::MenuScreen;
#[cfg(test)]
use launcher::menu::RendererChoice;
use launcher::shader_options::{Action, View};

use super::MenuRuntime;

/// Queued commands and the published screen; the screen is open while `view` is set.
#[derive(Debug, Default)]
pub(super) struct ShaderOptions {
    actions: Vec<Action>,
    view: Option<Arc<View>>,
    pending_section: Option<u8>,
}

impl MenuRuntime {
    /// Whether an option screen or its queued actions still needs the host.
    pub(super) fn has_shader_option_work(&self) -> bool {
        self.renderer.shader_options.view.is_some()
            || !self.renderer.shader_options.actions.is_empty()
    }

    /// Whether the requested renderer has a pack whose options can be opened.
    pub(super) fn shader_options_available(&self) -> bool {
        self.renderer.render_mode == ui::RenderMode::ShaderPack
            && self.renderer.shader_pack.is_some()
    }

    /// Queues a press. [`Action::Open`] opens the screen for the selected pack, showing it as
    /// loading until the app publishes it; other presses need the screen open.
    pub(super) fn activate_shader_options(&mut self, action: Action) {
        if self.renderer.shader_pack_removing.is_some() {
            return;
        }
        if action == Action::Open {
            if !self.shader_options_available() {
                return;
            }
            let pack = self
                .renderer
                .shader_pack
                .as_deref()
                .expect("a requested pack");
            self.renderer.shader_options.view = Some(Arc::new(View::loading(pack)));
        } else if self.renderer.shader_options.view.is_none() {
            return;
        }
        self.renderer.shader_options.actions.push(action);
    }

    /// Back on Settings while the screen is open leaves its sub-screen or closes it.
    pub(super) fn shader_options_back(&mut self) -> bool {
        let open = self.renderer.shader_options.view.is_some()
            && self.nav.dialog.is_none()
            && self.nav.screen == MenuScreen::Settings;
        if open {
            self.renderer.shader_options.actions.push(Action::Back);
        }
        open
    }

    /// Defers a section change until the option editor has closed successfully.
    pub(super) fn activate_settings_section(&mut self, section: u8) {
        self.clear_shader_preview();
        let Some(view) = &self.renderer.shader_options.view else {
            self.activate_settings(launcher::menu::MenuAction::SettingsSection(section));
            return;
        };
        self.renderer.shader_options.pending_section = Some(section);
        if view.status != launcher::shader_options::Status::Saving {
            self.renderer.shader_options.actions.push(Action::Done);
        }
    }

    /// The commands queued since the last call, oldest first.
    pub fn take_shader_option_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.renderer.shader_options.actions)
    }

    /// Publishes the open screen, or closes it with `None`.
    pub fn sync_shader_options(&mut self, view: Option<View>) {
        self.renderer.shader_options.view = view.map(Arc::new);
        if let Some(section) = self.renderer.shader_options.pending_section {
            match self
                .renderer
                .shader_options
                .view
                .as_deref()
                .map(|view| &view.status)
            {
                None => {
                    self.renderer.shader_options.pending_section = None;
                    self.activate_settings(launcher::menu::MenuAction::SettingsSection(section));
                }
                Some(launcher::shader_options::Status::Ready) => {
                    self.renderer.shader_options.actions.push(Action::Done);
                }
                _ => {}
            }
        }
    }

    /// The screen for [`launcher::menu::MenuView`].
    pub(super) fn shader_options_view(&self) -> Option<Arc<View>> {
        self.renderer.shader_options.view.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::MenuAction;

    fn menu() -> MenuRuntime {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.sync_shader_packs(vec!["Dusk.zip".to_owned()]);
        menu
    }

    #[test]
    fn the_screen_opens_only_for_a_selected_pack() {
        let mut menu = menu();
        menu.activate(MenuAction::ShaderOptions(Action::Open));
        menu.activate(MenuAction::ShaderOptions(Action::Apply));
        assert!(menu.take_shader_option_actions().is_empty());
        assert_eq!(menu.view().shader_options, None);
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            0,
            menu.renderer.shader_packs_revision,
        )));
        menu.activate(MenuAction::ShaderOptions(Action::Open));

        assert_eq!(
            menu.view().shader_options.as_deref(),
            Some(&View::loading("Dusk.zip"))
        );
        menu.activate(MenuAction::ShaderOptions(Action::Apply));
        assert_eq!(
            menu.take_shader_option_actions(),
            [Action::Open, Action::Apply]
        );
        menu.sync_shader_options(None);
        menu.activate(MenuAction::ShaderOptions(Action::Apply));
        assert!(menu.take_shader_option_actions().is_empty());
    }

    #[test]
    fn back_and_leaving_shaders_go_to_the_open_screen() {
        let mut menu = menu();
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.activate(MenuAction::SettingsShaders);
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            0,
            menu.renderer.shader_packs_revision,
        )));
        menu.activate(MenuAction::ShaderOptions(Action::Open));
        menu.take_shader_option_actions();
        menu.activate(MenuAction::AddBack);
        assert_eq!(
            menu.screen(),
            MenuScreen::Settings,
            "Back stays on Settings"
        );
        menu.activate(MenuAction::SettingsSection(0));
        assert_eq!(
            menu.take_shader_option_actions(),
            [Action::Back, Action::Done]
        );
    }
    /// Opens a ready option editor in the Shaders tab.
    fn editing_menu() -> MenuRuntime {
        let mut menu = menu();
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.activate(MenuAction::SettingsSection(
            launcher::menu::settings_sections::SettingSection::Shaders
                .definition()
                .index,
        ));
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            0,
            menu.renderer.shader_packs_revision,
        )));
        menu.activate(MenuAction::ShaderOptions(Action::Open));
        menu.take_shader_option_actions();
        let mut view = View::loading("Dusk.zip");
        view.status = launcher::shader_options::Status::Ready;
        menu.sync_shader_options(Some(view));
        menu
    }

    #[test]
    fn removal_waits_for_the_editor_and_accepted_saves_to_close() {
        let mut menu = editing_menu();
        let revision = menu.renderer.shader_packs_revision;
        for status in [
            launcher::shader_options::Status::Ready,
            launcher::shader_options::Status::Saving,
        ] {
            let mut view = View::loading("Dusk.zip");
            view.status = status;
            menu.sync_shader_options(Some(view));
            menu.activate(MenuAction::RemoveShaderPackDialog(0, revision));
            assert!(menu.view().dialog.is_none());
            menu.activate(MenuAction::ConfirmRemoveShaderPack(0, revision));
            assert!(menu.take_shader_pack_removal().is_none());
        }
        menu.sync_shader_options(None);
        menu.activate(MenuAction::RemoveShaderPackDialog(0, revision));
        menu.activate(MenuAction::ConfirmRemoveShaderPack(0, revision));
        assert_eq!(menu.take_shader_pack_removal().as_deref(), Some("Dusk.zip"));
        menu.activate(MenuAction::ShaderOptions(Action::Open));
        menu.activate(MenuAction::ShaderOptions(Action::Apply));
        assert!(menu.take_shader_option_actions().is_empty());
        assert!(menu.view().shader_options.is_none());
    }

    #[test]
    fn section_navigation_waits_for_a_successful_option_close() {
        let mut menu = editing_menu();
        let shaders = menu.preferences.settings.section;
        menu.activate(MenuAction::SettingsSection(0));
        assert_eq!(menu.preferences.settings.section, shaders);
        assert_eq!(menu.take_shader_option_actions(), [Action::Done]);
        let mut view = View::loading("Dusk.zip");
        view.status = launcher::shader_options::Status::SaveFailed("disk full".into());
        menu.sync_shader_options(Some(view));
        assert_eq!(menu.preferences.settings.section, shaders);
        assert!(menu.take_shader_option_actions().is_empty());
        menu.activate(MenuAction::SettingsSection(0));
        assert_eq!(menu.take_shader_option_actions(), [Action::Done]);
        menu.sync_shader_options(None);
        assert_eq!(menu.preferences.settings.section, 0);
        assert!(menu.view().shader_options.is_none());
    }

    #[test]
    fn section_navigation_waits_for_an_existing_save_then_requests_close() {
        let mut menu = editing_menu();
        let shaders = menu.preferences.settings.section;
        let mut view = View::loading("Dusk.zip");
        view.status = launcher::shader_options::Status::Saving;
        menu.sync_shader_options(Some(view.clone()));
        menu.activate(MenuAction::SettingsSection(0));
        assert_eq!(menu.preferences.settings.section, shaders);
        assert!(menu.take_shader_option_actions().is_empty());
        view.status = launcher::shader_options::Status::Ready;
        menu.sync_shader_options(Some(view));
        assert_eq!(menu.take_shader_option_actions(), [Action::Done]);
        assert_eq!(menu.preferences.settings.section, shaders);
        menu.sync_shader_options(None);
        assert_eq!(menu.preferences.settings.section, 0);
    }

    #[test]
    fn back_declines_a_join_popup_before_touching_shader_options() {
        let mut menu = editing_menu();
        menu.push_join_request(7, "Alex".into(), std::time::Duration::ZERO);
        menu.activate(MenuAction::AddBack);
        assert_eq!(menu.take_join_reply(), Some((7, false)));
        assert!(menu.take_shader_option_actions().is_empty());
        assert!(menu.view().shader_options.is_some());
    }
}
