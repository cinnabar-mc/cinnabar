use launcher::menu::auth::AuthState;
use launcher_host::auth::test_support::{cancellation_requested, event_child_holding, supervisor};
use std::fs;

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
    fs::remove_dir_all(directory).unwrap();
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
    fs::remove_dir_all(directory).unwrap();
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
    fs::remove_dir_all(directory).unwrap();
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
    fs::remove_dir_all(directory).unwrap();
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
    fs::remove_dir_all(directory).unwrap();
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
            fs::remove_dir_all(directory).unwrap();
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
    fs::remove_dir_all(directory).unwrap();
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
