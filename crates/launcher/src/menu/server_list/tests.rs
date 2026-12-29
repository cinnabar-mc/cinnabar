use super::*;
use crate::menu::{
    ServerDetails,
    settings_options::{SettingId, SettingsOptions},
};
use serde_json::json;

#[test]
fn moving_sections_retains_other_sections_and_does_not_save_a_noop() {
    use ServerGroup::{Creator, Featured, Saved};
    let mut prefs = ServerListPreferences::default();
    assert_eq!(prefs.order(), [Saved, Featured, Creator]);
    assert!(prefs.apply(ServerListAction::MoveBefore(Creator, Some(Saved))));
    assert_eq!(prefs.order(), [Creator, Saved, Featured]);
    assert!(prefs.apply(ServerListAction::MoveBefore(Creator, None)));
    assert_eq!(prefs.order(), [Saved, Featured, Creator]);
    assert!(!prefs.apply(ServerListAction::MoveBefore(Saved, Some(Featured))));
    assert!(!prefs.apply(ServerListAction::MoveBefore(Saved, Some(Saved))));
    assert!(prefs.apply(ServerListAction::MoveBefore(Featured, None)));
    assert_eq!(prefs.order(), [Saved, Creator, Featured]);
    assert!(!prefs.apply(ServerListAction::MoveBefore(Featured, None)));
}

#[test]
fn server_list_visibility_and_order_survive_a_settings_round_trip() {
    let mut settings = SettingsOptions::default();
    settings.apply_server_list(ServerListAction::Toggle(ServerGroup::Featured));
    settings.apply_server_list(ServerListAction::MoveBefore(ServerGroup::Saved, None));
    let loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(
        loaded.server_list().order(),
        [
            ServerGroup::Featured,
            ServerGroup::Creator,
            ServerGroup::Saved
        ]
    );
    assert!(loaded.server_list().collapsed(ServerGroup::Featured));
    assert!(!loaded.server_list().collapsed(ServerGroup::Creator));
    assert!(!loaded.server_list().collapsed(ServerGroup::Saved));
}

#[test]
fn saved_orders_including_the_previous_default_are_preserved() {
    use ServerGroup::{Creator, Featured, Saved};
    for order in [[Featured, Creator, Saved], [Creator, Saved, Featured]] {
        let bytes = serde_json::to_vec(&json!({
            "server_list": {"order": order.map(ServerGroup::key)}
        }))
        .unwrap();
        let loaded = SettingsOptions::decode(&bytes).unwrap();
        assert_eq!(loaded.server_list().order(), order);
    }
}

#[test]
fn absent_orders_put_saved_servers_first() {
    use ServerGroup::{Creator, Featured, Saved};
    assert_eq!(
        SettingsOptions::default().server_list().order(),
        [Saved, Featured, Creator]
    );
    for bytes in [b"{}".as_slice(), br#"{"server_list":{}}"#.as_slice()] {
        let loaded = SettingsOptions::decode(bytes).unwrap();
        assert_eq!(loaded.server_list().order(), [Saved, Featured, Creator]);
    }
}

#[test]
fn legacy_settings_expand_all_groups_and_invalid_order_keeps_every_group() {
    let loaded = SettingsOptions::decode(br#"{"values":{"gamma":40}}"#).unwrap();
    assert_eq!(loaded.server_list().order(), ServerGroup::ALL);
    for group in ServerGroup::ALL {
        assert!(!loaded.server_list().collapsed(group));
    }
    let loaded =
        SettingsOptions::decode(br#"{"server_list":{"order":["saved","saved","creator"]}}"#)
            .unwrap();
    assert_eq!(loaded.server_list().order(), ServerGroup::ALL);
}

/// Loads a settings file whose other choices show whether the whole file was reset.
fn load(server_list: Value) -> ServerListPreferences {
    let file = json!({
        "values": { SettingId::Gamma.name(): 40 },
        "server_list": server_list,
    });
    let loaded = SettingsOptions::decode(&serde_json::to_vec(&file).unwrap()).unwrap();
    assert_eq!(loaded.value(SettingId::Gamma), 40, "{file}");
    loaded.server_list().clone()
}

fn ids(preferences: &ServerListPreferences) -> Vec<&str> {
    let sections = preferences.sections.iter();
    sections.map(|section| section.id.as_str()).collect()
}

/// The strict arrays shipped clients read; an unreadable one resets their whole file.
#[derive(Deserialize)]
struct Shipped {
    order: [String; 3],
    collapsed: [bool; 3],
}

#[test]
fn legacy_files_upgrade_and_stay_readable_by_the_clients_that_wrote_them() {
    use ServerGroup::{Creator, Featured, Saved};
    let mut preferences = load(json!({
        "order": ["creator", "saved", "featured"],
        "collapsed": [true, false, false],
        "pinned_catalog": ["pinned.test"],
    }));
    assert_eq!(preferences.order(), [Creator, Saved, Featured]);
    assert!(preferences.collapsed(Featured));
    assert!(!preferences.collapsed(Creator) && !preferences.collapsed(Saved));
    assert!(preferences.catalog_pinned("pinned.test"));

    preferences.apply(ServerListAction::Toggle(Saved));
    preferences.apply(ServerListAction::MoveBefore(Featured, Some(Saved)));
    let saved = serde_json::to_value(&preferences).unwrap();
    assert_eq!(load(saved.clone()), preferences);
    let shipped = Shipped::deserialize(&saved).unwrap();
    assert_eq!(shipped.order, ["creator", "featured", "saved"]);
    assert_eq!(shipped.collapsed, [true, false, true]);
}

#[test]
fn sections_from_a_newer_client_keep_their_place_without_reaching_the_legacy_arrays() {
    use ServerGroup::{Creator, Featured, Saved};
    let mut preferences = load(json!({
        "order": ["saved", "featured", "creator"],
        "collapsed": [false, false, false],
        "sections": [
            {"id": "creator", "collapsed": true},
            {"id": "popular", "collapsed": true, "layout": "grid"},
            {"id": "saved", "collapsed": false},
            {"id": "featured", "collapsed": false},
        ],
    }));
    assert_eq!(preferences.order(), [Creator, Saved, Featured]);
    assert!(preferences.collapsed(Creator));
    preferences.apply(ServerListAction::MoveBefore(Featured, Some(Saved)));
    assert_eq!(
        ids(&preferences),
        ["creator", "popular", "featured", "saved"]
    );
    let saved = serde_json::to_value(&preferences).unwrap();
    assert_eq!(saved["sections"][1]["collapsed"], true);
    let shipped = Shipped::deserialize(&saved).unwrap();
    assert_eq!(shipped.order, ["creator", "featured", "saved"]);
}

#[test]
fn partial_and_repeated_sections_fill_in_after_their_default_predecessor() {
    for (stored, expected) in [
        (json!([]), ["saved", "featured", "creator"]),
        (
            json!([{"id": "featured"}]),
            ["saved", "featured", "creator"],
        ),
        (
            json!([{"id": "creator"}, {"id": "saved"}]),
            ["creator", "saved", "featured"],
        ),
        (
            json!([{"id": "creator"}, {"id": "saved"}, {"id": "creator"}]),
            ["creator", "saved", "featured"],
        ),
    ] {
        assert_eq!(
            ids(&load(json!({ "sections": stored }))),
            expected,
            "{stored}"
        );
    }
    let collapsed_only = load(json!({"collapsed": [true, false, false]}));
    assert!(collapsed_only.collapsed(ServerGroup::Featured));
}

#[test]
fn sections_added_later_join_a_players_order_at_their_default_place() {
    let defaults = ["saved", "popular", "partners", "featured", "creator"];
    for (order, expected) in [
        (["saved", "featured", "creator"], defaults),
        (
            ["creator", "featured", "saved"],
            ["creator", "featured", "saved", "popular", "partners"],
        ),
        (
            ["featured", "saved", "creator"],
            ["featured", "saved", "popular", "partners", "creator"],
        ),
    ] {
        let mut preferences = load(json!({ "order": order, "collapsed": [false, true, false] }));
        insert_missing(&mut preferences.sections, defaults, |_| false);
        assert_eq!(ids(&preferences), expected);
        assert!(preferences.collapsed(ServerGroup::Creator));
        assert!(!preferences.collapsed(ServerGroup::Saved));
    }
}

#[test]
fn unreadable_server_list_values_never_reset_other_settings() {
    for stored in [
        json!(null),
        json!(7),
        json!([]),
        json!({"order": ["saved", "featured", "creator", "popular"], "collapsed": [true, true]}),
        json!({"order": ["saved", 3], "collapsed": "all", "pinned_catalog": 7}),
        json!({"sections": {"id": "saved"}}),
        json!({"sections": [4, {"collapsed": true}, {"id": 9}]}),
    ] {
        assert_eq!(load(stored.clone()).order(), ServerGroup::ALL, "{stored}");
    }
}

/// JSON the parser refuses to build, such as nesting past its depth limit, stays inside the
/// server list field that holds it.
#[test]
fn a_server_list_the_parser_rejects_never_resets_a_loaded_settings_file() {
    use ServerGroup::{Creator, Featured, Saved};
    let deep = format!("{}{}", "[".repeat(130), "]".repeat(130));
    let order = r#""order":["creator","saved","featured"]"#;
    let root = crate::test_support::scratch("server-list-depth").user_config_root;
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join(crate::menu::settings_options::SETTINGS_FILE);
    for (stored, expected) in [
        (deep.clone(), ServerGroup::ALL),
        (format!(r#"{{"order":{deep}}}"#), ServerGroup::ALL),
        ("1e999".to_owned(), ServerGroup::ALL),
        (
            format!(r#"{{{order},"sections":{deep}}}"#),
            [Creator, Saved, Featured],
        ),
        (
            format!(r#"{{{order},"later":{deep}}}"#),
            [Creator, Saved, Featured],
        ),
        (
            format!(r#"{{{order},"later":"\ud800"}}"#),
            [Creator, Saved, Featured],
        ),
    ] {
        let file = format!(r#"{{"values":{{"gamma":40}},"server_list":{stored}}}"#);
        std::fs::write(&path, &file).unwrap();
        let loaded = SettingsOptions::load(&path);
        assert_eq!(loaded.value(SettingId::Gamma), 40, "{file}");
        assert_eq!(loaded.server_list().order(), expected, "{file}");
    }
}

#[test]
fn a_move_that_changes_no_known_order_leaves_unknown_sections_in_place() {
    use ServerGroup::{Creator, Featured, Saved};
    let stored = ["saved", "popular", "featured", "creator", "partners"];
    let mut preferences = load(json!({
        "sections": stored.map(|id| json!({ "id": id })),
    }));
    for (group, before) in [
        (Saved, Some(Featured)),
        (Featured, Some(Creator)),
        (Creator, None),
        (Creator, Some(Creator)),
    ] {
        assert!(
            !preferences.apply(ServerListAction::MoveBefore(group, before)),
            "{group:?} before {before:?}"
        );
        assert_eq!(ids(&preferences), stored);
    }
    assert!(preferences.apply(ServerListAction::MoveBefore(Saved, Some(Creator))));
    assert_eq!(preferences.order(), [Featured, Saved, Creator]);
}

#[test]
fn section_steps_pass_one_listed_neighbour_and_skip_empty_sections() {
    use SectionStep::{Down, Up};
    use ServerGroup::{Creator, Featured, Saved};
    let mut preferences = ServerListPreferences::default();
    let listed = [Featured, Creator];
    assert_eq!(Up.action(Featured, &listed), None);
    assert_eq!(Down.action(Creator, &listed), None);
    assert_eq!(Down.action(Saved, &listed), None);
    assert!(preferences.apply(Down.action(Featured, &listed).unwrap()));
    assert_eq!(preferences.order(), [Saved, Creator, Featured]);
    assert!(preferences.apply(Up.action(Featured, &[Creator, Featured]).unwrap()));
    assert_eq!(preferences.order(), [Saved, Featured, Creator]);
    assert!(preferences.apply(Down.action(Saved, &[Saved, Featured, Creator]).unwrap()));
    assert_eq!(preferences.order(), [Featured, Saved, Creator]);
}

fn view(saved: &[&str], featured: &[&str], creator: &[&str]) -> MenuView {
    let mut view = MenuView::new(true, "Fixture".into());
    view.servers = saved
        .iter()
        .map(|name| SavedServer {
            name: (*name).into(),
            address: (*name).into(),
            favorite: false,
            last_joined_unix: 0,
        })
        .collect();
    view.featured = creator
        .iter()
        .chain(featured)
        .map(|name| MenuServerCard {
            name: (*name).into(),
            address: (*name).into(),
            caption: String::new(),
            image_path: String::new(),
            icon: None,
        })
        .collect();
    for name in creator {
        let details = ServerDetails {
            group: "creator".into(),
            ..Default::default()
        };
        view.feeds.details.insert((*name).into(), details);
    }
    view
}

#[test]
fn the_default_row_is_the_first_saved_server_then_featured_and_ignores_order_and_pins() {
    use ServerGroup::{Creator, Featured, Saved};
    let mut all = view(&["home", "other"], &["organic"], &["studio"]);
    all.servers[1].favorite = true;
    let options = std::sync::Arc::make_mut(&mut all.settings_options);
    options.apply_server_list(ServerListAction::MoveBefore(Creator, Some(Saved)));
    assert_eq!(all.server_rows().shown(), Some(ServerRow::new(Saved, 0)));
    let catalog = view(&[], &["organic"], &["studio"]);
    assert_eq!(
        catalog.server_rows().shown(),
        Some(ServerRow::new(Featured, 1))
    );
    let creators = view(&[], &[], &["studio"]);
    assert_eq!(
        creators.server_rows().shown(),
        Some(ServerRow::new(Creator, 0))
    );
    assert_eq!(view(&[], &[], &[]).server_rows().shown(), None);
}

#[test]
fn a_section_barred_from_auto_selection_shows_only_once_picked() {
    use ServerGroup::{Creator, Featured};
    let mut view = view(&[], &["sponsor"], &["studio"]);
    let organic = |group: ServerGroup| group != Featured;
    assert_eq!(
        view.server_rows().first_row(organic),
        Some(ServerRow::new(Creator, 0))
    );
    view.feeds.details.clear();
    assert_eq!(view.server_rows().first_row(organic), None);
    view.feeds.select(ServerRow::new(Featured, 1));
    assert_eq!(
        view.server_rows().shown(),
        Some(ServerRow::new(Featured, 1))
    );
}

#[test]
fn a_picked_row_that_is_no_longer_listed_gives_way_to_the_default() {
    use ServerGroup::{Creator, Featured, Saved};
    let mut view = view(&["home"], &["organic"], &["studio"]);
    for stale in [
        ServerRow::new(Saved, 1),
        ServerRow::new(Featured, 0),
        ServerRow::new(Creator, 1),
        ServerRow::new(Creator, 2),
    ] {
        view.feeds.select(stale);
        assert_eq!(view.server_rows().shown(), Some(ServerRow::new(Saved, 0)));
    }
    assert_eq!(
        view.server_rows().find_catalog(Featured, "studio"),
        Some(ServerRow::new(Creator, 0)),
        "a pick follows its server into another section"
    );
    assert_eq!(view.server_rows().find_catalog(Saved, "home"), None);
}
