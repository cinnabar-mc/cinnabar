//! Builds the launcher presentation from the active menu and account state.

use {
    super::*,
    launcher::menu::auth::AuthState,
    launcher::menu::view::{MenuView, SettingsInteraction, matching_friend_worlds},
};

impl MenuRuntime {
    /// The sign-in state screens show, which placeholder accounts present as signed in.
    fn presented_auth(&self) -> std::borrow::Cow<'_, AuthState> {
        if self.account.presentation_accounts {
            std::borrow::Cow::Borrowed(&AuthState::Authenticated)
        } else {
            self.current_auth()
        }
    }

    /// The friend worlds matching `query` that the Social drawer shows, so focus and joins agree.
    pub(super) fn social_friend_worlds(
        &self,
        query: &str,
    ) -> impl Iterator<Item = (u64, &MenuFriendCard)> {
        matching_friend_worlds(&self.catalog.friends, &self.presented_auth(), query)
    }

    /// Presents current interaction state while retaining each owner's published list storage.
    pub fn view(&self) -> MenuView {
        #[cfg(feature = "developer-control")]
        if let Some(view) = self.fixture_view() {
            return view;
        }
        let auth_state = self.current_auth();
        let catalog_loading = self.external.is_none()
            && (matches!(
                auth_state.as_ref(),
                AuthState::Checking
                    | AuthState::AwaitingCode { .. }
                    | AuthState::AwaitingXboxSignup { .. }
            ) || (*auth_state == AuthState::Authenticated
                && (!self.catalog.catalog_started || self.catalog.catalog.is_running())));
        let auth_state = self.presented_auth().into_owned();
        MenuView {
            updates: launcher_host::lifecycle::update::view(),
            visible: self.nav.visible,
            over_world: self.over_world(),
            screen: self.nav.screen,
            focused_action: self.focus_actions().get(self.nav.focused).copied(),
            hovered: self.nav.hovered,
            pressed: self.nav.pressed,
            navigation_focus_visible: self.nav.input_mode.navigation(),
            gamepad_input: self.nav.input_mode.gamepad(),
            touch_input: self.nav.input_mode.touch(),
            touch_available: self.nav.touch_available,
            touch_editor_open: self.touch_editor_shown(),
            website_link: self.account.website_link.view(),
            touch_layout: self.preferences.touch_layout.view(),
            server_tab: self.nav.server_tab,
            profile_tab: self.nav.profile_tab,
            dialog: self.nav.dialog,
            field: self.text.field,
            friend_query: self.text.friend_query.as_str().to_owned(),
            settings_query: self.text.settings_query.as_str().to_owned(),
            storage_query: self.text.storage_query.as_str().to_owned(),
            setting_value: self.text.setting_value.as_str().to_owned(),
            caret: self.caret(),
            name: self.text.name.as_str().to_owned(),
            address: self.text.address.as_str().to_owned(),
            port: self.text.port.as_str().to_owned(),
            macro_commands: (self.nav.screen == launcher::menu::MenuScreen::Settings).then(|| {
                core::array::from_fn(|slot| self.text.macro_commands[slot].as_str().to_owned())
            }),
            message: self.message.clone(),
            death_reason: String::new(),
            death_loading: self.death.death_loading,
            death_presentation: self.death.death_presentation,
            death_controls_visible: self.death_controls_ready(),
            gui_scale_percent: self.displayed_gui_scale_percent(),
            gui_scale_modified: self.display.gui_scale_preference.is_some()
                || !self.display.gui_scale.is_default(),
            fullscreen: self.display.fullscreen,
            render_mode: self.renderer.render_mode,
            shader_packs: std::sync::Arc::clone(&self.renderer.shader_packs),
            shader_packs_revision: self.renderer.shader_packs_revision,
            shader_pack_removing: self.renderer.shader_pack_removing.clone(),
            shader_pack_importing: self.renderer.shader_pack_import
                != super::renderer::PackImport::Idle,
            shader_catalog: self.shader_catalog_view(),
            shader_pack: (self.renderer.render_mode == ui::RenderMode::ShaderPack)
                .then(|| self.renderer.shader_pack.clone())
                .flatten(),
            renderer: self.renderer_choice(),
            shader_options_available: self.shader_options_available(),
            renderer_issue: self.renderer_issue(),
            shader_pack_loading: self.renderer_loading(),
            vsync: self.display.vsync,
            display_name: self.presented_display_name(),
            servers: self.catalog.servers.clone(),
            featured: self.catalog.featured.clone(),
            realms: self.catalog.realms.clone(),
            friends: self.catalog.friends.clone(),
            lan_worlds: self.catalog.lan_worlds.clone(),
            featured_icon: None,
            realm_icon: None,
            friend_icon: None,
            saved_icon: None,
            profile_icon: None,
            catalog_loading,
            catalog_message: if self.external.is_some() {
                Some(external::SERVICE_JOINS_UNAVAILABLE.into())
            } else {
                self.catalog.catalog_message.clone()
            },
            sign_in_browser: self.account.sign_in_browser.state(&auth_state),
            sign_in_requested: self.account.sign_in_requested,
            auth_state,
            connecting: self.is_connecting(),
            dressing_room: self.skins.dressing_room.clone(),
            player_skin: Some(self.skins.player_skin.standard_skin()),
            player_skin_model: self.skins.player_skin.model(),
            disconnect_message: self.play.disconnect_message.clone(),
            can_reconnect: self.can_reconnect(),
            editing: self.text.editing,
            local_worlds: self.worlds.local_worlds.clone(),
            local: self.local_view(),
            settings: SettingsInteraction {
                undo: self.preferences.undo.as_ref().map(|undo| undo.reset),
                ..self.preferences.settings
            },
            settings_options: std::sync::Arc::clone(&self.preferences.settings_options),
            storage: std::sync::Arc::clone(&self.preferences.storage),
            settings_transfer: self.preferences.transfer.view(),
            language_choices: std::sync::Arc::clone(&self.preferences.language_choices),
            feeds: self.presented_feeds(),
            hosting: self.hosting_world(),
            world_settings: self.world_settings_view(),
            invite: self.invite_view(),
            realm_membership: self.catalog.realm_membership.state.clone(),
            leaving_realm: self.catalog.realm_leave.leaving(),
            join_request: self.join_request_view(),
            global_resources: self.content.global_resources.clone(),
            mods: self.content.mods.clone(),
            shader_options: self.shader_options_view(),
            minecraft_import: self.content.minecraft_import.clone(),
            replays: self.content.replays.library.clone(),
        }
    }
}

impl client_ui::ui_runtime::presentation::forms::scene_policy::MenuScene for MenuRuntime {
    /// Preserves the current menu visibility without a deferred projection.
    fn is_visible(&self) -> bool {
        self.is_visible()
    }
    /// Supplies the same view formerly read directly by UI.
    fn view(&self) -> launcher::menu::MenuView {
        self.view()
    }
    /// Supplies the current visible screen without changing its transition.
    fn scene(&self) -> Option<launcher::menu::MenuScreen> {
        self.scene()
    }
    /// Preserves the menu's relationship to the connected world.
    fn over_world(&self) -> bool {
        self.over_world()
    }
    /// Preserves the launcher's panorama policy.
    fn uses_panorama(&self) -> bool {
        self.uses_panorama()
    }
    fn shader_comparison_open(&self) -> bool {
        self.shader_preview().is_some()
    }
}

#[cfg(test)]
mod tests;
