//! Component updates preserve the controller's complete binding contract.

use super::*;
use std::sync::Arc;

#[test]
fn gamepad_helpers_hide_unbound_actions_and_retire_with_the_device() {
    let mut model = HudModel {
        hotbar_visible: true,
        gamepad: Some(HudGamepad {
            inventory: Some("inventory_button"),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut bindings = HudBindings::default();
    let data = bindings.update(&model, HudChanges::ALL);
    assert_eq!(
        data.global_value("#is_gamepad_tip"),
        Some(&Scalar::Bool(true))
    );
    let left = &data.collections["left_helper_collection"];
    let right = &data.collections["right_helper_collection"];
    assert_eq!(
        left.get(1).unwrap().values["#tooltip_visible"],
        Scalar::Bool(false)
    );
    assert_eq!(
        right.get(1).unwrap().values["#gamepad_button_icon"],
        Scalar::Text("textures/ui/inventory_button".into())
    );

    model.gamepad = None;
    let changes = HudChanges {
        hotbar: true,
        ..Default::default()
    };
    assert_eq!(*bindings.update(&model, changes), hud_data_source(&model));
}

#[test]
fn independent_updates_match_fresh_bindings_and_remove_retired_inputs() {
    let mut model = HudModel::default();
    let mut bindings = HudBindings::default();
    let initial = bindings.update(&model, HudChanges::ALL);
    assert_eq!(*initial, hud_data_source(&model));
    assert!(Arc::ptr_eq(
        &initial,
        &bindings.update(&model, HudChanges::default())
    ));
    for component in 0..HudChanges::ALL.components().len() {
        let changes = match component {
            0 => {
                model.survival_ui = true;
                model.xp_bar = true;
                model.level = 8;
                HudChanges {
                    status: true,
                    ..Default::default()
                }
            }
            1 => {
                model.hotbar = vec![HudSlot {
                    icon: Some(3),
                    count: 64,
                    selected: true,
                    durability: Some(0.5),
                    ..Default::default()
                }];
                model.offhand = Some(HudSlot::default());
                HudChanges {
                    hotbar: true,
                    ..Default::default()
                }
            }
            2 => {
                model.title = Some(HudTitle {
                    creation_id: 8,
                    title: "Title".into(),
                    subtitle: "Sub".into(),
                    born: 1.0,
                    ..Default::default()
                });
                model.actionbar = Some(Timed {
                    text: "Bar".into(),
                    born: 2.0,
                });
                model.tip = model.actionbar.clone();
                model.item_name = model.actionbar.clone();
                model.popup = model.actionbar.clone();
                model.jukebox_popup = model.actionbar.clone();
                HudChanges {
                    text: true,
                    ..Default::default()
                }
            }
            3 => {
                model.chat_visible = true;
                model.chat = vec![Timed {
                    text: "§kChat".into(),
                    born: 3.0,
                }];
                model.chat_lifetime = 10.0;
                HudChanges {
                    chat: true,
                    ..Default::default()
                }
            }
            4 => {
                model.sidebar = Some(Sidebar {
                    title: "Score".into(),
                    rows: vec![("Player".into(), "8".into())],
                });
                HudChanges {
                    sidebar: true,
                    ..Default::default()
                }
            }
            5 => {
                model.boss_bars = vec![BossBar {
                    name: "Boss".into(),
                    progress: 0.5,
                    color: "#ff0000".into(),
                    notches: 6,
                }];
                HudChanges {
                    boss_bars: true,
                    ..Default::default()
                }
            }
            6 => {
                model.player_position = Some("Position".into());
                model.days_played = Some("Days".into());
                model.text_background_alpha = 0.5;
                HudChanges {
                    text: true,
                    world_text: true,
                    ..Default::default()
                }
            }
            _ => unreachable!(),
        };
        assert_eq!(*bindings.update(&model, changes), hud_data_source(&model));
    }
    model.title = None;
    model.actionbar = None;
    model.popup = None;
    model.jukebox_popup = None;
    model.tip = None;
    model.item_name = None;
    model.chat_visible = false;
    model.sidebar = None;
    model.boss_bars.clear();
    model.player_position = None;
    model.days_played = None;
    assert_eq!(
        *bindings.update(
            &model,
            HudChanges {
                text: true,
                chat: true,
                sidebar: true,
                boss_bars: true,
                world_text: true,
                ..Default::default()
            }
        ),
        hud_data_source(&model)
    );
    assert_eq!(
        *initial,
        hud_data_source(&HudModel::default()),
        "old publications remain immutable"
    );
}

#[test]
fn status_updates_share_unaffected_collections_and_idle_data() {
    let mut model = HudModel {
        hotbar: vec![HudSlot::default(); 9],
        chat_visible: true,
        chat: vec![Timed {
            text: "Chat".into(),
            born: 0.0,
        }],
        ..Default::default()
    };
    let mut bindings = HudBindings::default();
    let before = bindings.update(&model, HudChanges::ALL);
    model.level = 12;
    let after = bindings.update(
        &model,
        HudChanges {
            status: true,
            ..Default::default()
        },
    );
    assert!(Arc::ptr_eq(&before.collections, &after.collections));
    assert!(Arc::ptr_eq(&before.factories, &after.factories));
    for name in ["hotbar_items", "chat_text_grid", "boss_bars"] {
        assert!(before.collections[name].shares(&after.collections[name]));
    }
    assert!(before.factories["chat_item_factory"].shares(&after.factories["chat_item_factory"]));
    let same = bindings.update(&model, HudChanges::default());
    assert!(Arc::ptr_eq(&after, &same));
}

#[test]
fn component_binding_names_are_disjoint() {
    let model = HudModel {
        title: Some(HudTitle::default()),
        actionbar: Some(Timed::default()),
        tip: Some(Timed::default()),
        item_name: Some(Timed::default()),
        popup: Some(Timed::default()),
        jukebox_popup: Some(Timed::default()),
        chat_visible: true,
        sidebar: Some(Sidebar::default()),
        player_position: Some(String::new()),
        days_played: Some(String::new()),
        ..Default::default()
    };
    let mut names = std::collections::BTreeSet::new();
    for write in HUD_PARTS {
        let mut part = DataSource::new();
        write(&mut part, &model, None);
        for (kind, keys) in [
            ("global", part.globals.keys().collect::<Vec<_>>()),
            ("collection", part.collections.keys().collect()),
            ("defaults", part.collection_defaults.keys().collect()),
            ("factory", part.factories.keys().collect()),
        ] {
            for key in keys {
                assert!(
                    names.insert((kind, key.clone())),
                    "shared component binding {key}"
                );
            }
        }
    }
}

#[test]
fn one_changed_line_preserves_adjacent_chat_and_sidebar_bags() {
    let mut model = HudModel {
        chat_visible: true,
        chat: vec![
            Timed {
                text: "chat".into(),
                born: 2.0
            };
            50
        ],
        sidebar: Some(Sidebar {
            title: "title".into(),
            rows: vec![("player".into(), "1".into()); 15],
        }),
        ..Default::default()
    };
    let mut bindings = HudBindings::default();
    let old = bindings.update(&model, HudChanges::ALL);
    model.chat[3].text = "edited".into();
    model.sidebar.as_mut().unwrap().rows[2].1 = "2".into();
    let new = bindings.update(
        &model,
        HudChanges {
            chat: true,
            sidebar: true,
            ..Default::default()
        },
    );
    assert_eq!(*new, hud_data_source(&model));
    for name in ["chat_text_grid", "scoreboard_players", "scoreboard_scores"] {
        assert!(Arc::ptr_eq(
            old.collections[name].row(0).unwrap(),
            new.collections[name].row(0).unwrap()
        ));
    }
    assert!(Arc::ptr_eq(
        old.factories["chat_item_factory"].row(4).unwrap(),
        new.factories["chat_item_factory"].row(4).unwrap()
    ));
}
