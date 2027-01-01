//! Explicit account and preference handoffs for a host without native launcher services.

use super::MenuRuntime;
use launcher::menu::{
    MenuAction, MenuScreen,
    auth::{AccountIntent, AuthState},
    social::FeedStatus,
    view::{JoinStage, MenuProfile, SavedServer},
};

/// The browser cannot use account-service join targets yet.
pub(super) const SERVICE_JOINS_UNAVAILABLE: &str =
    "Realms, friends' worlds and featured experiences cannot be joined from a browser yet.";

/// Plain menu data only; the platform host owns all runtime and storage handles.
#[derive(Debug, Default)]
pub(super) struct ExternalServices {
    intent: Option<AccountIntent>,
    pub(super) preferences_dirty: bool,
    gui_scale: ui::GuiScaleModifier,
    identity: Option<String>,
}

impl MenuRuntime {
    /// Selects externally driven services before the first menu frame.
    pub fn use_external_services(
        &mut self,
        servers: Vec<SavedServer>,
        gui_scale: ui::GuiScaleModifier,
    ) {
        self.stop_catalog();
        self.account.auth_process = None;
        self.account.auth_attempted = true;
        self.account.auth_restart_requested = false;
        self.external = Some(ExternalServices {
            gui_scale,
            ..Default::default()
        });
        self.catalog.servers.replace(servers);
        self.catalog.retain_saved_avatars();
        self.catalog.social.settle_without_core(FeedStatus::Failed);
        self.display.gui_scale_preference = None;
        self.display.gui_scale = gui_scale;
        self.account.control_auth = Some(AuthState::SignedOut);
        self.show_home();
    }

    /// Takes one coalesced interactive request for the external account owner.
    pub fn take_account_intent(&mut self) -> Option<AccountIntent> {
        self.external.as_mut()?.intent.take()
    }

    /// Publishes the external account without launching helpers or storing credentials.
    pub fn sync_external_account(
        &mut self,
        state: AuthState,
        profile: MenuProfile,
        stage: Option<JoinStage>,
    ) {
        let Some(external) = self.external.as_mut() else {
            return;
        };
        let retired = match state {
            AuthState::Authenticated => {
                let retired = external
                    .identity
                    .as_ref()
                    .is_none_or(|old| old != &profile.gamertag);
                external.identity = Some(profile.gamertag.clone());
                retired
            }
            AuthState::SignedOut => external.identity.take().is_some(),
            _ => false,
        };
        if retired {
            self.clear_retry_target();
        }
        self.catalog.feeds.profile = profile;
        self.apply_control_auth(state);
        if self.is_connecting() {
            self.catalog.feeds.join.observe(stage);
        }
    }

    /// Returns the active sign-in link only for a freshly resolved menu action.
    pub fn external_sign_in_link(&self, action: MenuAction) -> Option<String> {
        if self.external.is_none()
            || action != MenuAction::OpenSignInLink
            || !self.nav.visible
            || !self.sign_in_focus()?.contains(&action)
        {
            return None;
        }
        match self.current_auth().as_ref() {
            AuthState::AwaitingCode { code, .. } => launcher::menu::sign_in::device_code_url(code),
            AuthState::AwaitingXboxSignup { uri } => Some(uri.clone()),
            _ => None,
        }
    }

    /// Restores the host's saved pins before the first external menu frame.
    pub fn restore_external_favorites(
        &mut self,
        saved: &launcher::menu::settings_options::SettingsOptions,
    ) {
        if self.external.is_some() {
            std::sync::Arc::make_mut(&mut self.preferences.settings_options)
                .retain_favorites_from(saved);
        }
    }

    /// Signals a preference edit. Save the favorites from `settings_snapshot` alongside this pair.
    /// The host reports write failures.
    pub fn take_external_preferences(
        &mut self,
    ) -> Option<(Vec<SavedServer>, ui::GuiScaleModifier)> {
        let external = self.external.as_mut()?;
        external.preferences_dirty |= external.gui_scale != self.display.gui_scale;
        external.gui_scale = self.display.gui_scale;
        if !std::mem::take(&mut external.preferences_dirty) {
            return None;
        }
        Some((self.catalog.servers.to_vec(), self.display.gui_scale))
    }

    /// Whether a dialog currently covers the menu screen.
    pub fn dialog_open(&self) -> bool {
        self.nav.dialog.is_some()
    }

    /// Shows a dismissible notice over the current menu screen.
    pub fn show_notice(&mut self, message: &str) {
        self.message = Some(message.to_owned());
        self.nav.dialog = Some(launcher::menu::MenuDialog::Notice);
        self.nav.focused = 0;
        self.text.field = None;
    }

    /// Routes account actions to the external host and refuses unsupported native services.
    pub(super) fn external_action(&mut self, action: MenuAction) -> bool {
        let Some(external) = &mut self.external else {
            return false;
        };
        match action {
            MenuAction::StartSignIn => {
                external.intent = Some(AccountIntent::SignIn);
                self.account.sign_in_requested = true;
                self.account.sign_in_cancelled = false;
                self.account.control_auth = Some(AuthState::Checking);
                self.focus_sign_in_prompt();
            }
            MenuAction::CancelSignIn | MenuAction::CloseSignIn => {
                external.intent = Some(AccountIntent::Cancel);
                self.account.sign_in_requested = false;
                self.account.sign_in_cancelled = true;
                self.nav.dialog = None;
            }
            MenuAction::SignOut => {
                external.intent = Some(AccountIntent::SignOut);
                self.enter(MenuScreen::Profile);
            }
            MenuAction::OpenSignInLink => {} // The host opens it within the browser gesture.
            MenuAction::AddAccount | MenuAction::SwitchAccount(_) => {
                self.show_notice("Sign out before using another account in this browser tab.");
            }
            MenuAction::PlayRealm(_)
            | MenuAction::PlayFriend(_)
            | MenuAction::JoinSocialFriend(_)
            | MenuAction::JoinWorldInvite(_) => {
                self.show_notice(SERVICE_JOINS_UNAVAILABLE);
            }
            _ => return false,
        }
        true
    }

    /// Queues addressed joins without a native account cache or helper cleanup barrier.
    pub(super) fn request_external_connect(&mut self, intent: client_state::JoinIntent) {
        if !matches!(
            super::target_for(&intent.address),
            bridge::contract::ConnectTarget::Server(_)
        ) {
            self.show_notice(SERVICE_JOINS_UNAVAILABLE);
            return;
        }
        if intent.address.trim().is_empty() {
            self.show_notice("That server has no address.");
            return;
        }
        bridge::join_profile::JoinProfile::begin();
        self.remember_session_origin();
        self.remember_retry_target(&intent);
        self.play.intents.join = Some(intent);
        self.play.disconnect_message = None;
        self.show_connecting();
    }
}

#[cfg(test)]
mod tests;
