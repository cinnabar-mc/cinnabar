//! Focus, Back and paint must act on the same menu layer when several are pending.

use super::super::MenuRuntime;
use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};
use launcher::menu::{
    MenuAction, MenuDialog, MenuScreen, ServerTrustPrompt, auth::AuthState, flow::MenuInputOwner,
    realm_membership::State,
};

/// A launcher menu with `owner` pending over every lower layer that can coexist with it.
fn stacked(owner: MenuInputOwner) -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    let rank = match owner {
        MenuInputOwner::Screen => 0,
        MenuInputOwner::RealmMembership => 1,
        MenuInputOwner::Disconnect => 2,
        MenuInputOwner::JoinRequest => 3,
        MenuInputOwner::SignIn => 4,
        MenuInputOwner::Dialog(_) => 5,
        MenuInputOwner::ServerTrust => 6,
    };
    if rank >= 1 {
        menu.catalog.realm_membership.state = Some(State {
            code: "fixture-code".into(),
            ..Default::default()
        });
    }
    // A failure screen keeps the sign-in prompt closed, so those two never stack.
    if rank >= 2 && owner != MenuInputOwner::SignIn {
        menu.play.disconnect_message = Some("network session failed: closed".into());
    }
    if rank >= 3 {
        menu.push_join_request(1, "Alex".into(), std::time::Duration::ZERO);
    }
    if rank >= 4 {
        menu.account.control_auth = Some(AuthState::AwaitingCode {
            uri: "https://example.invalid".into(),
            code: "TEST-CODE".into(),
        });
    }
    if rank >= 5 {
        menu.nav.dialog = Some(MenuDialog::Exit);
    }
    if rank >= 6 {
        menu.play.session.connecting = true;
        menu.catalog.feeds.server_trust = Some(ServerTrustPrompt {
            id: 1,
            url: "https://example.invalid".into(),
            from_session_core: false,
        });
    }
    menu
}

/// Whether `action` is a control that `owner` alone may paint in these fixtures.
fn belongs(owner: MenuInputOwner, action: MenuAction) -> bool {
    match owner {
        MenuInputOwner::ServerTrust => matches!(action, MenuAction::ServerTrust(_)),
        MenuInputOwner::Dialog(_) => matches!(
            action,
            MenuAction::ConfirmExit | MenuAction::DismissDialog | MenuAction::CloseExitDialog
        ),
        MenuInputOwner::SignIn => matches!(
            action,
            MenuAction::OpenSignInLink | MenuAction::CancelSignIn | MenuAction::CloseSignIn
        ),
        MenuInputOwner::JoinRequest => matches!(action, MenuAction::JoinRequest(_)),
        MenuInputOwner::Disconnect => {
            matches!(action, MenuAction::Reconnect | MenuAction::DismissDialog)
        }
        MenuInputOwner::RealmMembership => matches!(action, MenuAction::RealmMembership(_)),
        MenuInputOwner::Screen => true,
    }
}

/// The hit targets of the launcher drawn without installed game assets.
fn painted(menu: &MenuRuntime) -> Vec<MenuAction> {
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    presentation.set_menu_view(Some(menu.view()));
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    presentation
        .append_menu(
            &UiRuntime::new(1),
            &mut Vec::new(),
            &mut 1,
            metrics,
            1280.0,
            720.0,
        )
        .unwrap()
        .into_iter()
        .map(|(action, _)| action)
        .collect()
}

#[test]
fn checking_connection_owns_focus_back_and_paint_over_a_paused_dialog() {
    let mut menu = MenuRuntime::new(true, 2, "Player".into());
    menu.show_world();
    menu.open_pause();
    menu.nav.dialog = Some(MenuDialog::Exit);
    menu.set_checking_connection(true);
    assert_eq!(menu.input_owner(), MenuInputOwner::Screen);
    assert_eq!(menu.view().input_owner(), menu.input_owner());
    assert_eq!(menu.focus_actions(), [MenuAction::AddBack]);
    assert_eq!(painted(&menu), [MenuAction::AddBack]);
    menu.go_back_from_input();
    assert!(menu.take_disconnect_request());
    menu.set_checking_connection(false);
    assert_eq!(menu.input_owner(), MenuInputOwner::Dialog(MenuDialog::Exit));
}

/// Back used to close the dialog hidden under the trust question, which looked like nothing.
#[test]
fn back_declines_the_trust_question_before_a_dialog_beneath_it() {
    for from_input in [false, true] {
        let mut menu = stacked(MenuInputOwner::ServerTrust);
        if from_input {
            menu.go_back_from_input();
        } else {
            menu.go_back();
        }
        assert!(menu.catalog.feeds.server_trust.is_none());
        assert!(matches!(
            menu.catalog.feeds.server_trust_answer,
            Some((_, trusted)) if !trusted
        ));
        assert!(menu.take_disconnect_request());
        assert_eq!(menu.nav.dialog, Some(MenuDialog::Exit));
    }
}

/// A form left open beneath the trust question must not take Back from it either.
#[test]
fn back_declines_the_trust_question_before_a_focused_field_beneath_it() {
    let mut menu = stacked(MenuInputOwner::ServerTrust);
    menu.nav.dialog = None;
    menu.nav.screen = MenuScreen::AddServer;
    menu.focus_field(launcher::menu::MenuField::Name);
    menu.go_back_from_input();
    assert!(menu.catalog.feeds.server_trust.is_none());
    assert!(menu.take_disconnect_request());
}

#[test]
fn focus_back_and_paint_agree_on_every_layer() {
    let dialog = MenuInputOwner::Dialog(MenuDialog::Exit);
    // Each layer with the one Back reveals; leaving a failure also leaves its Realm page.
    for (owner, revealed) in [
        (MenuInputOwner::ServerTrust, dialog),
        (dialog, MenuInputOwner::JoinRequest),
        (MenuInputOwner::SignIn, MenuInputOwner::JoinRequest),
        (MenuInputOwner::JoinRequest, MenuInputOwner::Disconnect),
        (MenuInputOwner::Disconnect, MenuInputOwner::Screen),
        (MenuInputOwner::RealmMembership, MenuInputOwner::Screen),
    ] {
        let mut menu = stacked(owner);
        assert_eq!(menu.input_owner(), owner);
        assert_eq!(menu.view().input_owner(), owner);

        let focus = menu.focus_actions();
        let painted = painted(&menu);
        assert!(!focus.is_empty(), "{owner:?}");
        assert!(
            focus.iter().all(|action| painted.contains(action)),
            "{owner:?}: focus {focus:?}, painted {painted:?}"
        );
        assert!(
            painted.iter().all(|action| belongs(owner, *action)),
            "{owner:?}: painted {painted:?}"
        );

        menu.go_back();
        assert_eq!(menu.input_owner(), revealed, "Back from {owner:?}");
    }
}

/// Join progress covers a failure or an invitation left pending, so neither may take Back.
#[test]
fn join_progress_outranks_the_pages_it_covers() {
    let mut menu = stacked(MenuInputOwner::Disconnect);
    menu.play.session.connecting = true;
    assert_eq!(menu.input_owner(), MenuInputOwner::Screen);
    assert_eq!(menu.view().input_owner(), MenuInputOwner::Screen);
    menu.go_back();
    assert!(menu.play.disconnect_message.is_some());
    assert!(menu.catalog.realm_membership.state.is_some());
}
