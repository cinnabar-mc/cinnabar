use super::super::{Content, SettingSection, sections, sidebar};
use crate::review_tests::paint;
use bridge::{Backend, GameMode};
use launcher::local_worlds::in_world::{Action, View};
use launcher::local_worlds::options::{WorldOption as O, WorldOptions};
use launcher::local_worlds::world::{Difficulty, World};
use launcher::menu::{MenuAction, MenuView};
use std::collections::HashMap;
use std::sync::Arc;

fn view(cheats: bool) -> MenuView {
    view_on(Backend::Bds, cheats)
}

fn view_on(backend: Backend, cheats: bool) -> MenuView {
    let mut options = WorldOptions::default();
    options.restore_cheats(cheats);
    let world = World {
        id: "0123456789abcdef".to_owned(),
        name: "Home".to_owned(),
        game_mode: GameMode::Survival,
        generator: Default::default(),
        difficulty: Difficulty::Normal,
        backend,
        seed: 1,
        options,
        options_unavailable: false,
        created_unix: 0,
        last_played_unix: 0,
        size_bytes: 0,
    };
    let mut view = MenuView::new(false, "Player".into());
    view.world_settings = View::of(&world).map(Arc::new);
    view
}

/// The actions the Game section's controls answer to, and its text.
fn painted(view: &MenuView) -> (Vec<MenuAction>, Vec<String>) {
    let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
        let mut content = Content {
            canvas,
            view,
            span: [0.0, 1000.0],
            column_width: 1000.0,
            y: 0.0,
            translate: &|_| None,
            nested: false,
        };
        sections::draw(&mut content, SettingSection::Game).unwrap();
    });
    let text = nodes
        .iter()
        .filter_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    (hits.into_iter().map(|(action, _)| action).collect(), text)
}

/// The Game section's interactive controls.
fn actions(view: &MenuView) -> Vec<MenuAction> {
    painted(view).0
}

/// A change the running server missed is explained at the top of the section.
#[test]
fn a_missed_change_is_explained() {
    let mut view = view(false);
    let missed = |view: &MenuView| {
        painted(view).1.iter().any(|text| {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .eq(super::MISSED.chars().filter(|c| !c.is_whitespace()))
        })
    };
    assert!(!missed(&view));
    let mut world = (**view.world_settings.as_ref().unwrap()).clone();
    world.missed = true;
    view.world_settings = Some(Arc::new(world));
    assert!(missed(&view));
}

/// Save failures are visible inside Game, where the restored setting can be tried again.
#[test]
fn a_save_failure_is_explained_inline() {
    let mut view = view(false);
    Arc::make_mut(view.world_settings.as_mut().unwrap()).error =
        Some("Couldn't save the world".into());
    let (_, text) = painted(&view);
    let text: String = text
        .concat()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(text.contains("Couldn'tsavethechange:Couldn'tsavetheworld"));
    assert!(text.contains("Trythesettingagain."));
    assert!(actions(&view).contains(&world(Action::Difficulty(Difficulty::Hard))));
}

fn world(action: Action) -> MenuAction {
    MenuAction::WorldSettings(action)
}

/// Live settings answer presses; settings fixed with the world and cheat rules without cheats do not.
#[test]
fn only_changeable_settings_take_presses() {
    let off = actions(&view(false));
    for live in [
        world(Action::GameMode(GameMode::Creative)),
        world(Action::Difficulty(Difficulty::Hard)),
        world(Action::Option(O::Pvp, 0)),
        world(Action::Option(O::ActivateCheats, 1)),
        world(Action::OptionField(O::RespawnRadius)),
        world(Action::Option(O::PlayerPermissions, 2)),
    ] {
        assert!(off.contains(&live), "{live:?} missing from {off:?}");
    }
    for fixed in [
        world(Action::Option(O::BonusChest, 1)),
        world(Action::Option(O::StartingMap, 1)),
        world(Action::Option(O::KeepInventory, 1)),
        world(Action::OptionField(O::RandomTickSpeed)),
        world(Action::OptionField(O::SimulationDistance)),
    ] {
        assert!(!off.contains(&fixed), "{fixed:?} took a press");
    }
    let on = actions(&view(true));
    assert!(on.contains(&world(Action::Option(O::KeepInventory, 1))));
    assert!(on.contains(&world(Action::OptionField(O::RandomTickSpeed))));
    assert!(on.contains(&world(Action::Option(O::ActivateCheats, 0))));
}

/// The sidebar lists Game only while the host plays their own world.
#[test]
fn the_sidebar_lists_game_only_in_the_hosts_world() {
    let game = MenuAction::SettingsSection(SettingSection::Game.definition().index);
    let listed = |view: &MenuView| {
        let (_, hits, _) = paint(HashMap::new(), |canvas| {
            sidebar::draw(canvas, view, [0.0, 0.0, 400.0, 4000.0], &|_| None, None).unwrap();
        });
        hits.iter().any(|(action, _)| *action == game)
    };
    assert!(listed(&view(false)));
    assert!(!listed(&MenuView::new(false, "Player".into())));
}

/// A running Rust BDS world shows and changes only the settings its server has.
#[test]
fn a_rust_bds_world_shows_its_own_settings() {
    let taken = actions(&view_on(Backend::Unastar, true));
    for id in [O::ActivateCheats, O::KeepInventory, O::Pvp] {
        let current = i32::from(id != O::KeepInventory);
        let press = world(Action::Option(id, 1 - current));
        assert!(taken.contains(&press), "{press:?} missing from {taken:?}");
    }
    assert!(taken.contains(&world(Action::OptionField(O::RandomTickSpeed))));
    let bds = painted(&view_on(Backend::Bds, true)).1;
    let rust = painted(&view_on(Backend::Unastar, true)).1;
    assert!(rust.len() < bds.len());
    assert!(!taken.iter().any(|action| matches!(
        action,
        MenuAction::WorldSettings(Action::Option(id, _) | Action::OptionField(id))
            if !id.supported_by(Backend::Unastar)
    )));
}
