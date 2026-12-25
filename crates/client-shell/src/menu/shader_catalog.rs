use launcher::menu::shader_catalog::{Action, Device, PackId, Page, Preview, PreviewLoad, View};

use super::{MenuRuntime, renderer::PackImport};

#[derive(Debug, Default)]
pub(super) struct State {
    view: View,
    install_request: Option<PackId>,
}

impl MenuRuntime {
    pub(super) fn shader_catalog_view(&self) -> View {
        let mut view = self.renderer.shader_catalog.view;
        if self.shader_preview().is_none() {
            view.preview = None;
        }
        view
    }

    pub(super) fn activate_shader_catalog(&mut self, action: Action) {
        if !self.takes_shader_pack_drops() || self.shader_options_view().is_some() {
            return;
        }
        let over_world = self.over_world();
        let state = &mut self.renderer.shader_catalog;
        let previous_page = state.view.page;
        let was_comparing = state.view.preview.is_some();
        match action {
            Action::Library => state.view.page = Page::Library,
            Action::Discover(category) => state.view.page = Page::Discover(category),
            Action::Detail(category, pack) if pack.matches(category) => {
                state.view.page = Page::Detail(category, pack);
            }
            Action::Creator(pack, gallery) => {
                launcher_host::desktop::open_url(&pack.pack().page(gallery));
            }
            Action::Install(pack)
                if self.renderer.shader_pack_import == PackImport::Idle
                    && pack.pack().release.is_some_and(|release| {
                        !self
                            .renderer
                            .shader_packs
                            .iter()
                            .any(|name| name == release.filename)
                    }) =>
            {
                self.renderer.shader_pack_import = PackImport::Running;
                state.view.installing = Some(pack);
                state.install_request = Some(pack);
            }
            Action::Compare(index, revision)
                if revision == self.renderer.shader_packs_revision
                    && state.view.device != Device::Blocked
                    && self.renderer.shader_pack_import == PackImport::Idle
                    && self.renderer.shader_pack_removing.is_none()
                    && self.renderer.shader_packs.get(usize::from(index)).is_some()
                    && over_world =>
            {
                state.view.preview = Some(Preview {
                    index,
                    revision,
                    after: false,
                    load: PreviewLoad::Loading,
                });
            }
            Action::ShowShader(after) => {
                if let Some(preview) = state.view.preview.as_mut()
                    && preview.after != after
                {
                    preview.after = after;
                    preview.load = PreviewLoad::Loading;
                }
            }
            Action::EndCompare => state.view.preview = None,
            _ => return,
        }
        if previous_page != state.view.page || was_comparing != state.view.preview.is_some() {
            self.nav.focused = 0;
        }
    }

    /// Consumes the fixed catalog entry authorized by an explicit install press.
    pub fn take_shader_catalog_install(&mut self) -> Option<PackId> {
        self.renderer.shader_catalog.install_request.take()
    }

    /// Releases the shared picker/install gate when a catalog installation finishes.
    pub fn finish_shader_catalog_install(&mut self) {
        self.finish_shader_pack_import();
        self.renderer.shader_catalog.view.installing = None;
    }

    /// Reports the renderer's baseline capability for the current GPU.
    pub fn sync_shader_catalog_device(&mut self, device: Device) {
        self.renderer.shader_catalog.view.device = device;
    }

    /// Resolves the transient comparison choice against the current library and screen.
    pub fn shader_preview(&self) -> Option<(&str, Preview)> {
        let preview = self.renderer.shader_catalog.view.preview?;
        if !self.takes_shader_pack_drops()
            || !self.over_world()
            || preview.revision != self.renderer.shader_packs_revision
        {
            return None;
        }
        let name = self.renderer.shader_packs.get(usize::from(preview.index))?;
        Some((name, preview))
    }

    /// Publishes the feedback associated with the current comparison request.
    pub fn sync_shader_preview_load(&mut self, load: PreviewLoad) {
        if let Some(preview) = self.renderer.shader_catalog.view.preview.as_mut() {
            preview.load = load;
        }
    }

    /// Returns from an open comparison, then from catalog detail and discovery.
    pub(super) fn shader_catalog_back(&mut self) -> bool {
        if !self.takes_shader_pack_drops() || self.shader_options_view().is_some() {
            return false;
        }
        let view = &mut self.renderer.shader_catalog.view;
        if view.preview.take().is_some() {
            return true;
        }
        view.page = match view.page {
            Page::Library => return false,
            Page::Discover(_) => Page::Library,
            Page::Detail(category, _) => Page::Discover(category),
        };
        true
    }

    /// Clears comparison state when the Settings route disappears.
    pub(super) fn clear_shader_preview(&mut self) {
        self.renderer.shader_catalog.view.preview = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::MenuAction;

    #[test]
    fn changing_the_comparison_side_keeps_keyboard_focus() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".into());
        menu.show_world();
        menu.open_pause();
        menu.activate(MenuAction::PauseSettings);
        menu.activate(MenuAction::SettingsShaders);
        menu.sync_shader_packs(vec!["Imported.zip".into()]);
        let revision = menu.view().shader_packs_revision;
        menu.activate(MenuAction::ShaderCatalog(Action::Compare(0, revision)));
        let before = MenuAction::ShaderCatalog(Action::ShowShader(false));
        let after = MenuAction::ShaderCatalog(Action::ShowShader(true));
        let done = MenuAction::ShaderCatalog(Action::EndCompare);
        menu.refresh_settings_focus([before, after, done]);
        menu.nav.focused = 1;
        menu.activate_focused();
        assert!(menu.view().shader_catalog.preview.unwrap().after);
        assert_eq!(menu.view().focused_action, Some(after));
    }
}
