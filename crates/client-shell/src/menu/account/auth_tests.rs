use super::tests::remove_fixture;
use launcher::menu::auth::AuthState;
use launcher::menu::view::{MenuFriendCard, MenuProfile, MenuRealmCard};
use launcher_host::account_control::{AccountControl, AccountEvent};
use launcher_host::auth::test_support::{cancellation_requested, event_child_holding, supervisor};
use launcher_host::local_worlds::Host;

/// The account feeds of a core that has reported only some of them.
#[derive(Default)]
struct StartingCore {
    status: Option<AuthState>,
    xuid: Option<String>,
    profile: Option<MenuProfile>,
}

impl StartingCore {
    fn signed_in(xuid: Option<&str>) -> Self {
        Self {
            status: Some(AuthState::Authenticated),
            xuid: xuid.map(str::to_owned),
            profile: None,
        }
    }

    fn with_failed_profile(self) -> Self {
        Self {
            profile: Some(MenuProfile::unavailable()),
            ..self
        }
    }
}

impl AccountControl for StartingCore {
    fn account_status(&mut self) -> Option<AuthState> {
        self.status.clone()
    }
    fn account_xuid(&mut self) -> Option<String> {
        self.xuid.clone()
    }
    fn profile(&mut self) -> Option<MenuProfile> {
        self.profile.take()
    }
    fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
        None
    }
    fn friends(&mut self) -> Option<Vec<MenuFriendCard>> {
        None
    }
    fn sign_out(&mut self) -> bool {
        false
    }
    fn poll_event(&mut self) -> Option<AccountEvent> {
        None
    }
}

const HOST: &str = "2535400000000001";

/// A local world start waits until the account is named, not until its friends, achievements and
/// screenshots load, and a core that has not named its account inherits nobody.
#[test]
fn the_local_world_host_is_known_before_the_profile_loads() {
    use crate::menu::MenuRuntime;
    let (child, directory) = event_child_holding(&[]);
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.account.auth_process = Some(supervisor(child, AuthState::Authenticated, true));
    for (named, host) in [
        (None, Host::Loading),
        (Some(HOST), Host::Xuid(HOST.into())),
        (None, Host::Loading),
    ] {
        menu.sync_account_control(&mut StartingCore::signed_in(named));
        assert!(!menu.catalog.feeds.profile.loaded);
        assert_eq!(menu.local_world_host(), host);
    }
    drop(menu);
    remove_fixture(&directory);
}

/// Profiles fail until the core's services start, so a failure before the account's first status
/// says nothing about who hosts.
#[test]
fn a_failed_profile_settles_the_local_world_host_only_once_the_account_is_reported() {
    use crate::menu::MenuRuntime;
    let signed_in = StartingCore::signed_in;
    let unreported = || StartingCore::default().with_failed_profile();
    let host = Host::Xuid(HOST.into());
    for (order, steps) in [
        (
            "profile first",
            [
                (unreported(), Host::Loading),
                (signed_in(Some(HOST)), host.clone()),
            ],
        ),
        (
            "account first",
            [
                (signed_in(Some(HOST)), host.clone()),
                (signed_in(Some(HOST)).with_failed_profile(), host),
            ],
        ),
        (
            "profile first, unnamed account",
            [
                (unreported(), Host::Loading),
                (signed_in(None), Host::SignedOut),
            ],
        ),
        (
            "unnamed account first",
            [
                (signed_in(None), Host::Loading),
                (signed_in(None).with_failed_profile(), Host::SignedOut),
            ],
        ),
    ] {
        let (child, directory) = event_child_holding(&[]);
        let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
        menu.account.auth_process = Some(supervisor(child, AuthState::Authenticated, true));
        for (mut core, expected) in steps {
            menu.sync_account_control(&mut core);
            assert_eq!(menu.local_world_host(), expected, "{order}");
        }
        drop(menu);
        remove_fixture(&directory);
    }
}

/// Signing out must not leave the account as host, even while the core still reports it.
#[test]
fn signing_out_forgets_the_local_world_host() {
    use crate::menu::MenuRuntime;
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    let mut core = StartingCore::signed_in(Some(HOST));
    menu.sync_account_control(&mut core);
    assert_eq!(menu.local_world_host(), Host::Xuid(HOST.into()));
    menu.account.sign_out_requested = true;
    menu.sync_account_control(&mut core);
    assert_eq!(menu.local_world_host(), Host::SignedOut);
}

#[test]
fn retry_waits_for_helper_cleanup_with_a_preparing_prompt() {
    use {crate::menu::MenuRuntime, launcher::menu::MenuAction};
    let (child, directory) = event_child_holding(&[]);
    let supervisor = supervisor(child, AuthState::Failed("Try again.".into()), true);
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.account.auth_process = Some(supervisor);
    menu.account.sign_in_requested = true;
    menu.account.control_auth = Some(AuthState::Authenticated);
    menu.start_sign_in();
    assert!(menu.account.auth_restart_requested);
    assert_eq!(menu.view().auth_state, AuthState::Checking);
    assert_eq!(menu.view().focused_action, Some(MenuAction::CancelSignIn));
    drop(menu);
    remove_fixture(&directory);
}

/// A recheck drops the helper a queued restart waits on, so the restart must go with it.
#[test]
fn a_recheck_drops_a_queued_restart_and_starts_nothing_behind_a_hidden_menu() {
    use crate::menu::MenuRuntime;
    let (child, directory) = event_child_holding(&[]);
    let supervisor = supervisor(child, AuthState::Failed("Try again.".into()), true);
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.nav.visible = false;
    menu.account.auth_process = Some(supervisor);
    menu.start_sign_in();
    assert!(menu.account.auth_restart_requested);

    menu.recheck_saved_sign_in();
    menu.poll_catalog(true);
    assert!(!menu.account.auth_restart_requested);
    assert!(menu.account.auth_process.is_none());
    assert_eq!(menu.current_auth().as_ref(), &AuthState::SignedOut);
    drop(menu);
    remove_fixture(&directory);
}

#[test]
fn a_failed_prompt_survives_stale_core_status_until_explicit_cancel() {
    use {crate::menu::MenuRuntime, launcher::menu::MenuAction};
    let (child, directory) = event_child_holding(&[]);
    let supervisor = supervisor(
        child,
        AuthState::Failed("Your sign-in code expired. Try again.".into()),
        true,
    );
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.account.auth_process = Some(supervisor);
    menu.account.sign_in_requested = true;
    menu.account.control_auth = Some(AuthState::SignedOut);
    assert!(matches!(menu.view().auth_state, AuthState::Failed(_)));
    assert_eq!(menu.view().focused_action, Some(MenuAction::StartSignIn));
    menu.activate(MenuAction::CancelSignIn);
    assert_eq!(menu.view().auth_state, AuthState::SignedOut);
    drop(menu);
    remove_fixture(&directory);
}

#[test]
fn cancelled_completed_add_account_does_not_validate_a_missing_main_cache() {
    use {
        crate::menu::MenuRuntime,
        launcher::menu::{MenuAction, MenuDialog},
    };
    let (child, directory) = event_child_holding(&[]);
    let supervisor = supervisor(child, AuthState::Authenticated, true);
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.account.auth_process = Some(supervisor);
    menu.catalog.feeds.account_adding = true;
    menu.account.accounts.pending_ready = true;
    menu.nav.dialog = Some(MenuDialog::Accounts);
    menu.activate(MenuAction::CancelSignIn);
    menu.account_operation_job()();
    menu.poll_accounts();
    assert!(menu.account.auth_process.is_none());
    assert!(menu.launcher_auth_cache().is_none());
    assert_eq!(menu.current_auth().as_ref(), &AuthState::SignedOut);
    drop(menu);
    remove_fixture(&directory);
}

#[test]
fn cancelled_cache_validation_cannot_offer_another_device_code() {
    use crate::menu::MenuRuntime;
    let (child, directory) = event_child_holding(&[]);
    let supervisor = supervisor(
        child,
        AuthState::AwaitingCode {
            uri: "https://example.invalid".into(),
            code: "TEST-CODE".into(),
        },
        false,
    );
    let mut menu = MenuRuntime::new(true, 2, "Offline Player".into());
    menu.account.auth_process = Some(supervisor);
    menu.account.auth_attempted = true;
    menu.account.sign_in_cancelled = true;
    menu.poll_catalog(true);
    let supervisor = menu.account.auth_process.as_ref().unwrap();
    assert!(cancellation_requested(supervisor));
    assert_eq!(supervisor.state(), &AuthState::SignedOut);
    assert!(!menu.view().popup_open());
    drop(menu);
    remove_fixture(&directory);
}

#[test]
fn profile_sign_in_focus_outranks_stale_control_auth() {
    use {
        crate::menu::MenuRuntime,
        launcher::menu::{MenuAction, MenuScreen},
    };

    for state in [
        AuthState::Checking,
        AuthState::AwaitingCode {
            uri: "https://example.invalid/device".into(),
            code: "FIXTURE".into(),
        },
    ] {
        for control in [AuthState::SignedOut, AuthState::Authenticated] {
            let (child, directory) = event_child_holding(&[]);
            let supervisor = supervisor(child, state.clone(), false);
            let mut menu = MenuRuntime::new(true, 2, "Fixture Player".into());
            menu.nav.screen = MenuScreen::Profile;
            menu.account.auth_process = Some(supervisor);
            menu.account.sign_in_requested = true;
            menu.account.control_auth = Some(control);
            menu.catalog.feeds.profile.loaded = true;
            menu.catalog.feeds.profile.friends = Some(1);
            assert_eq!(menu.view().auth_state, state);
            let actions = menu.focus_actions();
            let expected = if matches!(state, AuthState::AwaitingCode { .. }) {
                vec![MenuAction::OpenSignInLink, MenuAction::CancelSignIn]
            } else {
                vec![MenuAction::CancelSignIn]
            };
            assert_eq!(actions, expected);
            // The previous signed-out Profile action occupied index one.
            menu.nav.focused = 1;
            menu.activate_focused();
            let supervisor = menu.account.auth_process.as_ref().unwrap();
            assert!(cancellation_requested(supervisor));
            assert_eq!(supervisor.state(), &AuthState::SignedOut);
            assert!(!menu.account.auth_restart_requested);
            drop(menu);
            remove_fixture(&directory);
        }
    }
}

#[test]
fn profile_sign_in_focus_outranks_stale_control_auth_and_resets_transition() {
    use {crate::menu::MenuRuntime, launcher::menu::MenuScreen};

    let (child, directory) = event_child_holding(&[]);
    let supervisor = supervisor(child, AuthState::Checking, false);
    let mut menu = MenuRuntime::new(true, 2, "Fixture Player".into());
    menu.nav.screen = MenuScreen::Profile;
    menu.account.auth_process = Some(supervisor);
    menu.account.sign_in_requested = true;
    menu.nav.focused = 1;
    menu.start_sign_in();
    assert_eq!(menu.nav.focused, 0);
    assert!(menu.account.auth_restart_requested);
    assert!(cancellation_requested(
        menu.account.auth_process.as_ref().unwrap()
    ));
    drop(menu);
    remove_fixture(&directory);
}

#[test]
fn signed_out_profile_exposes_sign_in_without_gating_offline_servers() {
    use {
        crate::menu::MenuRuntime,
        launcher::menu::{MenuAction, MenuScreen},
    };

    let mut menu = MenuRuntime::new(true, 2, "Offline Player".to_owned());
    menu.activate(MenuAction::Navigate(MenuScreen::Profile));
    let view = menu.view();
    assert_eq!(view.auth_state, AuthState::SignedOut);
    assert!(!view.catalog_loading);
    assert!(menu.focus_actions().contains(&MenuAction::StartSignIn));
    menu.activate(MenuAction::Navigate(MenuScreen::Servers));
    assert!(menu.focus_actions().contains(&MenuAction::PlayAddServer));
}

#[test]
fn signed_out_profile_focus_matches_the_painted_sign_in_action_with_saved_accounts() {
    use {
        crate::menu::MenuRuntime,
        launcher::menu::{MenuAction, MenuScreen},
    };

    let mut menu = MenuRuntime::new(true, 2, "Offline Player".to_owned());
    menu.catalog
        .feeds
        .accounts
        .push(launcher::accounts::AccountProfile {
            id: "1".into(),
            gamertag: "Saved".into(),
            picture_path: None,
        });
    menu.activate(MenuAction::Navigate(MenuScreen::Profile));
    let actions = menu.focus_actions();
    assert_eq!(menu.view().sign_in_action(), MenuAction::OpenAccounts);
    assert!(actions.contains(&MenuAction::OpenAccounts), "{actions:?}");
    assert!(!actions.contains(&MenuAction::StartSignIn), "{actions:?}");
}
