//! The menu's view of the core's account control surface, so the play and
//! sign-in screens never see the transport. Without a launcher core the
//! account catalog and the auth supervisor keep feeding the menu.

use std::sync::Arc;

use super::{MenuCatalog, MenuRuntime};
#[cfg(test)]
use launcher::menu::view::{JoinStage, ServerDetails, ServerTrustPrompt};
use launcher::menu::view::{MenuHome, MenuProfile, MenuServerCard, SavedServer};
use launcher::menu::{MenuList, server_directory::ServerDirectory, server_list::ServerGroup};

use launcher_host::account_control::{AccountControl, AccountEvent};

/// The addresses the shown server lists ping, kept until either list changes.
#[derive(Debug, Default)]
pub(super) struct PingTargets {
    featured: MenuList<MenuServerCard>,
    saved: MenuList<SavedServer>,
    directory: Arc<ServerDirectory>,
    addresses: Arc<[String]>,
}

impl MenuCatalog {
    /// Every address a server row joins, featured and directory rows first.
    pub(super) fn listed_addresses(&self) -> impl Iterator<Item = &str> {
        let rows = self.server_rows();
        let directory = [ServerGroup::Partner, ServerGroup::Popular]
            .into_iter()
            .flat_map(move |group| rows.group(group))
            .filter_map(move |row| rows.catalog_server(row));
        self.featured
            .iter()
            .chain(directory)
            .map(|server| server.address.as_str())
            .chain(self.servers.iter().map(|server| server.address.as_str()))
    }

    /// Updates ping addresses when a server list changes, dropping the pongs of removed servers.
    pub(super) fn refresh_ping_targets(&mut self) -> Arc<[String]> {
        let saved_changed = !self.ping_targets.saved.shares_storage(&self.servers);
        let directory = &self.feeds.directory;
        if saved_changed
            || !Arc::ptr_eq(&self.ping_targets.directory, directory)
            || !self.ping_targets.featured.shares_storage(&self.featured)
        {
            let addresses = ping_targets(self.listed_addresses());
            self.feeds
                .pings
                .retain(|address, _| addresses.contains(address));
            self.ping_targets.addresses = addresses;
            self.ping_targets.featured = self.featured.clone();
            self.ping_targets.saved = self.servers.clone();
            self.ping_targets.directory = Arc::clone(&self.feeds.directory);
        }
        Arc::clone(&self.ping_targets.addresses)
    }
}

impl MenuRuntime {
    /// Answers the shown trust prompt; "Don't Trust" also cancels the join.
    pub fn answer_server_trust(&mut self, trusted: bool) {
        let Some(prompt) = self.catalog.feeds.server_trust.take() else {
            return;
        };
        self.catalog.feeds.server_trust_answer = Some((prompt, trusted));
        if !trusted {
            self.request_disconnect();
        }
    }

    /// Whether the shown trust prompt names a server on this machine, which a harness trusts.
    #[cfg(feature = "developer-control")]
    pub fn asks_to_trust_local_server(&self) -> bool {
        self.catalog
            .feeds
            .server_trust
            .as_ref()
            .and_then(|prompt| prompt.url.split_once("://"))
            .is_some_and(|(_, authority)| developer_control::is_loopback(authority))
    }

    /// Shows a per-session core's trust question while joining and sends it the answer.
    pub fn sync_session_trust(&mut self, source: &dyn super::server_trust::TrustSource) {
        if let Some((prompt, trusted)) = self
            .catalog
            .feeds
            .server_trust_answer
            .take_if(|(prompt, _)| prompt.from_session_core)
        {
            source.answer(prompt.id, trusted);
        }
        match source.prompt().filter(|_| self.is_connecting()) {
            Some(prompt) => self.catalog.feeds.server_trust = Some(prompt),
            None if self.server_trust_from_session_core() => self.catalog.feeds.server_trust = None,
            None => {}
        }
    }

    /// Drops a per-session core's question and any answer to it once that core is gone, so neither
    /// reaches the next join's core, whose prompt ids start over.
    pub fn forget_session_trust(&mut self) {
        self.catalog
            .feeds
            .server_trust_answer
            .take_if(|(prompt, _)| prompt.from_session_core);
        if self.server_trust_from_session_core() {
            self.catalog.feeds.server_trust = None;
        }
    }

    /// Drops the launcher core's question and any answer to it when that core is retired, so a
    /// restarted core, whose prompt ids start over, never receives them.
    pub fn forget_launcher_trust(&mut self) {
        self.catalog
            .feeds
            .server_trust_answer
            .take_if(|(prompt, _)| !prompt.from_session_core);
        if self
            .catalog
            .feeds
            .server_trust
            .as_ref()
            .is_some_and(|prompt| !prompt.from_session_core)
        {
            self.catalog.feeds.server_trust = None;
        }
    }

    fn server_trust_from_session_core(&self) -> bool {
        self.catalog
            .feeds
            .server_trust
            .as_ref()
            .is_some_and(|prompt| prompt.from_session_core)
    }

    /// Pull the core's account state into the menu: lists replace the catalog's,
    /// the status overrides the auth supervisor's, events surface on screen, and
    /// a pending sign-out request is sent.
    pub fn sync_account_control(&mut self, control: &mut dyn AccountControl) {
        self.retire_changed_account(control);
        if let Some(realms) = control.realms() {
            self.catalog.realms.replace(realms);
        }
        if let Some(mut friends) = control.friends() {
            // The friends service can list one session twice; show each host's world once.
            let mut seen = std::collections::HashSet::new();
            friends.retain(|friend| seen.insert((friend.xuid.clone(), friend.world_name.clone())));
            self.catalog.friends.replace(friends);
        }
        self.sync_lan_worlds(control);
        let (featured, directory) = (control.featured(), control.server_directory());
        if featured.is_some() || directory.is_some() {
            let picked = self
                .catalog
                .feeds
                .selected_server
                .filter(|row| row.group != ServerGroup::Saved)
                .map(|row| {
                    let server = self.catalog.server_rows().catalog_server(row);
                    (row.group, server.map(|card| card.address.clone()))
                });
            if let Some(featured) = featured {
                self.catalog.feeds.details.extend(
                    featured
                        .iter()
                        .map(|(card, details)| (card.address.clone(), details.clone())),
                );
                self.catalog
                    .featured
                    .replace(featured.into_iter().map(|(card, _)| card).collect());
            }
            if let Some(directory) = directory {
                self.catalog.feeds.directory = directory;
            }
            if let Some((group, address)) = picked {
                self.catalog.feeds.selected_server = address
                    .and_then(|address| self.catalog.server_rows().find_catalog(group, &address));
            }
        }
        if std::mem::take(&mut self.catalog.feeds.profile_refresh_requested) {
            control.refresh_profile();
        }
        if let Some(profile) = control.profile() {
            self.catalog.feeds.profile = profile;
        }
        if let Some(home) = control.home() {
            self.catalog.feeds.home = home;
            self.catalog
                .feeds
                .inbox_state
                .reconcile(&mut self.catalog.feeds.home);
        }
        for event in std::mem::take(&mut self.catalog.feeds.inbox_state.pending) {
            control.report_message(event);
        }
        let targets = if self.nav.visible && !self.is_connecting() {
            self.catalog.refresh_ping_targets()
        } else {
            Arc::default()
        };
        control.set_ping_targets(targets);
        control.set_catalogs_shown(self.nav.visible);
        control.set_player_counts_visible(self.experience_counts_visible());
        // A round updates the rows it covered; others keep their last pong.
        if let Some(pings) = control.pings() {
            for ping in pings {
                self.catalog.apply_ping(ping);
            }
        }
        control.set_joining(self.is_connecting());
        if self.is_connecting() {
            self.catalog.feeds.join.observe(control.join_stage());
        }
        if let Some((prompt, trusted)) = self
            .catalog
            .feeds
            .server_trust_answer
            .take_if(|(prompt, _)| !prompt.from_session_core)
        {
            control.answer_server_trust(prompt.id, trusted);
        }
        let asked = control.server_trust().filter(|_| self.is_connecting());
        if asked.is_some() || !self.server_trust_from_session_core() {
            self.catalog.feeds.server_trust = asked;
        }
        if let Some(status) = control.account_status() {
            self.apply_control_auth(status);
        }
        while let Some(event) = control.poll_event() {
            match event {
                AccountEvent::Auth(state) => self.apply_control_auth(state),
                AccountEvent::Disconnected { reason } => {
                    self.play.disconnect_message =
                        Some(launcher::menu::disconnect::from_server(&reason));
                }
            }
        }
        self.account.control_xuid = control.account_xuid();
        if std::mem::take(&mut self.account.sign_out_requested) {
            control.sign_out();
            self.finish_sign_out();
        }
        self.sync_website_link(control);
        self.sync_invites(control);
        self.sync_social(control);
        self.sync_world_invites(control);
        self.sync_realm_membership(control);
        self.sync_realm_leave(control);
    }

    /// Sign out without a launcher core: the saved tokens are removed here.
    pub fn sign_out_locally(&mut self) {
        if std::mem::take(&mut self.account.sign_out_requested) {
            let _ = std::fs::remove_file(self.layout.auth_cache());
            self.finish_sign_out();
        }
    }

    /// Forget the validated sign-in and return to the signed-out profile; the
    /// launcher core then restarts offline and signing in again runs the
    /// device-code helper.
    fn finish_sign_out(&mut self) {
        self.play.retry_target = None;
        self.account.accounts.operation = Some(launcher_host::accounts::Operation::SignOut);
        self.catalog.feeds.account_active_id = None;
        self.account.auth_process = None;
        self.account.auth_attempted = true;
        self.account.control_auth = None;
        self.clear_website_link();
        self.account.control_xuid = None;
        self.stop_catalog();
        self.catalog.catalog_started = false;
        self.catalog.realms.replace(Vec::new());
        self.drop_friends();
        for details in self.catalog.feeds.details.values_mut() {
            details.player_count = None;
        }
        self.catalog.feeds.profile = MenuProfile::default();
        self.catalog.feeds.home = MenuHome::default();
        self.catalog.catalog_message = None;
        self.enter(launcher::menu::MenuScreen::Profile);
    }

    /// An experience details panel owns the live count subscription for its visible lifetime.
    fn experience_counts_visible(&self) -> bool {
        self.nav.visible
            && !self.is_connecting()
            && self.nav.screen == launcher::menu::MenuScreen::Servers
            && self
                .catalog
                .server_rows()
                .shown_catalog_server()
                .is_some_and(|server| !launcher::menu::pingable(&server.address))
    }
}

/// The featured and saved server addresses a ping round covers, each once. Experiences have no
/// server until joined, so they are left out.
fn ping_targets<'a>(addresses: impl IntoIterator<Item = &'a str>) -> Arc<[String]> {
    let mut seen = std::collections::HashSet::new();
    addresses
        .into_iter()
        .filter(|address| {
            !address.is_empty() && launcher::menu::pingable(address) && seen.insert(*address)
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use launcher::menu::{MenuAction, server_list::ServerRow};
    use {
        super::*,
        launcher::menu::auth::AuthState,
        launcher::menu::view::{MenuFriendCard, MenuRealmCard},
    };

    struct Catalog(Option<Vec<(MenuServerCard, ServerDetails)>>);
    impl AccountControl for Catalog {
        fn account_status(&mut self) -> Option<AuthState> {
            None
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
        fn featured(&mut self) -> Option<Vec<(MenuServerCard, ServerDetails)>> {
            self.0.take()
        }
    }

    #[test]
    fn creator_catalog_refresh_keeps_the_picked_server_when_the_order_changes() {
        let card = |address: &str| MenuServerCard {
            name: address.into(),
            address: address.into(),
            caption: String::new(),
            image_path: String::new(),
            icon: None,
        };
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        menu.catalog.featured = vec![card("first.test:19132"), card("picked.test:19132")].into();
        menu.catalog
            .feeds
            .select(ServerRow::new(ServerGroup::Featured, 1));
        let previous = menu.view();
        let mut control = Catalog(Some(vec![
            (
                card("picked.test:19132"),
                ServerDetails {
                    group: "creator".into(),
                    ..Default::default()
                },
            ),
            (card("first.test:19132"), ServerDetails::default()),
        ]));
        menu.sync_account_control(&mut control);
        assert_eq!(
            menu.catalog.feeds.selected_server,
            Some(ServerRow::new(ServerGroup::Creator, 0)),
            "the pick follows its server into the section that lists it now"
        );
        assert_eq!(previous.featured[1].address, "picked.test:19132");
        assert_eq!(
            previous.feeds.selected_server,
            Some(ServerRow::new(ServerGroup::Featured, 1))
        );
        assert!(!previous.featured.shares_storage(&menu.view().featured));
        assert!(previous.realms.shares_storage(&menu.view().realms));
        assert!(previous.friends.shares_storage(&menu.view().friends));
        assert_eq!(
            menu.catalog.featured[menu.catalog.feeds.selected_server.unwrap().index].address,
            "picked.test:19132"
        );
        control.0 = Some(vec![(card("first.test:19132"), ServerDetails::default())]);
        menu.sync_account_control(&mut control);
        assert_eq!(menu.catalog.feeds.selected_server, None);
        assert_eq!(previous.featured.len(), 2);
    }

    #[test]
    fn equal_core_catalog_deliveries_keep_list_storage_and_refresh_details() {
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        let card = MenuServerCard {
            name: "Featured".into(),
            address: "featured.example.test:19132".into(),
            caption: String::new(),
            image_path: String::new(),
            icon: None,
        };
        let mut control = Catalog(Some(vec![(card.clone(), ServerDetails::default())]));
        menu.sync_account_control(&mut control);
        let previous = menu.view();
        control.0 = Some(vec![(
            card,
            ServerDetails {
                player_count: Some(42),
                ..Default::default()
            },
        )]);
        menu.sync_account_control(&mut control);
        let current = menu.view();
        assert!(previous.featured.shares_storage(&current.featured));
        assert_eq!(
            current.feeds.details[&current.featured[0].address].player_count,
            Some(42)
        );
        assert_eq!(
            previous.feeds.details[&previous.featured[0].address].player_count,
            None
        );
    }

    /// An experience has no server until it is joined, so a featured experience is never pinged.
    #[test]
    fn experiences_are_not_pinged() {
        let addresses = [
            "gathering/5b0f2bd4-8a8e-4a6e-9d3c-0a1b2c3d4e5f",
            "play.example.test",
            "play.example.test",
        ];
        assert_eq!(*ping_targets(addresses), ["play.example.test"]);
    }

    /// Keeps the ping targets it was last given.
    #[derive(Default)]
    struct Pinged(Arc<[String]>, bool);

    impl AccountControl for Pinged {
        fn account_status(&mut self) -> Option<AuthState> {
            None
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
        fn set_ping_targets(&mut self, targets: Arc<[String]>) {
            self.0 = targets;
        }
        fn set_catalogs_shown(&mut self, shown: bool) {
            self.1 = shown;
        }
    }

    /// Playing with every menu closed must not keep the realm and friend lists fresh.
    #[test]
    fn catalogs_are_shown_only_while_a_menu_is_open() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        let shown = |menu: &mut MenuRuntime| {
            let mut control = Pinged::default();
            menu.sync_account_control(&mut control);
            control.1
        };
        assert!(shown(&mut menu));
        menu.show_world();
        assert!(!shown(&mut menu));
        menu.nav.visible = true;
        assert!(shown(&mut menu));
    }

    /// Frames share one target list until a server list changes, and every core is given it, so a
    /// restarted one pings the same rows.
    #[test]
    fn ping_targets_are_collected_again_only_when_a_server_list_changes() {
        let server = |address: &str| SavedServer {
            name: address.into(),
            address: address.into(),
            favorite: false,
            last_joined_unix: 0,
        };
        let targets = |menu: &mut MenuRuntime| {
            let mut control = Pinged::default();
            menu.sync_account_control(&mut control);
            control.0
        };
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.catalog.servers = vec![server("first.example.test")].into();
        let first = targets(&mut menu);
        assert_eq!(*first, ["first.example.test"]);
        assert!(Arc::ptr_eq(&first, &targets(&mut menu)));

        menu.catalog.servers.push(server("second.example.test"));
        let grown = targets(&mut menu);
        assert_eq!(*grown, ["first.example.test", "second.example.test"]);

        menu.nav.visible = false;
        assert!(targets(&mut menu).is_empty(), "a hidden menu pings nothing");
        menu.nav.visible = true;
        assert!(Arc::ptr_eq(&grown, &targets(&mut menu)));
    }

    #[test]
    fn player_counts_are_requested_only_for_visible_experience_details() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.catalog.featured.push(MenuServerCard {
            name: "Experience".into(),
            address: format!("{}example", launcher::menu::EXPERIENCE_ADDRESS_PREFIX),
            caption: String::new(),
            image_path: String::new(),
            icon: None,
        });
        assert!(!menu.experience_counts_visible());
        menu.enter(launcher::menu::MenuScreen::Servers);
        assert!(menu.experience_counts_visible());
        let mut menu_with_saved = |saved: Vec<SavedServer>, picked| {
            menu.catalog.servers = saved.into();
            menu.catalog.feeds.selected_server = picked;
            menu.experience_counts_visible()
        };
        let home = SavedServer {
            name: "Home".into(),
            address: "home.test".into(),
            favorite: false,
            last_joined_unix: 0,
        };
        assert!(
            !menu_with_saved(vec![home.clone()], None),
            "the first saved server shows by default"
        );
        let experience = ServerRow::new(ServerGroup::Featured, 0);
        assert!(menu_with_saved(vec![home], Some(experience)));
        assert!(menu_with_saved(Vec::new(), None));
        menu.nav.visible = false;
        assert!(!menu.experience_counts_visible());
        menu.nav.visible = true;
        menu.observe_session(client_state::SessionStatus {
            connecting: true,
            owns_directory: false,
        });
        assert!(!menu.experience_counts_visible());
    }

    struct Fake {
        events: Vec<AccountEvent>,
        signed_out: bool,
    }

    impl AccountControl for Fake {
        fn account_status(&mut self) -> Option<AuthState> {
            Some(AuthState::Authenticated)
        }
        fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
            None
        }
        fn friends(&mut self) -> Option<Vec<MenuFriendCard>> {
            Some(vec![MenuFriendCard {
                gamertag: "Alex".into(),
                world_name: "Base".into(),
                members: "1 players".into(),
                xuid: "1".into(),
                max_members: 0,
                destination: Default::default(),
            }])
        }
        fn sign_out(&mut self) -> bool {
            self.signed_out = true;
            true
        }
        fn poll_event(&mut self) -> Option<AccountEvent> {
            self.events.pop()
        }
    }

    struct Staged(Option<JoinStage>);

    impl AccountControl for Staged {
        fn account_status(&mut self) -> Option<AuthState> {
            None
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
        fn join_stage(&mut self) -> Option<JoinStage> {
            self.0
        }
    }

    // The core's stages drive the join until its report vanishes at the handoff,
    // and a failed join's Disconnect lands on the disconnect screen in vanilla's words.
    #[test]
    fn join_progress_follows_the_core_until_handoff() {
        use launcher::menu::view::{JoinKind, JoinProgress};
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.observe_session(client_state::SessionStatus {
            connecting: true,
            owns_directory: false,
        });
        menu.catalog.feeds.join = JoinProgress::new(JoinKind::Realm);
        let mut control = Staged(None);
        let mut step = |menu: &mut MenuRuntime, stage| {
            control.0 = stage;
            menu.sync_account_control(&mut control);
            menu.view().feeds.join.stage
        };
        assert_eq!(step(&mut menu, None), JoinStage::Connecting);
        assert_eq!(step(&mut menu, Some(JoinStage::Realm)), JoinStage::Realm);
        let downloading = |received_bytes| JoinStage::Packs {
            done: 0,
            total: 2,
            received_bytes,
            total_bytes: 100,
        };
        assert_eq!(step(&mut menu, Some(downloading(10))), downloading(10));
        assert_eq!(step(&mut menu, Some(downloading(60))), downloading(60));
        assert_eq!(step(&mut menu, None), JoinStage::Generating);

        let error = client_session::session_failure_display(
            "Bedrock session failed: Server disconnected during login: Unknown",
            Some(&protocol::ServerDisconnectEvent {
                reason: "Unknown".to_owned(),
                message: Some("disconnectionScreen.cantConnectToRealm".to_owned()),
                filtered_message: None,
            }),
        );
        assert!(menu.absorb_session_failure(&error));
        let view = menu.view();
        assert_eq!(
            launcher::menu::disconnect::describe(&view.disconnect_message.unwrap()).body,
            launcher::menu::disconnect::DisconnectBody::Key(
                "disconnectionScreen.cantConnectToRealm"
            )
        );
    }

    struct Trusting {
        prompt: Option<ServerTrustPrompt>,
        answers: Vec<(u64, bool)>,
    }

    impl AccountControl for Trusting {
        fn account_status(&mut self) -> Option<AuthState> {
            None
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
        fn server_trust(&mut self) -> Option<ServerTrustPrompt> {
            self.prompt.clone()
        }
        fn answer_server_trust(&mut self, id: u64, trusted: bool) {
            self.answers.push((id, trusted));
        }
    }

    // The core's trust question shows while connecting; "Trust and Join" answers it and keeps the
    // join, while "Don't Trust" and Back answer no and cancel the join.
    #[test]
    fn server_trust_prompt_shows_while_joining_and_forwards_the_answer() {
        let prompt = ServerTrustPrompt {
            id: 4,
            url: "http://127.0.0.1:19132".into(),
            from_session_core: false,
        };
        for (answer, trusted, cancels) in [
            (MenuAction::ServerTrust(true), true, false),
            (MenuAction::ServerTrust(false), false, true),
            (MenuAction::AddBack, false, true),
        ] {
            let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
            let mut control = Trusting {
                prompt: Some(prompt.clone()),
                answers: Vec::new(),
            };
            menu.sync_account_control(&mut control);
            assert!(
                menu.view().feeds.server_trust.is_none(),
                "shown outside a join"
            );
            menu.observe_session(client_state::SessionStatus {
                connecting: true,
                owns_directory: false,
            });
            menu.sync_account_control(&mut control);
            assert_eq!(menu.view().feeds.server_trust.as_ref(), Some(&prompt));
            assert_eq!(
                menu.focus_actions(),
                vec![
                    MenuAction::ServerTrust(true),
                    MenuAction::ServerTrust(false)
                ]
            );
            if answer == MenuAction::AddBack {
                menu.go_back();
            } else {
                menu.activate(answer);
            }
            control.prompt = None;
            menu.sync_account_control(&mut control);
            assert_eq!(control.answers, vec![(4, trusted)]);
            assert_eq!(menu.take_disconnect_request(), cancels);
            assert!(menu.view().feeds.server_trust.is_none());
        }
    }

    struct SessionSource {
        prompt: std::cell::RefCell<Option<ServerTrustPrompt>>,
        answers: std::cell::RefCell<Vec<(u64, bool)>>,
    }

    impl super::super::server_trust::TrustSource for SessionSource {
        fn prompt(&self) -> Option<ServerTrustPrompt> {
            self.prompt.borrow().clone()
        }
        fn answer(&self, id: u64, trusted: bool) {
            self.prompt.borrow_mut().take();
            self.answers.borrow_mut().push((id, trusted));
        }
    }

    #[cfg(feature = "developer-control")]
    #[test]
    fn a_harness_trusts_only_servers_on_this_machine() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        assert!(!menu.asks_to_trust_local_server());
        for (url, local) in [
            ("http://127.0.0.1:19132", true),
            ("http://[::1]", true),
            ("http://play.example.net:19132", false),
        ] {
            menu.catalog.feeds.server_trust = Some(ServerTrustPrompt {
                id: 1,
                url: url.into(),
                from_session_core: true,
            });
            assert_eq!(menu.asks_to_trust_local_server(), local, "{url}");
        }
    }

    // A per-session core's question shows like the launcher core's, and its answer goes back to the
    // core that asked even though the launcher core reports nothing.
    #[test]
    fn session_core_trust_answers_return_to_the_session_core() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.observe_session(client_state::SessionStatus {
            connecting: true,
            owns_directory: true,
        });
        let asked = ServerTrustPrompt {
            id: 1,
            url: "http://127.0.0.1:19132".into(),
            from_session_core: true,
        };
        let session = SessionSource {
            prompt: std::cell::RefCell::new(Some(asked.clone())),
            answers: Default::default(),
        };
        let mut launcher = Trusting {
            prompt: None,
            answers: Vec::new(),
        };
        let mut frame = |menu: &mut MenuRuntime| {
            menu.sync_account_control(&mut launcher);
            menu.sync_session_trust(&session);
        };
        frame(&mut menu);
        assert_eq!(menu.view().feeds.server_trust.as_ref(), Some(&asked));
        frame(&mut menu);
        assert_eq!(menu.view().feeds.server_trust.as_ref(), Some(&asked));
        menu.activate(MenuAction::ServerTrust(true));
        frame(&mut menu);
        assert!(menu.view().feeds.server_trust.is_none());
        assert_eq!(*session.answers.borrow(), vec![(1, true)]);
        assert!(
            launcher.answers.is_empty(),
            "the launcher core got the session core's answer"
        );

        // An answer left when its core is gone is dropped rather than sent to the next core.
        session.prompt.replace(Some(asked.clone()));
        menu.sync_session_trust(&session);
        menu.activate(MenuAction::ServerTrust(false));
        menu.forget_session_trust();
        let next = SessionSource {
            prompt: std::cell::RefCell::new(None),
            answers: Default::default(),
        };
        menu.sync_session_trust(&next);
        assert!(
            next.answers.borrow().is_empty(),
            "an old answer reached the next core"
        );

        // Likewise a launcher answer left when its core is retired never reaches the restarted one.
        let mut launcher = Trusting {
            prompt: Some(ServerTrustPrompt {
                id: 1,
                url: "http://127.0.0.1:19132".into(),
                from_session_core: false,
            }),
            answers: Vec::new(),
        };
        menu.sync_account_control(&mut launcher);
        menu.activate(MenuAction::ServerTrust(true));
        menu.forget_launcher_trust();
        let mut restarted = Trusting {
            prompt: None,
            answers: Vec::new(),
        };
        menu.sync_account_control(&mut restarted);
        assert!(
            restarted.answers.is_empty(),
            "a retired core's answer reached its replacement"
        );
    }

    #[test]
    fn control_state_feeds_the_menu_view() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        let mut control = Fake {
            events: vec![AccountEvent::Disconnected {
                reason: "Server closed".into(),
            }],
            signed_out: false,
        };
        menu.sync_account_control(&mut control);
        let view = menu.view();
        assert_eq!(view.auth_state, AuthState::Authenticated);
        assert_eq!(view.friends.len(), 1);
        let error = view.disconnect_message.as_deref().unwrap();
        assert_eq!(
            launcher::menu::disconnect::describe(error).body,
            launcher::menu::disconnect::DisconnectBody::Server("Server closed".to_owned())
        );
        menu.sync_account_control(&mut control);
        assert!(view.friends.shares_storage(&menu.view().friends));
        menu.activate(launcher::menu::MenuAction::SignOut);
        menu.sync_account_control(&mut control);
        assert!(control.signed_out);
        assert!(menu.catalog.friends.is_empty());
        assert_eq!(
            view.friends.len(),
            1,
            "sign-out must not rewrite a retained view"
        );
        assert!(!view.friends.shares_storage(&menu.view().friends));
        assert_eq!(menu.view().screen, launcher::menu::MenuScreen::Profile);
    }

    #[test]
    fn a_join_to_a_featured_server_carries_its_logo_however_the_address_is_written() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.catalog.featured = vec![MenuServerCard {
            name: "The Hive".into(),
            address: "geo.hivebedrock.network".into(),
            caption: String::new(),
            image_path: String::new(),
            icon: None,
        }]
        .into();
        menu.catalog.feeds.details.insert(
            "geo.hivebedrock.network".into(),
            ServerDetails {
                logo_url: "https://cdn.example/hive.png".into(),
                ..Default::default()
            },
        );
        let badge = menu
            .featured_badge("geo.hivebedrock.network:19132")
            .unwrap();
        assert_eq!(
            (badge.image_url.as_str(), badge.name.as_str()),
            ("https://cdn.example/hive.png", "The Hive")
        );
        assert!(menu.featured_badge("play.example.net").is_none());
        menu.catalog.feeds.details.clear();
        assert!(menu.featured_badge("geo.hivebedrock.network").is_none());
    }
}
