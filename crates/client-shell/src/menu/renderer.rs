//! Renderer and shader-pack settings choices.
//! Choices for renderers this build does not compile are ignored.

use super::{MenuRuntime, RenderMode};
use launcher::menu::{MenuScreen, RendererChoice};

/// Where the Shaders tab's picked import stands; one runs at a time.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum PackImport {
    #[default]
    Idle,
    /// Pressed, waiting for the host to open its file picker.
    Requested,
    /// The host's picker or copy is running.
    Running,
}

/// Renderer choice, the shader-pack library and its queued work.
#[derive(Debug)]
pub(super) struct RendererMenu {
    pub(super) render_mode: RenderMode,
    pub(super) render_mode_request: Option<RenderMode>,
    /// Discovered shader-pack names synced by the app; renderer choices index it.
    pub(super) shader_packs: std::sync::Arc<[String]>,
    /// Revision that rejects picker actions captured before the list changed.
    pub(super) shader_packs_revision: u64,
    /// The applied pack name, retaining a pending menu choice until taken.
    pub(super) shader_pack: Option<String>,
    pub(super) shader_pack_request: Option<String>,
    pub(super) shader_pack_status: super::shader_pack_status::ShaderPackStatusUi,
    /// Set by [`MenuRuntime::request_shader_pack_reload`] until the app takes it.
    pub(super) shader_pack_reload: bool,
    pub(super) shader_pack_removing: Option<std::sync::Arc<str>>,
    pub(super) shader_pack_remove_request: Option<String>,
    pub(super) shader_pack_import: PackImport,
    pub(super) shader_options: super::shader_options::ShaderOptions,
}

impl MenuRuntime {
    /// Opens the pack controls through the normal settings navigation path.
    pub(super) fn activate_shaders_tab(&mut self) {
        self.activate_settings_section(
            launcher::menu::settings_sections::SettingSection::Shaders
                .definition()
                .index,
        );
    }

    /// Routes the Shaders tab's reload button to the render host.
    pub(super) fn activate_shader_reload(&mut self) {
        self.request_shader_pack_reload();
    }

    /// Opens confirmation for a current library entry after the option editor has closed.
    /// Closing the editor waits for accepted saves, so deletion cannot race a pending write.
    pub(super) fn remove_shader_pack_dialog(&mut self, index: u16, revision: u64) {
        if revision == self.renderer.shader_packs_revision
            && self.renderer.shader_packs.get(usize::from(index)).is_some()
            && self.renderer.shader_pack_removing.is_none()
            && self.shader_options_view().is_none()
        {
            self.nav.dialog = Some(launcher::menu::MenuDialog::RemoveShaderPack(
                index, revision,
            ));
            self.nav.focused = 0;
        }
    }

    /// Queues deletion after confirmation, rejecting stale lists and duplicate requests.
    /// The host decides whether deleting this entry changes the active renderer.
    pub(super) fn confirm_remove_shader_pack(&mut self, index: u16, revision: u64) {
        if revision != self.renderer.shader_packs_revision
            || self.nav.dialog
                != Some(launcher::menu::MenuDialog::RemoveShaderPack(
                    index, revision,
                ))
            || self.renderer.shader_pack_removing.is_some()
            || self.shader_options_view().is_some()
        {
            return;
        }
        let Some(name) = self.renderer.shader_packs.get(usize::from(index)).cloned() else {
            return;
        };
        self.nav.dialog = None;
        self.renderer.shader_pack_removing = Some(std::sync::Arc::from(name.as_str()));
        self.renderer.shader_pack_remove_request = Some(name);
    }

    /// Consumes one confirmed library deletion for the host's background worker.
    pub fn take_shader_pack_removal(&mut self) -> Option<String> {
        self.renderer.shader_pack_remove_request.take()
    }

    /// Releases the pending state after the host reports a deletion outcome.
    pub fn finish_shader_pack_removal(&mut self) {
        self.renderer.shader_pack_removing = None;
    }

    /// Replaces the discovered shader-pack names the picker offers, in display order. Names
    /// past `u16::MAX` are dropped so every listed pack stays addressable by its choice.
    pub fn sync_shader_packs(&mut self, mut names: Vec<String>) {
        names.truncate(usize::from(u16::MAX));
        if self.renderer.shader_packs[..] != names[..] {
            self.renderer.shader_packs = names.into();
            self.renderer.shader_packs_revision += 1;
            if matches!(
                self.nav.dialog,
                Some(launcher::menu::MenuDialog::RemoveShaderPack(..))
            ) {
                self.nav.dialog = None;
            }
        }
    }

    /// Mirrors the applied pack name; a pending menu choice wins until taken.
    pub fn sync_shader_pack(&mut self, applied: Option<&str>) {
        if self.renderer.shader_pack_request.is_none()
            && self.renderer.shader_pack.as_deref() != applied
        {
            self.renderer.shader_pack = applied.map(str::to_owned);
        }
    }

    /// Consume the pack name the picker selected. Its [`RenderMode::ShaderPack`] switch, when
    /// the mode changed too, arrives through [`Self::take_render_mode_request`].
    pub fn take_shader_pack_request(&mut self) -> Option<String> {
        self.renderer.shader_pack_request.take()
    }

    /// Asks the app to reload shader packs as Iris's reload key does: re-list the pack
    /// folder, then re-read the selected pack (source and options) from disk and swap it in
    /// once translated, drawing the current pack meanwhile. The one entry point for anything
    /// that changes a pack on disk, such as its options screen applying.
    pub fn request_shader_pack_reload(&mut self) {
        self.renderer.shader_pack_reload = true;
    }

    /// Consume a [`Self::request_shader_pack_reload`].
    pub fn take_shader_pack_reload(&mut self) -> bool {
        std::mem::take(&mut self.renderer.shader_pack_reload)
    }

    /// Queues the Shaders tab's file-picker import. Presses while an
    /// import is queued or running are ignored.
    pub(super) fn request_shader_pack_import(&mut self) {
        if self.renderer.shader_pack_import == PackImport::Idle {
            self.renderer.shader_pack_import = PackImport::Requested;
        }
    }

    /// Consumes a queued import for the host, which then reports its end through
    /// [`Self::finish_shader_pack_import`].
    pub fn take_shader_pack_import(&mut self) -> bool {
        let requested = self.renderer.shader_pack_import == PackImport::Requested;
        if requested {
            self.renderer.shader_pack_import = PackImport::Running;
        }
        requested
    }

    /// Accepts imports again once the host's picker and copy have finished.
    pub fn finish_shader_pack_import(&mut self) {
        self.renderer.shader_pack_import = PackImport::Idle;
    }

    /// Whether a shader screen, queued command or picker still needs its host to run.
    #[must_use]
    pub fn has_shader_pack_work(&self) -> bool {
        self.takes_shader_pack_drops()
            || self.renderer.shader_pack_request.is_some()
            || self.renderer.shader_pack_reload
            || self.renderer.shader_pack_import != PackImport::Idle
            || self.renderer.shader_pack_remove_request.is_some()
            || self.renderer.shader_pack_removing.is_some()
            || self.has_shader_option_work()
            || self.has_shader_pack_feedback()
    }

    /// Whether files dropped on the window go to the shader-pack folder while the Shaders
    /// tab, which lists the packs, is on screen.
    #[must_use]
    pub fn takes_shader_pack_drops(&self) -> bool {
        use launcher::menu::settings_sections::SettingSection;
        self.nav.visible
            && self.nav.screen == MenuScreen::Settings
            && SettingSection::from_index(self.preferences.settings.section)
                == Some(SettingSection::Shaders)
    }

    /// The highlighted choice; `None` while the selected pack is not in the synced list.
    pub(super) fn renderer_choice(&self) -> Option<RendererChoice> {
        match self.renderer.render_mode {
            RenderMode::Vanilla => Some(RendererChoice::Vanilla),
            RenderMode::Enhanced => Some(RendererChoice::Enhanced),
            RenderMode::ShaderPack => {
                let selected = self.renderer.shader_pack.as_deref()?;
                let index = self
                    .renderer
                    .shader_packs
                    .iter()
                    .position(|name| name == selected)?;
                u16::try_from(index).ok().map(|index| {
                    RendererChoice::ShaderPack(index, self.renderer.shader_packs_revision)
                })
            }
        }
    }

    /// Queues the mode and pack requests for a picker press on a compiled renderer.
    pub(super) fn select_renderer(&mut self, choice: RendererChoice) {
        let mode = match choice {
            RendererChoice::Vanilla => RenderMode::Vanilla,
            RendererChoice::Enhanced if render_model::ENHANCED_RENDERING_ENABLED => {
                RenderMode::Enhanced
            }
            RendererChoice::ShaderPack(index, revision)
                if revision == self.renderer.shader_packs_revision =>
            {
                let Some(name) = self.renderer.shader_packs.get(usize::from(index)) else {
                    return;
                };
                self.renderer.shader_pack = Some(name.clone());
                self.renderer.shader_pack_request = Some(name.clone());
                RenderMode::ShaderPack
            }
            _ => return,
        };
        if self.renderer.render_mode != mode {
            self.renderer.render_mode = mode;
            self.renderer.render_mode_request = Some(mode);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::MenuAction;

    /// Creates a menu with two discovered packs.
    fn menu() -> MenuRuntime {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.sync_shader_packs(vec!["Dusk.zip".to_owned(), "Lumen".to_owned()]);
        menu
    }

    #[test]
    fn picking_a_pack_requests_shader_pack_mode_and_its_name() {
        let mut menu = menu();
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            1,
            menu.renderer.shader_packs_revision,
        )));
        assert_eq!(
            menu.take_render_mode_request(),
            Some(RenderMode::ShaderPack)
        );
        assert_eq!(menu.take_shader_pack_request().as_deref(), Some("Lumen"));
        assert_eq!(
            menu.view().renderer,
            Some(RendererChoice::ShaderPack(
                1,
                menu.renderer.shader_packs_revision
            ))
        );
        menu.activate(MenuAction::SelectRenderer(RendererChoice::Vanilla));
        assert_eq!(menu.take_render_mode_request(), Some(RenderMode::Vanilla));
        assert_eq!(menu.take_shader_pack_request(), None);
        assert_eq!(menu.view().renderer, Some(RendererChoice::Vanilla));
        assert_eq!(menu.take_render_mode_request(), None);
    }

    #[test]
    fn a_picker_action_from_before_a_pack_refresh_is_ignored() {
        let mut menu = menu();
        menu.sync_shader_packs(vec!["Lumen".to_owned()]);
        menu.sync_render_mode(RenderMode::ShaderPack);
        menu.sync_shader_pack(Some("Lumen"));
        let old_choice = menu.view().renderer.unwrap();
        menu.sync_shader_packs(vec!["Dusk.zip".to_owned(), "Lumen".to_owned()]);
        menu.activate(MenuAction::SelectRenderer(old_choice));
        assert_eq!(menu.take_shader_pack_request(), None);
        assert_eq!(menu.renderer.shader_pack.as_deref(), Some("Lumen"));
    }

    #[test]
    fn reselecting_the_saved_pack_requests_it_again() {
        let mut menu = menu();
        menu.sync_render_mode(RenderMode::ShaderPack);
        menu.sync_shader_pack(Some("Lumen"));
        menu.select_renderer(RendererChoice::ShaderPack(
            1,
            menu.renderer.shader_packs_revision,
        ));
        assert_eq!(menu.take_shader_pack_request().as_deref(), Some("Lumen"));
    }

    #[test]
    fn picking_enhanced_follows_the_enhanced_feature() {
        let mut menu = menu();
        menu.activate(MenuAction::SelectRenderer(RendererChoice::Enhanced));
        let expected = render_model::ENHANCED_RENDERING_ENABLED.then_some(RenderMode::Enhanced);
        assert_eq!(menu.take_render_mode_request(), expected);
        assert_eq!(
            menu.view().render_mode,
            expected.unwrap_or(RenderMode::Vanilla)
        );
    }

    #[test]
    fn missing_packs_are_ignored_and_the_selection_follows_its_name() {
        let mut menu = menu();
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            7,
            menu.renderer.shader_packs_revision,
        )));
        assert_eq!(menu.take_render_mode_request(), None);
        assert_eq!(menu.take_shader_pack_request(), None);
        menu.sync_render_mode(RenderMode::ShaderPack);
        menu.sync_shader_pack(Some("Lumen"));
        assert_eq!(
            menu.view().renderer,
            Some(RendererChoice::ShaderPack(
                1,
                menu.renderer.shader_packs_revision
            ))
        );
        menu.sync_shader_packs(vec!["Lumen".to_owned()]);
        assert_eq!(
            menu.view().renderer,
            Some(RendererChoice::ShaderPack(
                0,
                menu.renderer.shader_packs_revision
            ))
        );
        assert_eq!(menu.view().shader_packs[..], ["Lumen".to_owned()]);
        menu.sync_shader_packs(Vec::new());
        assert_eq!(menu.view().renderer, None);
        assert_eq!(menu.view().shader_pack.as_deref(), Some("Lumen"));
    }

    #[test]
    fn a_pending_pack_choice_survives_mirroring_until_taken() {
        let mut menu = menu();
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            0,
            menu.renderer.shader_packs_revision,
        )));
        menu.sync_render_mode(RenderMode::Vanilla);
        menu.sync_shader_pack(None);
        assert_eq!(
            menu.view().renderer,
            Some(RendererChoice::ShaderPack(
                0,
                menu.renderer.shader_packs_revision
            ))
        );
        assert_eq!(menu.take_shader_pack_request().as_deref(), Some("Dusk.zip"));
        assert_eq!(
            menu.take_render_mode_request(),
            Some(RenderMode::ShaderPack)
        );
        menu.sync_render_mode(RenderMode::Vanilla);
        menu.sync_shader_pack(None);
        assert_eq!(menu.view().renderer, Some(RendererChoice::Vanilla));
    }

    #[test]
    fn a_reload_request_is_taken_once() {
        let mut menu = menu();
        assert!(!menu.take_shader_pack_reload());
        menu.request_shader_pack_reload();
        menu.request_shader_pack_reload();
        assert!(menu.take_shader_pack_reload());
        assert!(!menu.take_shader_pack_reload());
    }

    #[test]
    fn one_picked_import_runs_at_a_time() {
        let mut menu = menu();
        assert!(!menu.take_shader_pack_import());
        menu.activate(MenuAction::ImportShaderPacks);
        menu.activate(MenuAction::ImportShaderPacks);
        assert!(menu.view().shader_pack_importing);
        assert!(menu.take_shader_pack_import());
        menu.activate(MenuAction::ImportShaderPacks);
        assert!(!menu.take_shader_pack_import());
        menu.finish_shader_pack_import();
        assert!(!menu.view().shader_pack_importing);
        menu.activate(MenuAction::ImportShaderPacks);
        assert!(menu.take_shader_pack_import());
    }

    #[test]
    fn only_shader_settings_takes_dropped_shader_packs() {
        use launcher::menu::settings_sections::SettingSection;
        let mut menu = menu();
        menu.nav.screen = MenuScreen::Settings;
        for section in [
            SettingSection::General,
            SettingSection::GlobalTexturePack,
            SettingSection::Video,
            SettingSection::Shaders,
        ] {
            menu.preferences.settings.section = section.definition().index;
            assert_eq!(
                menu.takes_shader_pack_drops(),
                section == SettingSection::Shaders,
                "{section:?}"
            );
        }
        menu.nav.visible = false;
        assert!(!menu.takes_shader_pack_drops());
        menu.nav.visible = true;
        menu.nav.screen = MenuScreen::Play;
        assert!(!menu.takes_shader_pack_drops());
    }

    #[test]
    fn the_shaders_tab_reload_action_uses_the_existing_request() {
        let mut menu = menu();
        menu.activate(MenuAction::ReloadShaders);
        assert!(menu.take_shader_pack_reload());
        assert!(!menu.take_shader_pack_reload());
    }

    #[test]
    fn the_video_shortcut_opens_shaders_without_changing_the_pack() {
        use launcher::menu::settings_sections::SettingSection;
        let mut menu = menu();
        menu.sync_render_mode(RenderMode::ShaderPack);
        menu.sync_shader_pack(Some("Lumen"));
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu.activate(MenuAction::SettingsSection(
            SettingSection::Video.definition().index,
        ));
        menu.activate(MenuAction::SettingsShaders);
        assert_eq!(
            menu.view().settings.section,
            SettingSection::Shaders.definition().index
        );
        assert_eq!(menu.take_shader_pack_request(), None);
        assert_eq!(menu.take_render_mode_request(), None);
        assert_eq!(menu.view().shader_pack.as_deref(), Some("Lumen"));
    }

    /// Every client offers the reload key for the integrated renderer.
    #[test]
    fn shader_pack_controls_are_available() {
        use launcher::menu::settings_options::BindingId;
        assert!(BindingId::ReloadShaders.row(false).is_some());
    }
}

#[cfg(test)]
mod removal_tests {
    use super::*;
    use launcher::menu::{MenuAction, MenuDialog};

    #[test]
    fn removing_a_remembered_pack_preserves_the_applied_renderer() {
        for mode in [RenderMode::Vanilla, RenderMode::Enhanced] {
            let mut menu = MenuRuntime::new(true, 2, "Steve".into());
            menu.sync_shader_packs(vec!["Dusk.zip".into()]);
            menu.sync_shader_pack(Some("Dusk.zip"));
            menu.sync_render_mode(mode);
            let revision = menu.view().shader_packs_revision;
            menu.activate(MenuAction::RemoveShaderPackDialog(0, revision));
            menu.activate(MenuAction::ConfirmRemoveShaderPack(0, revision));
            assert_eq!(menu.take_shader_pack_removal().as_deref(), Some("Dusk.zip"));
            assert_eq!(menu.view().render_mode, mode);
            assert!(menu.take_render_mode_request().is_none());
        }
    }

    #[test]
    fn removal_requires_current_confirmation_and_leaves_mode_changes_to_the_host() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".into());
        menu.sync_shader_packs(vec!["Dusk.zip".into(), "Lumen".into()]);
        let revision = menu.view().shader_packs_revision;
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            0, revision,
        )));
        menu.take_render_mode_request();
        menu.take_shader_pack_request();
        menu.activate(MenuAction::ConfirmRemoveShaderPack(0, revision));
        assert!(menu.take_shader_pack_removal().is_none());
        menu.activate(MenuAction::RemoveShaderPackDialog(0, revision));
        assert_eq!(
            menu.view().dialog,
            Some(MenuDialog::RemoveShaderPack(0, revision))
        );
        menu.activate(MenuAction::DismissDialog);
        menu.activate(MenuAction::ConfirmRemoveShaderPack(0, revision));
        assert!(menu.take_shader_pack_removal().is_none());
        menu.activate(MenuAction::RemoveShaderPackDialog(0, revision));
        menu.sync_shader_packs(vec!["Lumen".into()]);
        menu.activate(MenuAction::ConfirmRemoveShaderPack(0, revision));
        assert!(menu.take_shader_pack_removal().is_none());
        let revision = menu.view().shader_packs_revision;
        menu.activate(MenuAction::SelectRenderer(RendererChoice::ShaderPack(
            0, revision,
        )));
        menu.activate(MenuAction::RemoveShaderPackDialog(0, revision));
        menu.activate(MenuAction::ConfirmRemoveShaderPack(0, revision));
        assert_eq!(menu.take_shader_pack_removal().as_deref(), Some("Lumen"));
        assert_eq!(menu.view().render_mode, ui::RenderMode::ShaderPack);
        assert!(menu.take_render_mode_request().is_none());
        assert_eq!(menu.view().shader_pack_removing.as_deref(), Some("Lumen"));
        menu.activate(MenuAction::RemoveShaderPackDialog(0, revision));
        assert!(menu.view().dialog.is_none());
        menu.finish_shader_pack_removal();
        assert!(menu.view().shader_pack_removing.is_none());
    }
}
