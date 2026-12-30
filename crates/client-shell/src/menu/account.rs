use launcher::menu::auth::select_auth;
use launcher::menu::social::FeedStatus;
use launcher::menu::view::MenuProfile;
use launcher::menu::{MenuAction, MenuDialog, MenuScreen};
use {super::*, launcher::install_layout::InstallLayout, launcher::menu::auth::AuthState};

/// Longest a join waits for the saved account's check before going ahead signed out.
const JOIN_SIGN_IN_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

pub(super) fn validated_auth_cache(
    layout: &InstallLayout,
    state: Option<&AuthState>,
) -> Option<PathBuf> {
    matches!(state, Some(AuthState::Authenticated)).then(|| layout.auth_cache())
}

/// Coarse account state for automation; it never carries an identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInStatus {
    SignedIn,
    Checking,
    SignedOut,
}

impl SignInStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignedIn => "signed_in",
            Self::Checking => "checking",
            Self::SignedOut => "signed_out",
        }
    }
}

/// Where a queued join stands relative to the saved account's check.
pub(super) enum JoinSignIn {
    Waiting,
    /// The check settled, or none was pending; the join's account is final.
    Settled,
    /// The wait expired: the join goes ahead signed out while the check keeps running.
    Expired,
}

/// Sign-in, the account worker and the accounts it manages.
#[derive(Debug)]
pub(super) struct MenuAccount {
    pub(super) display_name: String,
    pub(super) auth_process: Option<AuthSupervisor>,
    pub(super) auth_attempted: bool,
    pub(super) auth_restart_requested: bool,
    /// The account core a held join may still use; `None` when it cannot start for the join.
    pub(super) account_core: Option<launcher_core::AccountCore>,
    /// Sign-in state reported by the core's account control, when bound.
    pub(super) control_auth: Option<AuthState>,
    pub(super) website_link: super::website_link::WebsiteLink,
    /// The bound core's account, renewed every service pass so a retired core's never lingers.
    pub(super) control_xuid: Option<String>,
    /// Tracks the current browser handoff and suppresses repeated automatic opens.
    pub(super) sign_in_browser: sign_in_browser::SignInBrowser,
    /// Interactive prompts take focus; cached validation keeps the home status label.
    pub(super) sign_in_requested: bool,
    /// Cancellation stays dismissed until the player explicitly starts sign-in again.
    pub(super) sign_in_cancelled: bool,
    /// A helper-start failure stays owned by its interactive prompt; only Failed is stored.
    pub(super) sign_in_failure: Option<AuthState>,
    #[cfg(feature = "developer-control")]
    pub(super) sign_in_fixture: Option<developer_control::protocol::SignInFixtureState>,
    /// Developer recordings present placeholder accounts without signing in.
    pub(super) presentation_accounts: bool,
    pub(super) sign_out_requested: bool,
    pub(super) accounts: accounts::Manager,
}

impl MenuRuntime {
    fn start_catalog(&mut self) {
        if self.catalog.catalog_started || !self.nav.visible || self.is_connecting() {
            return;
        }
        if self.account.auth_attempted && self.account.auth_process.is_none() {
            return;
        }
        if matches!(
            self.account
                .auth_process
                .as_ref()
                .map(AuthSupervisor::state),
            Some(
                AuthState::Checking
                    | AuthState::AwaitingCode { .. }
                    | AuthState::AwaitingXboxSignup { .. }
            )
        ) || matches!(
            self.account
                .auth_process
                .as_ref()
                .map(AuthSupervisor::state),
            Some(AuthState::Failed(_) | AuthState::SignedOut)
        ) {
            return;
        }
        self.catalog.catalog_started = true;
        if let Err(message) = self.catalog.catalog.start(&self.layout) {
            self.catalog.catalog_message = Some(message);
            self.catalog.social.settle_without_core(FeedStatus::Failed);
        }
    }

    /// `core_feeds`: a launcher core serves the lists, so the one-shot catalog
    /// process (which would overwrite them with other join addresses) stays off.
    pub fn poll_catalog(&mut self, core_feeds: bool) {
        if self.external.is_some() {
            return;
        }
        self.poll_sign_in();
        self.cancel_join_fallback_prompt();
        // Cached validation also runs when a signed-out account core is already
        // attached, as happens before opening the menu in a direct session.
        if self.nav.visible && !self.is_connecting() && self.cached_sign_in_due() {
            self.start_cached_sign_in();
        }
        self.update_sign_in_browser(false);
        self.poll_catalog_art();
        if core_feeds {
            self.stop_catalog();
            return;
        }
        if self.nav.screen == MenuScreen::Profile && !self.catalog.feeds.profile.loaded {
            self.catalog.feeds.profile = MenuProfile::unavailable();
            launcher_host::launcher_account::profile_worker::log_unavailable("worker_unavailable");
        }
        self.start_catalog();
        match self.catalog.catalog.poll() {
            Ok(Some(catalog)) => self.apply_catalog(catalog),
            Ok(None) => {}
            Err(message) => {
                self.catalog.catalog_message = Some(message);
                self.catalog.social.settle_without_core(FeedStatus::Failed);
            }
        }
    }

    pub(super) fn stop_catalog(&mut self) {
        self.catalog.catalog.stop();
    }

    fn apply_catalog(&mut self, catalog: CatalogFile) {
        let featured = self.catalog_cards(catalog.featured);
        self.catalog.featured.replace(featured);
        self.catalog.realms.replace(catalog.realms);
        // Each error starts with the service that failed; that service's list is empty, not current.
        let friends_failed = catalog
            .errors
            .iter()
            .any(|error| error.starts_with("Friends:"));
        self.catalog.social.settle_without_core(if friends_failed {
            FeedStatus::Failed
        } else {
            FeedStatus::Ready
        });
        if !friends_failed {
            self.catalog
                .friends
                .replace(catalog.friends.into_iter().map(Into::into).collect());
        }
        // Service errors may contain URLs, response bodies, or account material.
        // Keep successful sections, but expose only controlled recovery copy.
        self.catalog.catalog_message =
            (!catalog.errors.is_empty()).then(|| "Social: Refresh to try again.".to_owned());
    }

    /// The token cache the current sign-in writes: the pending one while adding an account.
    fn sign_in_cache(&self) -> PathBuf {
        if self.catalog.feeds.account_adding {
            launcher::accounts::AccountStore::new(self.layout.auth_cache()).pending_cache()
        } else {
            self.layout.auth_cache()
        }
    }

    /// Validates the saved account in the background, without taking focus for a prompt.
    pub(super) fn start_cached_sign_in(&mut self) {
        self.begin_sign_in(false);
    }

    /// Checks the saved account again after the account core reported that its sign-in ended; one
    /// Microsoft still refuses then prompts the player.
    pub(super) fn recheck_saved_sign_in(&mut self) {
        self.account.auth_process = None;
        self.account.auth_restart_requested = false; // It waited on the helper dropped above.
        self.account.auth_attempted = false;
    }

    /// The saved account's background check is running, as opposed to an interactive prompt.
    fn cached_sign_in_checking(&self) -> bool {
        !self.account.sign_in_requested
            && !self.catalog.feeds.account_adding
            && !self.account.auth_restart_requested
            && matches!(
                self.account
                    .auth_process
                    .as_ref()
                    .map(AuthSupervisor::state),
                Some(AuthState::Checking)
            )
    }

    /// A new join waits on the saved account's check instead of cancelling it, starting the
    /// check if the menu has not yet; interactive sign-in is abandoned as before.
    pub(super) fn hold_join_for_sign_in(&mut self) {
        if self.cached_sign_in_due() {
            self.start_cached_sign_in();
        }
        if self.cached_sign_in_checking() {
            self.play.intents.join_sign_in_deadline =
                Some(std::time::Instant::now() + JOIN_SIGN_IN_WAIT);
            self.play.intents.join_sign_in_check = true;
        } else {
            self.stop_sign_in();
        }
    }

    /// Gives a held join the account its check settled on, once the check settles and the account
    /// core serves that account, or the wait expires.
    pub(super) fn settle_join_sign_in(&mut self, now: std::time::Instant) -> JoinSignIn {
        let Some(deadline) = self.play.intents.join_sign_in_deadline else {
            return JoinSignIn::Settled;
        };
        let checking = self.cached_sign_in_checking();
        if checking && now < deadline {
            return JoinSignIn::Waiting;
        }
        let auth_cache = self.launcher_auth_cache();
        if !checking && auth_cache.is_none() {
            // A check that failed or fell back to a prompt is abandoned, as for any join.
            self.stop_sign_in();
        }
        let core_ready = self
            .account
            .account_core
            .is_none_or(|core| core.ready_for(auth_cache.is_some()));
        if !checking && !core_ready && now < deadline {
            return JoinSignIn::Waiting;
        }
        self.play.intents.join_sign_in_deadline = None;
        if let Some(join) = self.play.intents.join.as_mut() {
            join.auth_cache = auth_cache;
        }
        if checking {
            bevy::log::warn!("sign-in check still running; joining signed out");
            JoinSignIn::Expired
        } else {
            JoinSignIn::Settled
        }
    }

    /// Cancels a fallback prompt from a check serving a join before any browser opens for it.
    fn cancel_join_fallback_prompt(&mut self) {
        if !self.play.intents.join_sign_in_check {
            return;
        }
        match self
            .account
            .auth_process
            .as_ref()
            .map(AuthSupervisor::state)
        {
            Some(AuthState::Checking) => return,
            Some(state) if state.awaiting_browser() => self.stop_sign_in(),
            _ => {}
        }
        self.play.intents.join_sign_in_check = false;
    }

    /// A join is under way beyond waiting for the saved account, so the account core stays put.
    pub(super) fn joining_past_sign_in(&self) -> bool {
        self.is_connecting() && self.play.intents.join_sign_in_deadline.is_none()
    }

    /// Whether joins currently use the saved account, are waiting on its check, or go signed out.
    pub fn sign_in_status(&self) -> SignInStatus {
        if self.external.is_some() {
            return match self.current_auth().as_ref() {
                AuthState::Authenticated => SignInStatus::SignedIn,
                AuthState::Checking
                | AuthState::AwaitingCode { .. }
                | AuthState::AwaitingXboxSignup { .. } => SignInStatus::Checking,
                _ => SignInStatus::SignedOut,
            };
        }
        if self.launcher_auth_cache().is_some() {
            SignInStatus::SignedIn
        } else if self.account.auth_restart_requested
            || self.sign_in_in_flight()
            || self.cached_sign_in_due()
        {
            SignInStatus::Checking
        } else {
            SignInStatus::SignedOut
        }
    }

    pub(super) fn start_sign_in(&mut self) {
        self.begin_sign_in(true);
    }

    /// Starts or restarts `bedrock-core` for authentication; only interactive requests focus and
    /// open the browser sign-in prompt while checking credentials.
    fn begin_sign_in(&mut self, interactive: bool) {
        if self.external.is_some() {
            if interactive {
                self.external_action(launcher::menu::MenuAction::StartSignIn);
            }
            return;
        }
        self.account.sign_in_failure = None;
        self.account.sign_in_requested = interactive;
        self.account.sign_in_cancelled = false;
        if interactive {
            self.focus_sign_in_prompt();
        }
        self.account.auth_attempted = true;
        self.stop_catalog();
        self.catalog.catalog_started = false;
        self.catalog.catalog_message = None;
        if let Some(process) = self.account.auth_process.as_mut()
            && !process.cleanup_complete()
        {
            process.request_cancel();
            self.account.auth_restart_requested = true;
            return;
        }
        self.account.auth_process = None;
        self.account.auth_restart_requested = false;
        self.account.control_auth = None;
        self.spawn_sign_in();
    }

    fn spawn_sign_in(&mut self) {
        let Some(executable) = core_executable(&self.layout) else {
            self.account.auth_process = None;
            let failure = "Sign-in is unavailable. Try again.";
            self.account.sign_in_failure = Some(AuthState::Failed(failure.into()));
            self.message = Some(failure.into());
            return;
        };
        let cache = self.sign_in_cache();
        // The helper resumes an unexpired prompt saved before the system ended the client, as
        // phones do to an app left for the browser. The player already took that code there.
        if let Some(code) =
            launcher::pending_sign_in::awaiting(&cache, std::time::SystemTime::now())
        {
            self.account.sign_in_browser.skip_automatic_open(&code);
        }
        match AuthSupervisor::spawn(&executable, &cache) {
            Ok(process) => self.account.auth_process = Some(process),
            Err(error) => {
                self.account.auth_process = None;
                bevy::log::warn!(%error, "sign-in could not start");
                let failure = "Sign-in could not start. Try again.";
                self.account.sign_in_failure = Some(AuthState::Failed(failure.into()));
                self.message = Some(failure.into());
            }
        }
    }

    /// Uses the same auth precedence as presentation, including launcher-core codes.
    pub(super) fn update_sign_in_browser(&mut self, explicit: bool) {
        if self.external.is_some() {
            return;
        }
        #[cfg(feature = "developer-control")]
        if self.fixture_active() {
            return;
        }
        self.account.sign_in_browser.poll();
        if self.account.auth_restart_requested
            || self.account.sign_in_cancelled
            || self.owned_sign_in_failure().is_some()
        {
            return;
        }
        let state = select_auth(
            self.account
                .auth_process
                .as_ref()
                .map(AuthSupervisor::state),
            self.account.control_auth.as_ref(),
        );
        if state.awaiting_browser() {
            #[cfg(not(test))]
            self.account.sign_in_browser.open(
                state,
                explicit,
                launcher_host::desktop::open_sign_in_link,
            );
            #[cfg(test)]
            self.account.sign_in_browser.open(state, explicit, |_| true);
        }
    }

    /// The active auth prompt, with a pending helper ahead of the launcher core.
    pub(super) fn current_auth(&self) -> std::borrow::Cow<'_, AuthState> {
        #[cfg(feature = "developer-control")]
        if let Some(state) = self.account.sign_in_fixture {
            return std::borrow::Cow::Owned(if self.nav.dialog == Some(MenuDialog::Accounts) {
                super::sign_in_fixture::auth_state(state)
            } else {
                AuthState::SignedOut
            });
        }
        if self.account.auth_restart_requested {
            return std::borrow::Cow::Borrowed(&AuthState::Checking);
        }
        if let Some(state) = self.owned_sign_in_failure() {
            return std::borrow::Cow::Borrowed(state);
        }
        let state = select_auth(
            self.account
                .auth_process
                .as_ref()
                .map(AuthSupervisor::state),
            self.account.control_auth.as_ref(),
        );
        std::borrow::Cow::Borrowed(
            if self.account.sign_in_cancelled && !matches!(state, AuthState::Authenticated) {
                &AuthState::SignedOut
            } else {
                state
            },
        )
    }

    /// Interactive failures own presentation; background cache checks leave core status visible.
    fn owned_sign_in_failure(&self) -> Option<&AuthState> {
        self.account
            .sign_in_failure
            .as_ref()
            .filter(|_| self.account.sign_in_requested || self.catalog.feeds.account_adding)
    }

    /// New core prompts start at the primary action; repeated status keeps the selection.
    pub(super) fn apply_control_auth(&mut self, state: AuthState) {
        if self.account.sign_in_cancelled || self.owned_sign_in_failure().is_some() {
            self.account.control_auth = Some(state);
            return;
        }
        let next = select_auth(
            self.account
                .auth_process
                .as_ref()
                .map(AuthSupervisor::state),
            Some(&state),
        );
        let ready = next.awaiting_browser();
        let finished = !self.account.auth_restart_requested
            && matches!(next, AuthState::Authenticated | AuthState::SignedOut);
        let prompt = ready
            || ((self.account.sign_in_requested || self.catalog.feeds.account_adding)
                && matches!(next, AuthState::Checking | AuthState::Failed(_)))
            || (self.catalog.feeds.account_adding && matches!(next, AuthState::Authenticated));
        let reset =
            !self.account.auth_restart_requested && self.current_auth().as_ref() != next && prompt;
        self.account.control_auth = Some(state);
        if ready {
            self.account.sign_in_requested = true;
        } else if finished {
            self.account.sign_in_requested = false;
        }
        if reset {
            self.focus_sign_in_prompt();
        }
    }

    /// A new prompt releases input held by the route underneath it.
    pub(super) fn focus_sign_in_prompt(&mut self) {
        if !self.sign_in_prompt_layer_available() {
            return;
        }
        self.nav.focused = 0;
        self.text.field = None;
        self.nav.hovered = None;
        self.nav.pressed = None;
        self.nav.pointer_down = false;
        self.preferences.settings.key_remap = None;
        self.clear_settings_slider_selection();
    }

    /// Progress and existing dialogs keep their input until the sign-in prompt is visible.
    pub(super) fn sign_in_prompt_layer_available(&self) -> bool {
        !self.is_connecting()
            && matches!(self.nav.dialog, None | Some(MenuDialog::Accounts))
            && (self.nav.dialog.is_some()
                || (self.play.disconnect_message.is_none()
                    && !self.worlds.local_ui.progress_open()))
    }

    /// Focus follows the sign-in prompt before any controls underneath it.
    pub(super) fn sign_in_focus(&self) -> Option<Vec<MenuAction>> {
        if !self.sign_in_prompt_layer_available() {
            return None;
        }
        let auth = self.current_auth();
        if !self.account.sign_in_requested
            && !self.catalog.feeds.account_adding
            && !auth.as_ref().awaiting_browser()
        {
            return None;
        }
        Some(match auth.as_ref() {
            AuthState::Checking => vec![MenuAction::CancelSignIn],
            AuthState::Authenticated if self.catalog.feeds.account_adding => {
                vec![MenuAction::CancelSignIn]
            }
            AuthState::AwaitingCode { .. } | AuthState::AwaitingXboxSignup { .. } => {
                vec![MenuAction::OpenSignInLink, MenuAction::CancelSignIn]
            }
            AuthState::Failed(_) => vec![MenuAction::StartSignIn, MenuAction::CancelSignIn],
            _ => return None,
        })
    }

    fn poll_sign_in(&mut self) {
        let Some(process) = self.account.auth_process.as_mut() else {
            return;
        };
        let was_authenticated = matches!(process.state(), AuthState::Authenticated);
        let before = std::mem::discriminant(process.state());
        process.poll();
        if self.account.sign_in_cancelled && process.state().awaiting_browser() {
            process.cancel_prompt();
        }
        if !self.account.auth_restart_requested {
            match process.state() {
                AuthState::AwaitingCode { .. } | AuthState::AwaitingXboxSignup { .. } => {
                    self.account.sign_in_requested = true
                }
                AuthState::Authenticated | AuthState::SignedOut => {
                    self.account.sign_in_requested = false
                }
                _ => {}
            }
        }
        let reset_focus = !self.account.auth_restart_requested
            && (self.account.sign_in_requested || self.catalog.feeds.account_adding)
            && before != std::mem::discriminant(process.state())
            && (process.state().awaiting_browser()
                || matches!(process.state(), AuthState::Checking | AuthState::Failed(_))
                || (self.catalog.feeds.account_adding
                    && matches!(process.state(), AuthState::Authenticated)));
        // A helper started before a queued account operation would sign in to the pending cache
        // that the operation discards; the operation's completion starts this sign-in instead.
        if process.cleanup_complete()
            && self.account.auth_restart_requested
            && self.account.accounts.operation.is_none()
            && self.account.accounts.work.is_none()
        {
            self.account.auth_process = None;
            self.account.auth_restart_requested = false;
            self.spawn_sign_in();
            return;
        }
        if !was_authenticated && matches!(process.state(), AuthState::Authenticated) {
            self.catalog.catalog_started = false;
            self.catalog.catalog_message =
                Some("Signed in. Loading account destinations…".to_owned());
        }
        if reset_focus {
            self.focus_sign_in_prompt();
        }
    }

    pub(super) fn stop_sign_in(&mut self) {
        if self.external.is_some() {
            self.external_action(launcher::menu::MenuAction::CancelSignIn);
            return;
        }
        self.account.sign_in_failure = None;
        self.account.sign_in_requested = false;
        self.account.sign_in_cancelled = true;
        // Cancellation is sticky. Only the explicit StartSignIn action may
        // create another helper after this point.
        if matches!(
            self.account.control_auth,
            Some(
                AuthState::Checking
                    | AuthState::AwaitingCode { .. }
                    | AuthState::AwaitingXboxSignup { .. }
                    | AuthState::Failed(_)
            )
        ) {
            self.account.control_auth = None;
        }
        self.account.auth_attempted = true;
        self.account.auth_restart_requested = false;
        if let Some(mut process) = self.account.auth_process.take() {
            process.cancel_prompt();
            self.account.auth_process = Some(process);
        }
    }

    /// Whether the saved account's check is still to start.
    fn cached_sign_in_due(&self) -> bool {
        self.should_auto_start_sign_in(|| auth_cache_path(&self.layout).is_some())
    }

    /// `cache_exists` reads the disk, so it is asked only while no sign-in was attempted.
    fn should_auto_start_sign_in(&self, cache_exists: impl FnOnce() -> bool) -> bool {
        !self.account.auth_attempted && self.account.auth_process.is_none() && cache_exists()
    }
}

#[cfg(all(test, unix))]
mod profile_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod auth_tests;
#[cfg(all(test, unix))]
mod resume_tests;
