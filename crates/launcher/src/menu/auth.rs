//! Account status reported to launcher screens.

use super::{
    MenuAction,
    view::{MenuFeeds, MenuView},
};

/// An interactive account request consumed by the host that owns sign-in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountIntent {
    SignIn,
    Cancel,
    SignOut,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthState {
    SignedOut,
    Checking,
    AwaitingCode { uri: String, code: String },
    AwaitingXboxSignup { uri: String },
    Authenticated,
    Failed(String),
}

impl AuthState {
    /// Whether Microsoft sign-in or Xbox profile creation is waiting on the browser.
    pub fn awaiting_browser(&self) -> bool {
        matches!(
            self,
            Self::AwaitingCode { .. } | Self::AwaitingXboxSignup { .. }
        )
    }

    /// Whether this status asks for the sign-in prompt; background checks and failures do not.
    pub fn prompts_sign_in(&self, requested: bool) -> bool {
        self.awaiting_browser() || (requested && matches!(self, Self::Checking | Self::Failed(_)))
    }
}

/// An active helper owns its prompt; the launcher core owns completed account status.
pub fn select_auth<'a>(
    supervisor: Option<&'a AuthState>,
    control: Option<&'a AuthState>,
) -> &'a AuthState {
    match (supervisor, control) {
        (
            Some(
                state @ (AuthState::Checking
                | AuthState::AwaitingCode { .. }
                | AuthState::AwaitingXboxSignup { .. }
                | AuthState::Failed(_)),
            ),
            _,
        ) => state,
        (_, Some(state)) | (Some(state), None) => state,
        _ => &AuthState::SignedOut,
    }
}

impl MenuFeeds {
    /// Opens the account picker when signed out with stored accounts. Starts a direct sign-in over
    /// a world, where the picker is unavailable, when the active account's check failed, so it can
    /// be retried, and when no account is stored.
    pub fn sign_in_action(&self, auth_state: &AuthState, over_world: bool) -> MenuAction {
        let stored = !self.accounts.is_empty() || self.license_account;
        let retry_active =
            matches!(auth_state, AuthState::Failed(_)) && self.account_active_id.is_some();
        if stored && !over_world && !retry_active {
            MenuAction::OpenAccounts
        } else {
            MenuAction::StartSignIn
        }
    }
}

impl MenuView {
    /// The sign-in entry's action for this view; see [`MenuFeeds::sign_in_action`].
    pub fn sign_in_action(&self) -> MenuAction {
        self.feeds.sign_in_action(&self.auth_state, self.over_world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_and_failed_prompts_outrank_stale_core_status() {
        for prompt in [
            AuthState::Checking,
            AuthState::AwaitingCode {
                uri: "https://example.invalid".into(),
                code: "TEST-CODE".into(),
            },
            AuthState::AwaitingXboxSignup {
                uri: "https://sisu.xboxlive.com/signup".into(),
            },
            AuthState::Failed("Try again.".into()),
        ] {
            for core in [AuthState::SignedOut, AuthState::Authenticated] {
                assert_eq!(select_auth(Some(&prompt), Some(&core)), &prompt);
            }
        }
        assert_eq!(
            select_auth(Some(&AuthState::Authenticated), Some(&AuthState::SignedOut)),
            &AuthState::SignedOut
        );
        assert_eq!(
            select_auth(Some(&AuthState::Authenticated), None),
            &AuthState::Authenticated
        );
        assert_eq!(select_auth(None, None), &AuthState::SignedOut);
    }

    #[test]
    fn sign_in_action_opens_account_picker_when_saved_accounts_exist() {
        let mut view = MenuView::new(true, "Player".into());
        assert_eq!(view.sign_in_action(), MenuAction::StartSignIn);

        view.feeds.accounts.push(crate::accounts::AccountProfile {
            id: "1".into(),
            gamertag: "One".into(),
            picture_path: None,
        });
        assert_eq!(view.sign_in_action(), MenuAction::OpenAccounts);

        view.over_world = true;
        assert_eq!(view.sign_in_action(), MenuAction::StartSignIn);
        view.over_world = false;

        view.auth_state = AuthState::Failed("expired".into());
        view.feeds.account_active_id = Some("1".into());
        assert_eq!(view.sign_in_action(), MenuAction::StartSignIn);
        view.feeds.account_active_id = None;
        assert_eq!(view.sign_in_action(), MenuAction::OpenAccounts);

        view.feeds.accounts.clear();
        view.feeds.license_account = true;
        assert_eq!(view.sign_in_action(), MenuAction::OpenAccounts);
    }
}
