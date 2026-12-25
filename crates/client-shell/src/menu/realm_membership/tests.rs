use launcher::menu::realm_membership::Stage;
use {
    super::*, launcher::menu::MenuScreen, launcher::menu::auth::AuthState,
    launcher::menu::view::MenuRealmCard,
};

/// Builds a signed-in launcher on the Realms tab without an account service.
fn menu() -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
    menu.account.control_auth = Some(AuthState::Authenticated);
    menu.enter(MenuScreen::Social);
    menu
}

/// Returns a synthetic invitation preview with a stable Realm target.
fn realm() -> MenuRealmCard {
    MenuRealmCard {
        name: "Fixture Realm".into(),
        target: "realm_id/7".into(),
        state: "OPEN".into(),
        address: String::new(),
        owner: "Fixture Owner".into(),
        online_players: 0,
        max_players: 10,
        days_left: 0,
        expired: false,
        member: true,
    }
}

#[test]
fn realm_membership_requires_preview_then_confirmation_before_publishing() {
    let mut menu = menu();
    menu.activate_realm_membership(Action::Open);
    menu.edit_text("https://realms.gg/fixture-code");
    menu.activate_realm_membership(Action::Accept);
    assert!(menu.catalog.realm_membership.request.is_none());
    menu.activate_realm_membership(Action::Verify);
    let ticket = menu.catalog.realm_membership.ticket;
    menu.receive_realm_membership(ticket, false, Ok(("fixture-code".into(), realm())));
    assert_eq!(
        menu.catalog.realm_membership.state.as_ref().unwrap().stage,
        Stage::Confirm
    );
    assert!(menu.catalog.realms.is_empty());
    let before_accept = menu.view();
    menu.activate_realm_membership(Action::Accept);
    let ticket = menu.catalog.realm_membership.ticket;
    menu.receive_realm_membership(ticket, true, Ok(("fixture-code".into(), realm())));
    assert_eq!(
        menu.catalog.realm_membership.state.as_ref().unwrap().stage,
        Stage::Complete
    );
    assert_eq!(menu.catalog.realms.as_slice(), [realm()]);
    assert!(before_accept.realms.is_empty());
    assert!(!before_accept.realms.shares_storage(&menu.view().realms));
    assert!(!menu.is_connecting());
}

#[test]
fn realm_membership_back_cancels_preview_and_discards_its_late_response() {
    let mut menu = menu();
    menu.activate_realm_membership(Action::Open);
    menu.edit_text("fixture-code");
    menu.activate_realm_membership(Action::Verify);
    let ticket = menu.catalog.realm_membership.ticket;
    menu.go_back();
    assert!(menu.catalog.realm_membership.state.is_none());
    assert!(menu.catalog.realm_membership.cancel);
    menu.activate_realm_membership(Action::Open);
    menu.receive_realm_membership(ticket, false, Ok(("fixture-code".into(), realm())));
    assert_eq!(
        menu.catalog.realm_membership.state.as_ref().unwrap().stage,
        Stage::Code
    );
    assert!(menu.catalog.realms.is_empty());
}

#[test]
fn realm_membership_errors_retry_and_acceptance_cannot_be_dismissed() {
    let mut menu = menu();
    menu.activate_realm_membership(Action::Open);
    menu.edit_text("fixture-code");
    menu.activate_realm_membership(Action::Verify);
    let ticket = menu.catalog.realm_membership.ticket;
    menu.receive_realm_membership(ticket, false, Err(()));
    assert!(
        menu.catalog
            .realm_membership
            .state
            .as_ref()
            .unwrap()
            .can_verify()
    );
    assert!(
        menu.catalog
            .realm_membership
            .state
            .as_ref()
            .unwrap()
            .error
            .is_some()
    );
    menu.activate_realm_membership(Action::Verify);
    let ticket = menu.catalog.realm_membership.ticket;
    menu.receive_realm_membership(ticket, false, Ok(("fixture-code".into(), realm())));
    menu.activate_realm_membership(Action::Accept);
    menu.go_back();
    assert_eq!(
        menu.catalog.realm_membership.state.as_ref().unwrap().stage,
        Stage::Joining
    );
    let ticket = menu.catalog.realm_membership.ticket;
    menu.receive_realm_membership(ticket, true, Err(()));
    assert_eq!(
        menu.catalog.realm_membership.state.as_ref().unwrap().stage,
        Stage::Confirm
    );
    assert!(menu.catalog.realms.is_empty());
}

#[test]
fn realm_membership_signed_out_open_and_late_acceptance_are_rejected() {
    let mut menu = menu();
    menu.account.control_auth = Some(AuthState::SignedOut);
    menu.activate_realm_membership(Action::Open);
    assert!(menu.catalog.realm_membership.state.is_none());
    menu.activate_realm_membership(Action::Open);
    let ticket = menu.catalog.realm_membership.ticket;
    menu.account.control_auth = Some(AuthState::SignedOut);
    menu.receive_realm_membership(ticket, true, Ok(("fixture-code".into(), realm())));
    assert!(menu.catalog.realms.is_empty());
}

/// An account whose identity may refresh while its authentication remains signed in.
struct ChangingAccount {
    generation: u64,
    cancelled: bool,
}
impl AccountControl for ChangingAccount {
    fn account_status(&mut self) -> Option<AuthState> {
        Some(AuthState::Authenticated)
    }
    fn account_generation(&mut self) -> Option<u64> {
        Some(self.generation)
    }
    fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
        None
    }
    fn friends(&mut self) -> Option<Vec<launcher::menu::view::MenuFriendCard>> {
        None
    }
    fn sign_out(&mut self) -> bool {
        false
    }
    fn poll_event(&mut self) -> Option<launcher_host::account_control::AccountEvent> {
        None
    }
    fn request_realm_membership(&mut self, _: u64, _: String, _: bool) -> bool {
        true
    }
    fn cancel_realm_membership(&mut self) {
        self.cancelled = true;
    }
}

#[test]
fn realm_membership_identity_refresh_retires_both_busy_states() {
    for accept in [false, true] {
        let mut menu = menu();
        let mut account = ChangingAccount {
            generation: 1,
            cancelled: false,
        };
        menu.activate_realm_membership(Action::Open);
        menu.edit_text("invitation");
        menu.activate_realm_membership(Action::Verify);
        menu.sync_realm_membership(&mut account);
        if accept {
            let ticket = menu.catalog.realm_membership.ticket;
            menu.receive_realm_membership(ticket, false, Ok(("invitation".into(), realm())));
            menu.activate_realm_membership(Action::Accept);
            menu.sync_realm_membership(&mut account);
        }
        let ticket = menu.catalog.realm_membership.ticket;
        account.generation += 1;
        menu.sync_realm_membership(&mut account);
        assert!(
            menu.catalog.realm_membership.state.is_none(),
            "identity retirement must leave no busy dialog"
        );
        assert!(account.cancelled);
        menu.receive_realm_membership(ticket, accept, Ok(("invitation".into(), realm())));
        assert!(menu.catalog.realms.is_empty());
    }
}

#[test]
fn realm_membership_play_rejects_closed_or_expired_realms() {
    for (realm_state, expired) in [("CLOSED", false), ("OPEN", true)] {
        let mut menu = menu();
        let mut realm = realm();
        realm.state = realm_state.into();
        realm.expired = expired;
        menu.catalog.realms.push(realm.clone());
        menu.catalog.realm_membership.state = Some(State {
            stage: Stage::Complete,
            realm: Some(realm),
            ..Default::default()
        });
        menu.activate_realm_membership(Action::Play);
        assert!(!menu.is_connecting());
        assert!(
            menu.catalog.realm_membership.state.is_some(),
            "an unavailable Play action must preserve the completion dialog"
        );
    }
}
