//! Gameplay HUD changes refresh incrementally to what a full rebind builds.

use json_ui::vanilla::Reference;
use json_ui::{
    BossBar, Catalog, Context, HudModel, HudSlot, HudTitle, Sidebar, Timed, hud_context,
    hud_data_source,
};

use super::{Change, Pair, Rng, ancestor_of_subtree};
use crate::support::{self, java_pack};

fn vanilla_hud() -> Option<Catalog> {
    let vanilla = support::vanilla_pack().join("ui");
    if !vanilla.is_dir() {
        return None;
    }
    let mut catalog = Catalog::load_dir(&vanilla).unwrap();
    let java = java_pack::files();
    catalog.apply_pack(
        java.iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
    );
    Some(catalog)
}

fn lobby() -> HudModel {
    HudModel {
        survival_ui: true,
        hotbar_visible: true,
        xp_bar: true,
        level: 3,
        exp_progress: 0.4,
        chat_visible: true,
        chat_lifetime: 10.0,
        chat_background_opacity: 0.5,
        hotbar: (0..9)
            .map(|index| HudSlot {
                icon: Some(index),
                count: 1,
                selected: index == 0,
                durability: None,
                ..Default::default()
            })
            .collect(),
        sidebar: Some(Sidebar {
            title: "Lobby".into(),
            rows: (0..15)
                .map(|row| (format!("Stat {row}"), (row * 3).to_string()))
                .collect(),
        }),
        text_background_alpha: 0.5,
        ..HudModel::default()
    }
}

/// One random gameplay change to `model` at `now` seconds.
fn mutate(model: &mut HudModel, rng: &mut Rng, now: f64) -> &'static str {
    match rng.below(14) {
        0..=3 => {
            model.chat.push(Timed {
                text: format!("§7[Member] §fPlayer{}: hi {now}", rng.below(40)),
                born: now,
            });
            model.chat.retain(|line| line.born > now - 10.0);
            let excess = model.chat.len().saturating_sub(50);
            model.chat.drain(..excess);
            "chat line"
        }
        4 | 5 => {
            let sidebar = model.sidebar.get_or_insert_with(Sidebar::default);
            match rng.below(4) {
                0 if !sidebar.rows.is_empty() => {
                    sidebar.rows.remove(rng.below(sidebar.rows.len()));
                    "score row removed"
                }
                1 => {
                    sidebar.rows.push((format!("New {now}"), "0".into()));
                    "score row added"
                }
                _ if !sidebar.rows.is_empty() => {
                    let row = rng.below(sidebar.rows.len());
                    sidebar.rows[row].1 = rng.below(1000).to_string();
                    "score row changed"
                }
                _ => "score unchanged",
            }
        }
        6 => {
            model.title = rng.chance(70).then(|| HudTitle {
                creation_id: now.to_bits(),
                title: format!("§6Round {}", rng.below(9)),
                subtitle: if rng.chance(50) {
                    "go".into()
                } else {
                    String::new()
                },
                fade_in: 0.5,
                stay: 3.5,
                fade_out: 1.0,
                born: now,
            });
            "title"
        }
        7 => {
            model.actionbar = rng.chance(80).then(|| Timed {
                text: format!("Online: {} | Ping: {}ms", rng.below(300), rng.below(90)),
                born: now,
            });
            "actionbar"
        }
        8 => {
            match rng.below(3) {
                0 if model.boss_bars.len() < 3 => model.boss_bars.push(BossBar {
                    name: format!("Boss {now}"),
                    progress: 0.5,
                    color: "#aa00aa".into(),
                    notches: 6,
                }),
                1 if !model.boss_bars.is_empty() => {
                    model.boss_bars.pop();
                }
                _ => {
                    if let Some(bar) = model.boss_bars.first_mut() {
                        bar.progress = rng.below(100) as f64 / 100.0;
                    }
                }
            }
            "boss bars"
        }
        9 => {
            let slot = rng.below(9);
            let selected = rng.below(9);
            for (index, item) in model.hotbar.iter_mut().enumerate() {
                item.selected = index == selected;
            }
            model.hotbar[slot].count = rng.below(64) as u32;
            model.hotbar[slot].icon = (model.hotbar[slot].count > 0).then_some(slot);
            "hotbar"
        }
        10 => {
            match rng.below(5) {
                0 => model.chat_visible = !model.chat_visible,
                1 => model.hotbar_visible = !model.hotbar_visible,
                2 => model.survival_ui = !model.survival_ui,
                3 => model.sidebar = model.sidebar.take().xor(Some(lobby().sidebar.unwrap())),
                _ => model.paper_doll = !model.paper_doll,
            }
            "visibility"
        }
        11 => {
            model.level = rng.below(40) as u32;
            model.exp_progress = rng.below(100) as f64 / 100.0;
            model.xp_bar = rng.chance(90);
            "experience"
        }
        12 => {
            model.item_name = rng.chance(60).then(|| Timed {
                text: format!("Sword {}", rng.below(5)),
                born: now,
            });
            model.player_position = rng
                .chance(30)
                .then(|| format!("Position: {}, 64, 0", rng.below(500)));
            "item name"
        }
        _ => "unchanged",
    }
}

#[test]
fn random_hud_refreshes_match_full_rebinds() {
    let Some(catalog) = vanilla_hud() else {
        return;
    };
    let mut pair = Pair::new(
        &catalog,
        Reference::HudHudScreen.as_str(),
        hud_context(&Context::desktop()),
    );
    let mut model = lobby();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    pair.refresh(hud_data_source(&model), "initial");
    for step in 0..400 {
        let now = 1.0 + step as f64 * 0.25;
        let kind = mutate(&mut model, &mut rng, now);
        pair.refresh(hud_data_source(&model), &format!("step {step}: {kind}"));
    }
}

/// A chat line rebuilds only the chat, a score only the sidebar, a title only
/// its factory, once the screen has settled.
#[test]
fn hud_changes_rebuild_only_their_subtree() {
    let Some(catalog) = vanilla_hud() else {
        return;
    };
    let mut pair = Pair::new(
        &catalog,
        Reference::HudHudScreen.as_str(),
        hud_context(&Context::desktop()),
    );
    let mut model = lobby();
    for settle in 0..2 {
        model.chat.push(Timed {
            text: format!("settle {settle}"),
            born: 0.0,
        });
        pair.refresh(hud_data_source(&model), "settle");
    }
    // A control the last refresh created settles on the next.
    pair.refresh(hud_data_source(&model), "settle");
    let idle = pair.refresh(hud_data_source(&model), "idle");
    assert!(
        idle.rebuilt.is_empty(),
        "an unchanged refresh rebuilt {:?}",
        idle.rebuilt
    );
    let total = Pair::new(
        &catalog,
        Reference::HudHudScreen.as_str(),
        hud_context(&Context::desktop()),
    )
    .refresh(hud_data_source(&model), "cold")
    .placed;
    let changes: [Change<HudModel>; 3] = [
        ("chat", "chat", |model| {
            model.chat.push(Timed {
                text: "new line".into(),
                born: 1.0,
            });
        }),
        ("score", "sidebar", |model| {
            model.sidebar.as_mut().unwrap().rows[4].1 = "999".into();
        }),
        ("title", "hud_title_text", |model| {
            model.title = Some(HudTitle {
                title: "Round 2".into(),
                fade_in: 0.5,
                stay: 3.0,
                fade_out: 1.0,
                born: 2.0,
                ..HudTitle::default()
            });
        }),
    ];
    for (name, subtree, change) in changes {
        change(&mut model);
        let touched = pair.refresh(hud_data_source(&model), name);
        let paths = &touched.rebuilt;
        assert!(!paths.is_empty(), "{name}: nothing rebuilt");
        // The chat stack restacks its visible lines, so a chat change legitimately
        // places more than a score or title change; half the screen is the bound.
        assert!(
            touched.placed * 2 < total,
            "{name}: placed {} of {total} controls",
            touched.placed
        );
        let outside: Vec<_> = paths
            .iter()
            .filter(|path| !path.contains(subtree) && !ancestor_of_subtree(paths, path, subtree))
            .collect();
        assert!(
            outside.is_empty(),
            "{name} rebuilt outside {subtree}: {outside:?}"
        );
        // The next refresh settles what the change created, then nothing rebuilds.
        pair.refresh(hud_data_source(&model), name);
        let idle = pair.refresh(hud_data_source(&model), name);
        assert!(
            idle.rebuilt.is_empty(),
            "{name}: settled refresh rebuilt {:?}",
            idle.rebuilt
        );
        assert_eq!(idle.placed, 0, "{name}: an unchanged tree placed controls");
    }
}
