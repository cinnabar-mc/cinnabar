use {super::feeds::wait_catalog, super::*, launcher::menu::auth::AuthState};

#[test]
fn review_ui_account_changes_wake_catalog_without_repeated_poll_wakes() {
    let (wake, changes) = bounded(1);
    let mut snapshot = Snapshot {
        catalogs: CatalogSchedule::new(wake),
        ..Default::default()
    };
    let account = Account {
        state: CoreAuth::SignedIn,
        gamertag: Some("Alex".into()),
        xuid: None,
        verification_uri: None,
        user_code: None,
        reason: None,
    };
    snapshot.set_account(account.clone());
    assert_eq!(
        changes.try_recv(),
        Ok(()),
        "the first account must wake catalogs"
    );
    snapshot.set_account(account.clone());
    assert_eq!(
        changes.try_recv(),
        Err(crossbeam_channel::TryRecvError::Empty)
    );
    snapshot.set_account(Account {
        gamertag: Some("Steve".into()),
        ..account
    });
    assert_eq!(
        changes.try_recv(),
        Ok(()),
        "another identity must wake catalogs"
    );
    snapshot.retire_account_data();
    assert_eq!(changes.try_recv(), Ok(()), "sign-out must wake catalogs");
}

#[test]
fn review_ui_catalog_wait_handles_wakes_and_shutdown() {
    let (alive, stop) = bounded(0);
    let (wake, changes) = bounded(1);
    wake.try_send(()).unwrap();
    assert!(wait_catalog(&stop, &changes));
    drop(alive);
    assert!(!wait_catalog(&stop, &changes));
}

#[test]
fn tile_images_sort_into_button_layers() {
    let image = |id: &str| bridge::MessageImage {
        id: id.into(),
        url: String::new(),
        path: format!("/art/{id}.img"),
    };
    let message = Message {
        surface: "PlayButton".into(),
        banner: "New".into(),
        images: vec![
            image("background"),
            image("hoverForeground"),
            image("hover"),
        ],
        ..Message::default()
    };
    let home = Home {
        messages: vec![message],
        realm_invites: 2,
        ..Home::default()
    };
    let menu = menu_home(&home);
    let art = menu.play_art.expect("play art");
    assert_eq!(art.default_background, "/art/background.img");
    assert_eq!(art.hover_foreground, "/art/hoverForeground.img");
    assert_eq!(art.hover_background, "/art/hover.img");
    assert_eq!(art.banner, "New");
    assert_eq!(menu.realm_invites, 2);
}

#[test]
fn featured_servers_split_into_cards_and_details() {
    let server = FeaturedServer {
        name: "S".into(),
        player_count: Some(12_345),
        address: "a.test:19132".into(),
        news: "Update".into(),
        background: bridge::Artwork {
            url: "https://a.test/bg.png".into(),
            path: "/art/bg.img".into(),
        },
        screenshots: vec![
            bridge::Artwork {
                url: "https://a.test/s.png".into(),
                path: String::new(),
            },
            bridge::Artwork {
                url: "https://a.test/t.png".into(),
                path: "/art/t.img".into(),
            },
        ],
        ..FeaturedServer::default()
    };
    let (card, details) = featured_card(&server);
    assert_eq!(card.address, "a.test:19132");
    assert_eq!(details.news, "Update");
    assert_eq!(details.screenshots, vec!["/art/t.img".to_owned()]);
    assert_eq!(details.banner, "/art/bg.img");
    assert_eq!(details.player_count, Some(12_345));
}

#[test]
fn core_connect_stages_map_to_join_stages() {
    let progress = |stage| ConnectProgress {
        stage,
        packs_done: 1,
        packs_total: 2,
        received_bytes: 3,
        total_bytes: 4,
    };
    assert_eq!(
        join_stage(&progress(ConnectStage::Idle)),
        JoinStage::Connecting
    );
    assert_eq!(join_stage(&progress(ConnectStage::Realm)), JoinStage::Realm);
    assert_eq!(
        join_stage(&progress(ConnectStage::Connecting)),
        JoinStage::Connecting
    );
    assert_eq!(
        join_stage(&progress(ConnectStage::Packs)),
        JoinStage::Packs {
            done: 1,
            total: 2,
            received_bytes: 3,
            total_bytes: 4
        }
    );
}

#[test]
fn core_account_states_map_to_menu_sign_in_states() {
    let account = |state| Account {
        state,
        verification_uri: Some("https://aka.ms/remoteconnect".into()),
        user_code: Some("ABCD".into()),
        gamertag: None,
        xuid: None,
        reason: Some("expired".into()),
    };
    assert_eq!(auth_state(&account(CoreAuth::Offline)), None);
    assert_eq!(
        auth_state(&account(CoreAuth::SignedOut)),
        Some(AuthState::SignedOut)
    );
    assert_eq!(
        auth_state(&account(CoreAuth::AwaitingCode)),
        Some(AuthState::AwaitingCode {
            uri: "https://aka.ms/remoteconnect".into(),
            code: "ABCD".into()
        })
    );
    assert_eq!(
        auth_state(&account(CoreAuth::SignedIn)),
        Some(AuthState::Authenticated)
    );
    assert_eq!(
        auth_state(&account(CoreAuth::Failed)),
        Some(AuthState::Failed("expired".into()))
    );
}
/// Each build a rolling channel republishes under one version is announced once.
#[test]
fn successive_builds_of_one_version_each_announce_a_release() {
    let release = |published_at: &str| bridge::CinnabarRelease {
        channel: "nightly".into(),
        version: "0.1.19".into(),
        published_at: published_at.into(),
        build: 42,
    };
    let (first, second) = (
        release("2026-10-13T00:00:00.000Z"),
        release("2026-10-14T00:00:00.000Z"),
    );
    let mut seen = None;
    assert_eq!(new_release(&mut seen, Some(&first)), Some(&first));
    assert_eq!(new_release(&mut seen, Some(&first)), None);
    assert_eq!(new_release(&mut seen, None), None);
    assert_eq!(new_release(&mut seen, Some(&second)), Some(&second));
}

/// An account link without workers, and the sign-out queue that must stay open.
fn unpolled_account(snapshot: &Arc<Mutex<Snapshot>>) -> (LauncherAccount, Receiver<()>) {
    let (sign_out, requests) = bounded(1);
    let account = LauncherAccount {
        snapshot: Arc::clone(snapshot),
        sign_out,
        profile_refresh: crossbeam_channel::bounded(1).0,
        _alive: bounded(0).0,
        socket_dir: PathBuf::new(),
        message_reports: crossbeam_channel::unbounded().0,
        invites: crossbeam_channel::unbounded().0,
        realm_membership: tokio::sync::mpsc::unbounded_channel().0,
        realm_leave: tokio::sync::mpsc::unbounded_channel().0,
        invite_dismissals: crossbeam_channel::unbounded().0,
        cinnabar_rosters: crossbeam_channel::unbounded().0,
    };
    (account, requests)
}

/// The XUID must not wait for the profile, nor outlive the account it names.
#[test]
fn the_account_xuid_precedes_the_profile_and_ends_at_sign_out() {
    let snapshot = Arc::new(Mutex::new(Snapshot::default()));
    let (mut account, _requests) = unpolled_account(&snapshot);
    assert_eq!(account.account_xuid(), None);
    let report = |state, xuid: &str| {
        publish(&snapshot, |snapshot| {
            snapshot.set_account(Account {
                state,
                gamertag: None,
                xuid: Some(xuid.into()),
                verification_uri: None,
                user_code: None,
                reason: None,
            });
        });
    };
    for (state, xuid) in [
        (CoreAuth::SignedIn, ""),
        (CoreAuth::Failed, "2535400000000001"),
        (CoreAuth::SignedOut, "2535400000000001"),
    ] {
        report(state, xuid);
        assert_eq!(account.account_xuid(), None, "{state:?} names nobody");
    }
    report(CoreAuth::SignedIn, "2535400000000001");
    assert!(account.profile().is_none(), "the profile is still loading");
    assert_eq!(account.account_xuid().as_deref(), Some("2535400000000001"));
    assert!(account.sign_out());
    assert_eq!(account.account_xuid(), None);
}

#[test]
fn account_responses_from_before_sign_out_are_discarded() {
    let snapshot = Arc::new(Mutex::new(Snapshot::default()));
    let generation = auth_generation(&snapshot);
    let (mut account, _requests) = unpolled_account(&snapshot);
    assert!(account.sign_out());
    publish_account(&snapshot, generation, |snapshot| {
        snapshot.realms = Some(Vec::new());
        snapshot.friends = Some(Vec::new());
    });
    let retained = snapshot.lock().unwrap();
    assert!(retained.realms.is_none() && retained.friends.is_none());
}

#[test]
fn home_counts_and_messages_include_only_available_inbox_categories() {
    let home: Home = serde_json::from_value(serde_json::json!({
        "inbox": {"unread": 9, "categories": [
            {"type": "News", "unread": 2},
            {"type": "Feedback", "unread": 3},
            {"type": "RemovedCategory", "unread": 4}
        ]},
        "messages": [
            {"surface": "InboxMessage", "category": "Feedback", "instance_id": "kept"},
            {"surface": "InboxMessage", "category": "RemovedCategory", "instance_id": "removed"}
        ]
    }))
    .unwrap();
    let menu = menu_home(&home);
    assert_eq!(menu.inbox_unread, 5);
    assert_eq!(menu.inbox_counts.get(&3), Some(&3));
    assert_eq!(menu.inbox.len(), 1);
    assert_eq!(menu.inbox[0].instance_id, "kept");
}
