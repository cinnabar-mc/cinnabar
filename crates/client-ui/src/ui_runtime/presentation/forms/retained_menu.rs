//! Retains the complete launcher output after its input and finite motion settle.
use launcher::menu::MenuScreen;
use std::{collections::HashMap, sync::Arc};
use {super::super::*, launcher::menu::MenuView};

pub(in crate::ui_runtime::presentation) struct RetainedMenu {
    pub(in crate::ui_runtime::presentation) view: Arc<MenuView>,
    frame: ([u32; 2], f32, SafeArea),
    font: Arc<RuntimeFontCatalog>,
    textures: Arc<UiRenderTextureArray>,
    settings: Arc<crate::ui_runtime::scene_stack::ScreenSettingsTable>,
    text_generation: [usize; 3],
    session: u64,
    scales: [f32; 2], // Effective and native GUI scales, whether the player's or a mod's.
    look: oreui::Look,
    offsets: HashMap<String, f32>,
}

impl UiPresentationRuntime {
    /// Only launcher scenes with no live overlay or continuously animated preview are retained.
    fn retainable_menu(&self, runtime: &UiRuntime) -> Option<&MenuView> {
        let view = self.repeatable_menu(runtime)?;
        (!view.over_world
            && view.field.is_none()
            && view.screen != MenuScreen::Pause
            && !(view.screen == MenuScreen::Home && self.preview.player_preview_icon.is_some()))
        .then_some(view)
    }

    fn repeatable_menu(&self, runtime: &UiRuntime) -> Option<&MenuView> {
        #[cfg(not(target_arch = "wasm32"))]
        if runtime.session.experiences.active || runtime.session.experiences.holds_world_entry() {
            return None;
        }
        let view = self.menu.menu_view.as_deref()?;
        (view.visible
            && !view.touch_editor_open
            && matches!(
                view.screen,
                MenuScreen::Pause | MenuScreen::Home | MenuScreen::Servers | MenuScreen::Settings
            )
            && !(view.screen == MenuScreen::Servers && oreui::animated_server_details(view))
            && !view.popup_open()
            && view.settings.key_remap.is_none()
            && !view.connecting
            && view.local.progress.is_none()
            && !(view.screen == MenuScreen::Settings
                && view.settings.section
                    == launcher::menu::settings_sections::SettingSection::Mods
                        .definition()
                        .index
                && !view.mods.library.update_progress.is_empty())
            && view.disconnect_message.is_none()
            && !view.auth_state.awaiting_browser()
            && self.loading_stage.is_none()
            && !runtime.session.chat_focused
            && !runtime.session.inventory_open
            && !runtime.session.local_sleeping
            && !runtime.session.emotes.is_open()
            && !runtime.session.sign_editor.is_open()
            && !runtime.session.command_block.is_open()
            && !runtime.session.forms.owns_input()
            && !runtime.session.credits.owns_input()
            && runtime.session.hud.toasts().is_empty()
            && runtime.session.hud.standing_toast().is_none()
            && !self.screens.mod_ui.mod_panel_painting()
            && !self.screens.mod_ui.experience_modal_open())
        .then_some(view)
    }

    /// Changes in view, resources, scroll position or viewport invalidate the retained output.
    pub(in crate::ui_runtime::presentation) fn retained_menu_input(
        &self,
        runtime: &UiRuntime,
        frame: ([u32; 2], f32, SafeArea),
    ) -> Option<UiRenderInput> {
        self.publication.last_frame.as_ref()?;
        let view = self.retainable_menu(runtime)?;
        let saved = self.menu.retained_menu.as_ref()?;
        ((Arc::ptr_eq(&saved.view, self.menu.menu_view.as_ref()?) || saved.view.as_ref() == view)
            && saved.frame == frame
            && saved.scales == self.menu_gui_scales(frame.0)
            && Arc::ptr_eq(&saved.font, &self.text.font)
            && Arc::ptr_eq(&saved.textures, &self.images.textures)
            && Arc::ptr_eq(&saved.settings, &self.screen_settings)
            && saved.text_generation == runtime.text_generation()
            && saved.session == runtime.session_id()
            && saved.look == self.screens.oreui.look
            && saved.offsets == *self.menu.menu_scrolls.offsets()
            && !self.menu.menu_scrolls.active()
            && !self
                .screens
                .oreui
                .transitions
                .active(self.time.clock.menu_seconds()))
        .then(|| self.publication.last_input.clone())
        .flatten()
    }

    /// Save only a completed frame; the next unchanged build keeps its hits and draw buffers.
    pub(in crate::ui_runtime::presentation) fn remember_menu(
        &mut self,
        runtime: &UiRuntime,
        frame: ([u32; 2], f32, SafeArea),
    ) {
        let settled = self
            .menu
            .menu_view
            .as_ref()
            .is_some_and(|view| view.visible)
            && self.repeatable_menu(runtime).is_some()
            && !self.menu.menu_scrolls.active()
            && !self
                .screens
                .oreui
                .transitions
                .active(self.time.clock.menu_seconds());
        if !settled
            && self
                .menu
                .menu_view
                .as_ref()
                .is_some_and(|view| view.visible)
        {
            self.time.clock.changes_every_frame();
        }
        let view = if settled
            && self.publication.last_frame.is_some()
            && self.retainable_menu(runtime).is_some()
        {
            self.menu.menu_view.as_ref().map(Arc::clone)
        } else {
            None
        };
        self.menu.retained_menu = view.map(|view| RetainedMenu {
            view,
            frame,
            font: Arc::clone(&self.text.font),
            textures: Arc::clone(&self.images.textures),
            settings: Arc::clone(&self.screen_settings),
            text_generation: runtime.text_generation(),
            session: runtime.session_id(),
            scales: self.menu_gui_scales(frame.0),
            look: self.screens.oreui.look,
            offsets: self.menu.menu_scrolls.offsets().clone(),
        });
    }
}

#[cfg(test)]
mod mod_update_tests {
    use super::*;
    use launcher::{
        menu::settings_sections::SettingSection,
        mods::{UpdatePhase, UpdateProgress},
    };

    #[test]
    fn world_menus_require_captured_world_inputs_for_reuse() {
        let mut presentation =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        let runtime = UiRuntime::new(0);
        for screen in [MenuScreen::Pause, MenuScreen::Settings] {
            let mut view = MenuView::new(true, "Fixture".into());
            view.screen = screen;
            view.over_world = true;
            presentation.set_menu_view(Some(view));
            assert!(presentation.repeatable_menu(&runtime).is_some());
            assert!(presentation.retainable_menu(&runtime).is_none());
        }
    }

    #[test]
    fn visible_mod_update_activity_keeps_frames_live_until_completion() {
        let mut presentation =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        let runtime = UiRuntime::new(0);
        let mut view = MenuView::new(true, "Fixture".into());
        view.screen = MenuScreen::Settings;
        view.settings.section = SettingSection::Mods.definition().index;
        Arc::make_mut(&mut view.mods).library.update_progress =
            vec![UpdateProgress::stage(1, UpdatePhase::Reloading)];
        presentation.set_menu_view(Some(view.clone()));
        assert!(
            presentation.retainable_menu(&runtime).is_none(),
            "the activity indicator must keep animating while reloading"
        );
        view.settings.section = SettingSection::General.definition().index;
        presentation.set_menu_view(Some(view.clone()));
        assert!(
            presentation.retainable_menu(&runtime).is_some(),
            "hidden progress does not animate another settings page"
        );
        view.settings.section = SettingSection::Mods.definition().index;
        Arc::make_mut(&mut view.mods)
            .library
            .update_progress
            .clear();
        presentation.set_menu_view(Some(view));
        assert!(
            presentation.retainable_menu(&runtime).is_some(),
            "completed mod updates restore frame retention"
        );
    }

    #[test]
    fn a_standing_toast_keeps_menu_frames_live_until_it_leaves() {
        let mut presentation =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        let mut runtime = UiRuntime::new(0);
        let mut view = MenuView::new(true, "Fixture".into());
        view.screen = MenuScreen::Settings;
        view.settings.section = SettingSection::General.definition().index;
        presentation.set_menu_view(Some(view));
        assert!(presentation.retainable_menu(&runtime).is_some());
        runtime.stand_toast(ui::StandingToast {
            id: 0,
            title: Arc::from("Loading shader pack Dusk…"),
            message: Arc::from(""),
            press: None,
            since_millis: 0,
            until_millis: u64::MAX,
        });
        assert!(
            presentation.retainable_menu(&runtime).is_none(),
            "the toast slides in and updates over the menu"
        );
        runtime.retire_standing_toast(1_000);
        runtime
            .session
            .hud
            .expire(1_000 + ui::TOAST_SLIDE_OUT_MILLIS);
        assert!(presentation.retainable_menu(&runtime).is_some());
    }
}
