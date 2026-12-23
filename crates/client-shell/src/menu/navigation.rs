//! Menu screen navigation over a screen history, as vanilla's scene stack
//! pushes and pops screens, and how the menu sits in the scene stack.

mod focus;
mod regions;
pub(super) use focus::NavigationFocus;

use {
    super::MenuRuntime,
    launcher::menu::{
        MenuAction, MenuDialog, MenuScreen,
        flow::{MenuInputOwner, PendingLayers},
        worlds_tab::LocalWorldAction,
    },
};

impl MenuRuntime {
    /// The layer that takes focus and Back, resolved by the same order as the presented view
    /// but without building one.
    pub(super) fn input_owner(&self) -> MenuInputOwner {
        #[cfg(feature = "developer-control")]
        if self.sign_in_fixture.is_some() {
            return PendingLayers {
                dialog: self.dialog,
                ..Default::default()
            }
            .owner();
        }
        PendingLayers {
            connecting: self.is_connecting(),
            local_progress: self.worlds.local_ui.progress_open(),
            server_trust: self.feeds.server_trust.is_some(),
            dialog: self.dialog,
            // Placeholder accounts are always presented as signed in.
            sign_in: !self.presentation_accounts
                && self.current_auth().prompts_sign_in(self.sign_in_requested),
            join_request: self.join_request_pending(),
            disconnect: self.disconnect_message.is_some(),
            realm_membership: self.realm_membership.state.is_some(),
        }
        .owner()
    }

    /// Records the accepted leave action once before the session controller consumes it.
    pub(super) fn request_disconnect(&mut self) {
        if !self.intents.disconnect {
            bridge::leave_profile::LeaveProfile::begin();
            self.intents.disconnect = true;
        }
    }

    /// Invokes the enabled Apply action before leaving Global Resources.
    pub(super) fn apply_global_resources_on_leave(&mut self) {
        if self.scene() == Some(MenuScreen::Settings)
            && self.settings_section()
                == Some(launcher::menu::settings_sections::SettingSection::GlobalTexturePack)
            && self.content.global_resources.can_apply()
        {
            self.activate(MenuAction::GlobalResources(
                launcher::global_resources::Action::Apply,
            ));
        }
    }

    /// Opens pause over gameplay when no other menu or connection screen is active.
    pub fn open_pause(&mut self) {
        if self.visible || self.is_connecting() {
            return;
        }
        self.navigation_focus = NavigationFocus::default();
        self.history.reset(MenuScreen::Pause);
        self.screen = MenuScreen::Pause;
        self.focused = 0;
        self.message = None;
        self.visible = true;
    }

    /// Opens Chat settings over chat so Back returns directly to the retained editor.
    pub fn open_chat_settings(&mut self) {
        if self.visible || self.is_connecting() {
            return;
        }
        self.navigation_focus = NavigationFocus::default();
        self.history.reset(MenuScreen::Settings);
        self.show_top();
        self.activate(MenuAction::SettingsSection(
            launcher::menu::settings_sections::SettingSection::Chat
                .definition()
                .index,
        ));
    }

    /// The session is live: the menu gives way to the world.
    pub fn show_world(&mut self) {
        self.apply_global_resources_on_leave();
        self.reset_death();
        self.visible = false;
        self.navigation_focus = NavigationFocus::default();
        self.history.reset(MenuScreen::Home);
        self.screen = MenuScreen::Home;
        self.message = None;
        self.field = None;
    }

    pub fn show_connecting(&mut self) {
        self.apply_global_resources_on_leave();
        self.reset_death();
        self.visible = true;
        self.navigation_focus = NavigationFocus::default();
        self.history.reset(MenuScreen::Home);
        self.history.push(MenuScreen::Play);
        self.screen = MenuScreen::Play;
        self.message = Some("Connecting…".to_owned());
    }

    pub fn show_home(&mut self) {
        self.apply_global_resources_on_leave();
        self.reset_death();
        self.visible = true;
        self.navigation_focus = NavigationFocus::default();
        self.history.reset(MenuScreen::Home);
        self.screen = MenuScreen::Home;
        self.focused = 0;
        self.field = None;
        self.dialog = None;
    }

    pub(super) fn remember_session_origin(&mut self) {
        if self.over_world() || self.is_connecting() || self.disconnect_message.is_some() {
            return;
        }
        self.session_origin = self.history.screens().iter().rev().copied().find(|screen| {
            matches!(
                screen,
                MenuScreen::Play | MenuScreen::Social | MenuScreen::Servers
            )
        });
    }

    pub(super) fn show_session_origin(&mut self, fallback: MenuScreen) {
        let screen = self.session_origin.unwrap_or(fallback);
        self.navigation_focus = NavigationFocus::default();
        self.history.reset(MenuScreen::Home);
        if screen != MenuScreen::Home {
            self.history.push(screen);
        }
        self.show_top();
    }

    /// Leaving a world reveals the Play page retained when it was joined.
    pub fn show_after_disconnect(&mut self) {
        self.reset_death();
        self.retry_target = None;
        self.show_session_origin(MenuScreen::Home);
    }

    /// Whether a visible menu opened over the session's world (its history
    /// starts at pause, death or chat settings) rather than the launcher; true while hidden.
    pub fn over_world(&self) -> bool {
        !self.visible
            || matches!(
                self.history.screens().first(),
                Some(MenuScreen::Pause | MenuScreen::Death | MenuScreen::Settings)
            )
    }

    /// The visible screen, which the scene stack puts over the game.
    pub fn scene(&self) -> Option<MenuScreen> {
        self.visible.then_some(self.screen)
    }

    /// Opens `screen` over the current one, or returns to it when it is already
    /// open below; a tab of an open vanilla screen takes that screen's place.
    pub(super) fn enter(&mut self, screen: MenuScreen) {
        use launcher::menu::flow::menu_reference;
        self.remember_navigation_focus();
        let returning = screen != self.screen && self.history.screens().contains(&screen);
        let same = |open: MenuScreen| {
            open == screen
                || menu_reference(open).is_some_and(|r| menu_reference(screen) == Some(r))
        };
        match self
            .history
            .screens()
            .iter()
            .copied()
            .find(|open| same(*open))
        {
            Some(open) => {
                self.history.pop_back_to(open);
                self.history.pop();
                self.history.push(screen);
            }
            None => self.history.push(screen),
        }
        self.show_top();
        if returning {
            self.restore_navigation_focus();
        }
    }

    /// Moves `step` tabs along the Play screen's tab bar, as Bedrock's
    /// view-scoped `button.menu_tab_left` and `button.menu_tab_right` (`[` and
    /// `]`, or the bumpers). It acts only on the tab list itself, never past an
    /// end, under a dialog or prompt, while joining, or while a field takes text.
    pub(super) fn step_play_tab(&mut self, step: isize) {
        if !self.visible
            || self.is_connecting()
            || self.worlds.local_ui.progress_open()
            || self.field.is_some()
            || self.input_owner() != MenuInputOwner::Screen
            || self.local_screen_open()
        {
            return;
        }
        let tabs = launcher::menu::play::PLAY_TABS;
        let Some(target) = tabs
            .iter()
            .position(|tab| *tab == self.screen)
            .and_then(|index| index.checked_add_signed(step))
            .and_then(|index| tabs.get(index))
        else {
            return;
        };
        self.activate(MenuAction::Navigate(*target));
    }

    /// Shows the history's top screen with fresh focus.
    pub(super) fn show_top(&mut self) {
        let screen = self.history.top().unwrap_or(MenuScreen::Home);
        if screen != MenuScreen::Settings {
            self.apply_global_resources_on_leave();
        }
        self.close_realm_membership();
        if screen == MenuScreen::Death
            && self.screen != MenuScreen::Death
            && self.death.death_shown
            && self.death.death_presentation.controls_ready()
        {
            self.death.death_presentation.return_seconds = Some(0.0);
        }
        if screen != MenuScreen::Settings {
            self.settings_query.set_text("");
            self.preferences.settings.filter = Default::default();
            self.storage_query.set_text("");
        }
        self.screen = screen;
        self.navigation_focus.enter();
        if screen != MenuScreen::DressingRoom && self.skins.dressing_room.editor.is_some() {
            std::sync::Arc::make_mut(&mut self.skins.dressing_room).editor = None;
        }
        self.preferences.settings_input.geometry = super::focus::SettingsFocusGeometry::default();
        self.preferences.settings.slider_selected = None;
        self.preferences.settings_input.actions.clear();
        if screen == MenuScreen::Profile {
            self.feeds.profile_refresh_requested = true;
        }
        self.focused = 0;
        self.hovered = None;
        self.field = None;
        self.dialog = None;
        self.message = None;
        self.visible = true;
    }

    /// Backs out of the layer that owns input, never one hidden beneath it.
    pub(super) fn go_back(&mut self) {
        match self.input_owner() {
            MenuInputOwner::ServerTrust => self.answer_server_trust(false),
            MenuInputOwner::Dialog(MenuDialog::MinecraftImport) => {
                self.dismiss_minecraft_import(MenuAction::DismissDialog);
            }
            MenuInputOwner::Dialog(MenuDialog::Accounts) if self.sign_in_focus().is_some() => {
                self.activate(MenuAction::CancelSignIn);
            }
            MenuInputOwner::Dialog(_) => self.dismiss_accounts(),
            MenuInputOwner::SignIn => self.activate(MenuAction::CancelSignIn),
            // Declines, as vanilla's modal escape.
            MenuInputOwner::JoinRequest => self.answer_join_request(false),
            MenuInputOwner::Disconnect => self.dismiss_disconnect(),
            MenuInputOwner::RealmMembership => {
                self.activate_realm_membership(launcher::menu::realm_membership::Action::Back);
            }
            MenuInputOwner::Screen => self.leave_screen(),
        }
    }

    /// Closes the route's own panels first, then returns to the screen below; an in-game root
    /// closes the menu.
    fn leave_screen(&mut self) {
        if self.skins.dressing_room.editor.is_some() {
            self.activate(launcher::menu::MenuAction::DressingRoom(
                launcher::dressing_room::Action::Cancel,
            ));
            return;
        }
        if self.screen == MenuScreen::DressingRoom && self.skins.dressing_room.cosmetic_filter_open
        {
            self.activate(MenuAction::DressingRoom(
                launcher::dressing_room::Action::ToggleCosmeticFilter,
            ));
            return;
        }
        if self.screen == MenuScreen::Settings && self.content.global_resources.settings.is_some() {
            self.content
                .global_resource_actions
                .push(launcher::global_resources::Action::CloseSettings);
            return;
        }
        if self.screen == MenuScreen::Settings
            && let Some(index) = self.preferences.settings.dropdown
        {
            self.activate(MenuAction::SettingsDropdown(index));
            return;
        }
        if self.local_screen_open() {
            self.queue_local_action(LocalWorldAction::Back);
            return;
        }
        // Back on the join progress screen is its cancel button, where vanilla offers one.
        if self.is_connecting() {
            if self.feeds.join.cancellable() {
                self.request_disconnect();
            }
            return;
        }
        if self.shader_options_back() {
            return;
        }
        match self.screen {
            MenuScreen::Death => self.activate(MenuAction::OpenDeathGameMenu),
            _ if self.history.screens().len() > 1 => {
                self.history.pop();
                self.show_top();
                self.restore_navigation_focus();
            }
            MenuScreen::Pause if self.death.death_shown => {
                self.navigation_focus = NavigationFocus::default();
                self.history.reset(MenuScreen::Death);
                self.show_top();
            }
            MenuScreen::Pause => self.set_visible(false),
            MenuScreen::Settings => {
                self.history.pop();
                self.show_top();
                self.set_visible(false);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod focus_tests;

#[cfg(test)]
mod owner_tests;

#[cfg(test)]
mod global_resources_tests;
