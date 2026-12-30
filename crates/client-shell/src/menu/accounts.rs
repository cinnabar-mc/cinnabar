use launcher::accounts::{AccountProfile, AccountStore};

use {
    super::MenuRuntime,
    launcher::menu::{MenuAction, MenuDialog, auth::AuthState},
};

/// Placeholder identities shown while developer recordings present accounts.
const PRESENTATION_ACCOUNTS: [(&str, &str); 4] = [
    ("2535400000000001", "CinnabarDemo"),
    ("2535400000000002", "PixelPioneer"),
    ("2535400000000003", "BlockBuilder"),
    ("2535400000000004", "SkylineSurfer"),
];

#[derive(Debug, Default)]
pub(super) struct Manager {
    pub operation: Option<Operation>,
    remembered: Option<(String, Option<String>)>,
    pub pending_ready: bool,
    pub skip_control: bool,
    pub work: Option<crossbeam_channel::Receiver<(bool, bool)>>,
    pub(super) remember: Option<crossbeam_channel::Receiver<bool>>,
    remember_retry: Option<std::time::Instant>,
}

use launcher_host::accounts::{Operation, operation_job, remember};

impl MenuRuntime {
    pub(super) fn account_change_pending(&self) -> bool {
        self.catalog.feeds.account_adding
            || self.account.accounts.operation.is_some()
            || self.account.accounts.work.is_some()
    }

    fn account_store(&self) -> AccountStore {
        AccountStore::new(self.layout.auth_cache())
    }

    pub(super) fn open_accounts(&mut self) {
        if self.over_world() || self.is_connecting() {
            return;
        }
        self.reload_accounts();
        self.nav.dialog = Some(MenuDialog::Accounts);
        self.nav.focused = 0;
        self.catalog.feeds.account_error = None;
    }

    /// Presents a signed-in launcher with placeholder accounts, or restores the saved ones.
    /// Enabling needs a signed-out install with no sign-in under way, so no live account data
    /// or action can exist behind the placeholders.
    #[cfg(any(test, feature = "developer-control"))]
    pub fn set_presentation_accounts(&mut self, enabled: bool) -> bool {
        if enabled
            && (self.account_change_pending()
                || self.account.auth_restart_requested
                || self.account.auth_process.as_ref().is_some_and(|process| {
                    matches!(
                        process.state(),
                        AuthState::Checking
                            | AuthState::AwaitingCode { .. }
                            | AuthState::Authenticated
                    )
                })
                || self.layout.auth_cache().is_file())
        {
            return false;
        }
        self.account.presentation_accounts = enabled;
        self.catalog.feeds.account_error = None;
        self.reload_accounts();
        true
    }

    /// The feeds the UI sees; presentation mode shows the selected placeholder's loaded profile.
    pub(super) fn presented_feeds(&self) -> launcher::menu::view::MenuFeeds {
        let mut feeds = self.catalog.feeds.clone();
        if let std::borrow::Cow::Owned(profile) = self.presented_profile() {
            feeds.profile = profile;
        }
        feeds
    }

    /// The live profile, or the selected placeholder's completed one in presentation mode.
    pub(super) fn presented_profile(
        &self,
    ) -> std::borrow::Cow<'_, launcher::menu::view::MenuProfile> {
        if !self.account.presentation_accounts {
            return std::borrow::Cow::Borrowed(&self.catalog.feeds.profile);
        }
        std::borrow::Cow::Owned(launcher::menu::view::MenuProfile {
            loaded: true,
            xuid: self
                .catalog
                .feeds
                .account_active_id
                .clone()
                .unwrap_or_default(),
            gamertag: self.presented_display_name(),
            statistics_loaded: true,
            achievements_loaded: true,
            avatar_loaded: true,
            avatar_error: true,
            featured_screenshot_loaded: true,
            featured_screenshot_error: true,
            ..Default::default()
        })
    }

    /// The selected placeholder's name in presentation mode, otherwise the live display name.
    pub(super) fn presented_display_name(&self) -> String {
        self.account
            .presentation_accounts
            .then_some(self.catalog.feeds.account_active_id.as_deref())
            .flatten()
            .and_then(|active| PRESENTATION_ACCOUNTS.iter().find(|(id, _)| *id == active))
            .map_or_else(
                || self.account.display_name.clone(),
                |(_, name)| (*name).to_owned(),
            )
    }

    /// Account actions only change the in-memory presentation while it is shown.
    pub(super) fn presentation_blocks(&mut self, action: MenuAction) -> bool {
        if !self.account.presentation_accounts {
            return false;
        }
        match action {
            MenuAction::SwitchAccount(index) => {
                if let Some(account) = self.catalog.feeds.accounts.get(index) {
                    self.catalog.feeds.account_active_id = Some(account.id.clone());
                }
                self.nav.dialog = None;
                true
            }
            MenuAction::StartSignIn
            | MenuAction::CancelSignIn
            | MenuAction::CloseSignIn
            | MenuAction::AddAccount
            | MenuAction::SignOut
            | MenuAction::RemoveLicenseAccountDialog
            | MenuAction::ConfirmRemoveLicenseAccount => true,
            _ => false,
        }
    }

    fn reload_accounts(&mut self) {
        if self.account.presentation_accounts {
            self.catalog.feeds.accounts = PRESENTATION_ACCOUNTS
                .iter()
                .map(|(id, gamertag)| AccountProfile {
                    id: (*id).into(),
                    gamertag: (*gamertag).into(),
                    picture_path: None,
                })
                .collect();
            let shown = self
                .catalog
                .feeds
                .account_active_id
                .as_deref()
                .is_some_and(|active| PRESENTATION_ACCOUNTS.iter().any(|(id, _)| *id == active));
            if !shown {
                self.catalog.feeds.account_active_id = Some(PRESENTATION_ACCOUNTS[0].0.into());
            }
            return;
        }
        self.catalog.feeds.license_account = self.layout.license_cache().is_file();
        let store = self.account_store();
        match store.list() {
            Ok(accounts) => {
                self.catalog.feeds.accounts = accounts;
                self.catalog.feeds.account_active_id = self
                    .layout
                    .auth_cache()
                    .is_file()
                    .then(|| store.active_id().ok().flatten())
                    .flatten();
            }
            Err(_) => {
                self.catalog.feeds.account_error = Some("Could not load saved accounts.".into())
            }
        }
    }

    pub(super) fn add_account(&mut self) {
        if self.over_world()
            || self.is_connecting()
            || self.catalog.feeds.account_adding
            || self.account.accounts.work.is_some()
            || self.account.accounts.operation.is_some()
        {
            return;
        }
        self.nav.dialog = Some(MenuDialog::Accounts);
        if self.account.accounts.remember.is_some()
            || (self.layout.auth_cache().is_file()
                && self.catalog.feeds.account_active_id.is_none()
                && matches!(
                    self.current_auth().as_ref(),
                    AuthState::Authenticated | AuthState::Checking
                ))
        {
            self.catalog.feeds.account_error =
                Some("Your Xbox profile is loading. Try again shortly.".into());
            self.catalog.feeds.profile_refresh_requested = true;
            return;
        }
        self.catalog.feeds.account_error = None;
        self.catalog.feeds.account_adding = true;
        self.account.accounts.pending_ready = false;
        // Each Add account drops an abandoned attempt's credentials. Its sign-in resumes an
        // unexpired saved prompt, so a code the player approved before the phone ended the
        // client still completes.
        let _ = self.account_store().discard_pending();
        self.start_sign_in();
    }

    pub(super) fn switch_account(&mut self, index: usize) {
        if self.over_world()
            || self.is_connecting()
            || self.catalog.feeds.account_adding
            || self.account.accounts.work.is_some()
            || self.account.accounts.operation.is_some()
        {
            return;
        }
        let Some(account) = self.catalog.feeds.accounts.get(index) else {
            return;
        };
        if self.catalog.feeds.account_active_id.as_deref() == Some(&account.id) {
            self.nav.dialog = None;
            return;
        }
        if self.account.accounts.remember.is_some() {
            self.catalog.feeds.account_error =
                Some("Your Xbox profile is loading. Try again shortly.".into());
            return;
        }
        self.account.sign_in_cancelled = false;
        self.account.accounts.operation = Some(Operation::Switch(account.id.clone()));
        self.play.retry_target = None;
        self.nav.focused = 0;
    }

    /// Forgets the ownership account, or reports why it stays; a running check holds its lock.
    pub(super) fn remove_license_account(&mut self) {
        let removed = launcher::ownership::forget_license(
            &self.layout.license_cache(),
            &self.layout.ownership_pass_file(),
        );
        self.catalog.feeds.account_error = match removed {
            Ok(()) => None,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Some("Cinnabar is checking ownership with this account. Try again shortly.".into())
            }
            Err(error) => {
                bevy::log::warn!(kind = ?error.kind(), "ownership account not removed");
                Some("Could not remove the ownership account.".into())
            }
        };
        self.catalog.feeds.license_account = self.layout.license_cache().is_file();
        self.nav.dialog = Some(MenuDialog::Accounts);
        self.nav.focused = 0;
    }

    pub(super) fn dismiss_accounts(&mut self) {
        if self.nav.dialog == Some(MenuDialog::Accounts) && self.catalog.feeds.account_adding {
            self.cancel_add_account();
        }
        self.nav.dialog = None;
        if self.sign_in_focus().is_some() {
            self.focus_sign_in_prompt();
        }
    }

    pub(super) fn cancel_add_account(&mut self) {
        self.stop_sign_in();
        self.account.accounts.operation = Some(Operation::Restore);
    }

    pub fn poll_accounts(&mut self) {
        if self.external.is_some() {
            return;
        }
        if let Some(receiver) = &self.account.accounts.work {
            match receiver.try_recv() {
                Ok((success, signed_out)) => {
                    self.account.accounts.work = None;
                    self.finish_account_operation(success, signed_out);
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.account.accounts.work = None;
                    self.finish_account_operation(false, false);
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
            return;
        }
        if let Some(receiver) = &self.account.accounts.remember {
            let result = receiver.try_recv();
            if !matches!(result, Err(crossbeam_channel::TryRecvError::Empty)) {
                let success = result.unwrap_or(false);
                self.account.accounts.remember = None;
                if !success {
                    self.account.accounts.remembered = None;
                    self.account.accounts.remember_retry =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
                } else {
                    self.reload_accounts();
                }
            }
        }
        if self.account.accounts.operation.is_some() {
            return;
        }
        if self.catalog.feeds.account_adding {
            match self.account.auth_process.as_ref().map(|p| p.state()) {
                Some(AuthState::Authenticated) if !self.account.accounts.pending_ready => {
                    self.account.accounts.pending_ready = true;
                    self.catalog.feeds.profile = Default::default();
                    self.account.control_auth = None;
                }
                None if !matches!(self.current_auth().as_ref(), AuthState::Failed(_)) => {
                    self.catalog.feeds.account_error =
                        Some("Sign-in did not complete. Try again.".into());
                    self.account.accounts.operation = Some(Operation::Restore);
                }
                _ => {}
            }
        }
        let profile = &self.catalog.feeds.profile;
        if self.catalog.feeds.account_adding
            && self.account.accounts.pending_ready
            && profile.unavailable
        {
            self.catalog.feeds.account_error = Some("Xbox profile unavailable. Retrying…".into());
        }
        if !profile.loaded || profile.xuid.is_empty() || profile.gamertag.is_empty() {
            return;
        }
        let identity = (
            profile.xuid.clone(),
            (!profile.picture_path.is_empty()).then(|| profile.picture_path.clone()),
        );
        if self.catalog.feeds.account_adding {
            if self.account.accounts.pending_ready && self.account.accounts.operation.is_none() {
                self.account.accounts.operation = Some(Operation::Commit(AccountProfile {
                    id: profile.xuid.clone(),
                    gamertag: profile.gamertag.clone(),
                    picture_path: (!profile.picture_path.is_empty())
                        .then(|| profile.picture_path.clone()),
                }));
            }
        } else if self
            .account
            .accounts
            .remember_retry
            .is_none_or(|retry| std::time::Instant::now() >= retry)
            && self.account.accounts.remember.is_none()
            && self.account.accounts.remembered.as_ref() != Some(&identity)
            && let Some(receiver) = remember(self.account_store(), profile.clone())
        {
            self.account.accounts.remembered = Some(identity);
            self.account.accounts.remember = Some(receiver);
        }
    }

    /// Runs only after the core releases its active credential cache.
    pub(super) fn account_operation_job(&mut self) -> impl FnOnce() + Send + 'static {
        let operation = self
            .account
            .accounts
            .operation
            .take()
            .expect("queued account operation");
        let store = self.account_store();
        let (job, receiver) = operation_job(store, operation);
        self.account.accounts.work = Some(receiver);
        job
    }

    fn finish_account_operation(&mut self, success: bool, signed_out: bool) {
        if !success {
            self.catalog.feeds.account_error = Some("Could not switch accounts. Try again.".into());
        }
        self.catalog.feeds.account_adding = false;
        self.account.accounts.pending_ready = false;
        self.account.accounts.remembered = None;
        self.catalog.feeds.profile = Default::default();
        self.catalog.feeds.home = Default::default();
        self.catalog.feeds.inbox_state = Default::default();
        self.catalog.feeds.selected_realm = None;
        self.catalog.feeds.details.clear();
        self.catalog.realms.replace(Vec::new());
        self.catalog.friends.replace(Vec::new());
        self.catalog.social = Default::default();
        self.catalog.catalog_started = false;
        self.account.control_auth = None;
        self.reload_accounts();
        if !signed_out {
            if self.layout.auth_cache().is_file() {
                let cancelled = self.account.sign_in_cancelled;
                self.start_cached_sign_in();
                if cancelled {
                    self.account.sign_in_cancelled = true;
                }
            } else if self.account.sign_in_requested {
                self.start_sign_in();
            } else {
                self.account.auth_process = None;
                self.account.auth_restart_requested = false;
            }
        }
        if self.nav.dialog.is_some() {
            self.nav.dialog = Some(MenuDialog::Accounts);
        }
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        launcher::menu::auth::AuthState,
        launcher::menu::{MenuAction, MenuDialog},
    };

    #[test]
    fn presentation_accounts_never_sign_in_or_queue_store_changes() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        menu.catalog.feeds.account_adding = true;
        assert!(!menu.set_presentation_accounts(true));
        menu.catalog.feeds.account_adding = false;
        let cache = menu.layout.auth_cache();
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, b"{}").unwrap();
        assert!(
            !menu.set_presentation_accounts(true),
            "a signed-in install is refused"
        );
        std::fs::remove_file(&cache).unwrap();
        menu.account.auth_restart_requested = true;
        assert!(
            !menu.set_presentation_accounts(true),
            "a queued sign-in is refused"
        );
        menu.account.auth_restart_requested = false;
        assert!(menu.set_presentation_accounts(true));
        assert_eq!(menu.view().auth_state, AuthState::Authenticated);
        menu.activate(MenuAction::OpenAccounts);
        assert_eq!(menu.nav.dialog, Some(MenuDialog::Accounts));
        assert_eq!(
            menu.catalog.feeds.accounts.len(),
            PRESENTATION_ACCOUNTS.len()
        );
        menu.activate(MenuAction::AddAccount);
        menu.activate(MenuAction::StartSignIn);
        menu.activate(MenuAction::SignOut);
        menu.activate(MenuAction::CancelSignIn);
        assert!(menu.account.auth_process.is_none());
        assert!(menu.account.accounts.operation.is_none());
        assert!(!menu.catalog.feeds.account_adding && !menu.account.sign_out_requested);
        menu.activate(MenuAction::SwitchAccount(2));
        assert!(menu.account.accounts.operation.is_none());
        menu.activate(MenuAction::OpenAccounts);
        assert_eq!(
            menu.catalog.feeds.account_active_id.as_deref(),
            Some(PRESENTATION_ACCOUNTS[2].0)
        );
        let view = menu.view();
        assert_eq!(view.display_name, PRESENTATION_ACCOUNTS[2].1);
        assert!(view.feeds.profile.loaded);
        assert_eq!(view.feeds.profile.gamertag, PRESENTATION_ACCOUNTS[2].1);
        assert!(
            menu.catalog.feeds.profile.gamertag.is_empty(),
            "the live profile is untouched"
        );
        menu.activate(MenuAction::Navigate(launcher::menu::MenuScreen::Profile));
        assert!(menu.focus_actions().contains(&MenuAction::SelectProfileTab(
            launcher::menu::ProfileTab::Stats
        )));
        menu.set_presentation_accounts(false);
        assert_eq!(menu.view().display_name, "First");
        assert_ne!(menu.view().auth_state, AuthState::Authenticated);
        assert!(menu.catalog.feeds.accounts.iter().all(|account| {
            PRESENTATION_ACCOUNTS
                .iter()
                .all(|(id, _)| account.id != *id)
        }));
    }

    #[test]
    fn account_picker_queues_switch_without_replacing_live_credentials() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        menu.catalog.feeds.accounts = vec![AccountProfile {
            id: "42".into(),
            gamertag: "Second".into(),
            picture_path: None,
        }];
        menu.catalog.feeds.account_active_id = Some("41".into());
        menu.nav.dialog = Some(MenuDialog::Accounts);
        menu.activate(MenuAction::SwitchAccount(0));
        assert!(
            matches!(&menu.account.accounts.operation, Some(Operation::Switch(id)) if id == "42")
        );
        assert_eq!(menu.catalog.feeds.account_active_id.as_deref(), Some("41"));
        assert!(menu.focus_actions().contains(&MenuAction::AddAccount));
    }

    #[test]
    fn dismissing_an_add_account_flow_restores_instead_of_signing_out() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        menu.catalog.feeds.account_active_id = Some("41".into());
        menu.catalog.feeds.account_adding = true;
        menu.nav.dialog = Some(MenuDialog::Accounts);
        menu.go_back();
        assert!(menu.nav.dialog.is_none());
        assert!(matches!(
            menu.account.accounts.operation,
            Some(Operation::Restore)
        ));
        assert!(!menu.account.sign_out_requested);
        assert_eq!(menu.catalog.feeds.account_active_id.as_deref(), Some("41"));
    }

    #[test]
    fn back_cancels_add_account_without_restarting_a_signed_out_flow() {
        let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
        menu.catalog.feeds.account_adding = true;
        menu.nav.dialog = Some(MenuDialog::Accounts);
        menu.apply_control_auth(AuthState::AwaitingCode {
            uri: "https://example.invalid".into(),
            code: "TEST-CODE".into(),
        });
        menu.go_back();
        assert!(menu.nav.dialog.is_none());
        menu.account_operation_job()();
        menu.poll_accounts();
        assert!(!menu.account.sign_in_requested);
        assert!(menu.account.sign_in_cancelled);
        assert_eq!(menu.current_auth().as_ref(), &AuthState::SignedOut);
        assert!(menu.account.auth_process.is_none());
    }

    #[test]
    fn joining_waits_until_the_selected_accounts_credentials_are_active() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        menu.account.accounts.operation = Some(Operation::Switch("2".into()));
        menu.request_connect("example.invalid".into());
        assert!(menu.play.intents.join.is_none());
        assert!(!menu.is_connecting());
        menu.account.accounts.operation = None;
        menu.request_connect("example.invalid".into());
        assert!(menu.play.intents.join.is_some());
    }

    #[test]
    fn changing_accounts_drops_inbox_actions_and_read_state_from_the_previous_account() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        let item = launcher::menu::view::InboxItem {
            instance_id: "shared-message".into(),
            category: "News".into(),
            unread: true,
            ..Default::default()
        };
        menu.catalog.feeds.home.inbox = vec![item.clone()];
        menu.catalog
            .feeds
            .activate_inbox(launcher::menu::inbox::Action::Delete(0));
        menu.catalog
            .feeds
            .activate_inbox(launcher::menu::inbox::Action::ConfirmDelete);
        assert!(!menu.catalog.feeds.inbox_state.pending.is_empty());
        menu.finish_account_operation(true, true);
        menu.catalog.feeds.home.inbox = vec![item];
        menu.catalog
            .feeds
            .inbox_state
            .reconcile(&mut menu.catalog.feeds.home);
        assert_eq!(menu.catalog.feeds.home.inbox.len(), 1);
        assert!(menu.catalog.feeds.home.inbox[0].unread);
        assert!(menu.catalog.feeds.inbox_state.pending.is_empty());
    }

    #[test]
    fn account_management_cannot_change_the_account_owning_a_live_world() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        menu.set_visible(false);
        menu.open_pause();
        menu.catalog.feeds.accounts = vec![AccountProfile {
            id: "42".into(),
            gamertag: "Second".into(),
            picture_path: None,
        }];
        menu.open_accounts();
        menu.add_account();
        menu.switch_account(0);
        assert!(menu.nav.dialog.is_none());
        assert!(!menu.catalog.feeds.account_adding);
        assert!(menu.account.accounts.operation.is_none());
    }

    #[test]
    fn switching_accounts_validates_cached_credentials_without_opening_sign_in_prompt() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        let store = AccountStore::new(menu.layout.auth_cache());
        launcher::test_support::write_auth_cache(
            &menu.layout.auth_cache(),
            r#"{"refresh_token":"second-refresh"}"#,
        );
        assert_eq!(store.remember_current("2", "Second", None).unwrap().id, "2");

        menu.open_accounts();
        assert_eq!(menu.nav.dialog, Some(MenuDialog::Accounts));
        menu.finish_account_operation(true, false);
        assert!(!menu.account.sign_in_requested);
        assert!(!menu.view().sign_in_prompt_open());
    }

    #[test]
    fn add_account_waits_while_checking_unsaved_active_cache() {
        let mut menu = MenuRuntime::new(true, 2, "First".into());
        let dir = menu.layout.auth_cache().parent().unwrap().to_owned();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(menu.layout.auth_cache(), r#"{"token":"first"}"#).unwrap();
        menu.apply_control_auth(AuthState::Checking);
        assert_eq!(menu.catalog.feeds.account_active_id, None);

        menu.add_account();
        assert!(!menu.catalog.feeds.account_adding);
        assert!(menu.catalog.feeds.account_error.is_some());
        assert!(menu.catalog.feeds.profile_refresh_requested);
    }
}
