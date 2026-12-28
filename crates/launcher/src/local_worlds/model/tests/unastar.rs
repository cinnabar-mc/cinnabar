//! Settings of Rust BDS worlds in the create and edit forms.

use super::*;
use crate::local_worlds::options::WorldOption as O;

/// The tabs a Rust BDS world can change; the rest stay dimmed.
const TABS: [Tab; 3] = [Tab::General, Tab::Advanced, Tab::Cheats];

fn available(menu: &WorldsMenu) -> Vec<Tab> {
    let view = menu.view();
    let tabs = Tab::ALL.iter().copied();
    tabs.filter(|tab| view.tab_available(*tab)).collect()
}

fn creating() -> WorldsMenu {
    let mut menu = WorldsMenu::default();
    menu.update(Input::BeginCreate);
    menu.update(Input::SetBackend(Backend::Unastar));
    menu
}

fn created(menu: &mut WorldsMenu) -> NewWorld {
    let effects = menu.update(Input::SubmitCreate);
    let [Effect::Create(new)] = effects.as_slice() else {
        panic!(
            "expected create, got {effects:?} and {:?}",
            menu.form_error()
        );
    };
    new.clone()
}

#[test]
fn a_new_rust_world_keeps_its_supported_choices() {
    let mut menu = creating();
    assert_eq!(available(&menu), TABS);
    for (id, value) in [
        (O::KeepInventory, 1),
        (O::SimulationDistance, 8),
        (O::StartingMap, 1),
        (O::PlayerPermissions, 2),
    ] {
        menu.update(Input::SetOption(id, value));
    }
    menu.update(Input::SetOptionText(O::GenerationThreads, "6".to_owned()));
    let new = created(&mut menu);
    assert_eq!(new.backend, Some(Backend::Unastar));
    for (id, value) in [
        (O::ActivateCheats, 1),
        (O::KeepInventory, 1),
        (O::SimulationDistance, 8),
        (O::GenerationThreads, 6),
        (O::StartingMap, 0),
        (
            O::PlayerPermissions,
            O::PlayerPermissions.definition().default,
        ),
        (O::Multiplayer, 0),
    ] {
        assert_eq!(new.options.get(id), value, "{id:?}");
    }
}

#[test]
fn a_creative_rust_world_may_turn_cheats_back_off() {
    let mut menu = creating();
    menu.update(Input::SetGameMode(GameMode::Creative));
    assert!(menu.create_form().options.enabled(O::ActivateCheats));
    menu.update(Input::SetOption(O::ActivateCheats, 0));
    assert!(!created(&mut menu).options.enabled(O::ActivateCheats));
}

#[test]
fn generation_threads_are_checked_only_for_the_server_that_has_them() {
    let mut menu = creating();
    menu.update(Input::SetOptionText(O::GenerationThreads, "65".to_owned()));
    assert!(menu.update(Input::SubmitCreate).is_empty());
    assert!(menu.form_error().is_some());
    menu.update(Input::SetBackend(Backend::Bds));
    menu.update(Input::SetOption(O::GenerationThreads, 6));
    let new = created(&mut menu);
    assert_eq!(new.options.get(O::GenerationThreads), 0);
    assert!(new.options.enabled(O::Multiplayer));
}

#[test]
fn a_saved_rust_world_edits_its_options() {
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(vec![World {
        backend: Backend::Unastar,
        ..world("id0", "Rust")
    }]));
    menu.update(Input::BeginEdit(0));
    assert_eq!(available(&menu), TABS);
    for tab in [Tab::Advanced, Tab::Cheats] {
        menu.update(Input::SelectTab(tab));
        assert_eq!(menu.view().tab, tab);
    }
    menu.update(Input::SetOption(O::ActivateCheats, 1));
    menu.update(Input::SetOption(O::GenerationThreads, 2));
    menu.update(Input::SetOption(O::Multiplayer, 0));
    let effects = menu.update(Input::SubmitEdit);
    let [Effect::Update { update, .. }] = effects.as_slice() else {
        panic!("expected an update, got {effects:?}");
    };
    let changes = update.options.as_ref().expect("changed options");
    assert_eq!(changes.get(O::ActivateCheats), Some(1));
    assert_eq!(changes.get(O::GenerationThreads), Some(2));
    assert_eq!(changes.get(O::Multiplayer), None);
}
