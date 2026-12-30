//! Resource and behaviour pack handling of the worlds menu: editing a saved world and creating one.

use super::*;
use crate::local_worlds::packs::{PackFile, PackKind, StagedPack, WorldPack, WorldPacks};

fn pack(id: &str) -> WorldPack {
    WorldPack {
        id: id.to_owned(),
        version: [1, 0, 0],
        name: id.to_owned(),
        description: String::new(),
        subpacks: vec![],
        subpack: None,
        external: false,
    }
}

/// A menu editing a BDS world whose resource list is `a`, `b`.
fn editing_packs() -> WorldsMenu {
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(vec![World {
        backend: Backend::Bds,
        ..world("id0", "Home")
    }]));
    assert_eq!(
        menu.update(Input::BeginEdit(0)),
        vec![Effect::LoadPacks("id0".to_owned())]
    );
    menu.apply(Event::Packs {
        id: "id0".to_owned(),
        packs: WorldPacks {
            resource: vec![pack("a"), pack("b")],
            ..WorldPacks::default()
        },
    });
    menu
}

#[test]
fn pack_tabs_open_only_for_a_bds_world() {
    let mut menu = editing_packs();
    menu.update(Input::SelectTab(Tab::ResourcePacks));
    assert_eq!(menu.view().tab, Tab::ResourcePacks);
    assert!(menu.view().tab_available(Tab::Experiments));

    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SelectTab(Tab::BehaviourPacks));
    assert_eq!(
        menu.view().tab,
        Tab::General,
        "Dragonfly worlds have no packs"
    );
    menu.update(Input::Back);
    menu.update(Input::BeginCreate);
    menu.update(Input::SelectTab(Tab::ResourcePacks));
    assert_eq!(
        menu.view().tab,
        Tab::ResourcePacks,
        "a BDS world shows the tab before it exists"
    );
}

#[test]
fn pack_edits_hold_the_form_until_the_worker_answers() {
    let mut menu = editing_packs();
    let effects = menu.update(Input::MovePack(PackKind::Resource, 1, true));
    assert_eq!(
        effects,
        vec![Effect::MovePack {
            id: "id0".to_owned(),
            kind: PackKind::Resource,
            pack: "b".to_owned(),
            to: 0,
        }]
    );
    assert!(menu.busy());
    assert!(
        menu.update(Input::RemovePack(PackKind::Resource, 0))
            .is_empty()
    );
    menu.apply(Event::PackFailed {
        id: "id0".to_owned(),
        message: "world is open".to_owned(),
    });
    assert!(menu.apply(Event::Listed(menu.worlds().to_vec())).is_empty());
    assert!(!menu.busy());
    assert_eq!(menu.view().pack_error.as_deref(), Some("world is open"));
    assert_eq!(menu.view().packs.unwrap().resource.len(), 2);

    let effects = menu.update(Input::RemovePack(PackKind::Resource, 0));
    assert_eq!(
        effects,
        vec![Effect::RemovePack {
            id: "id0".to_owned(),
            kind: PackKind::Resource,
            pack: "a".to_owned(),
        }]
    );
    assert_eq!(
        menu.view().pack_error,
        None,
        "a new request clears the error"
    );
}

#[test]
fn pack_moves_stop_at_the_ends_and_other_worlds_answers_are_ignored() {
    let mut menu = editing_packs();
    assert!(
        menu.update(Input::MovePack(PackKind::Resource, 0, true))
            .is_empty()
    );
    assert!(
        menu.update(Input::MovePack(PackKind::Resource, 1, false))
            .is_empty()
    );
    assert!(
        menu.update(Input::RemovePack(PackKind::Resource, 9))
            .is_empty()
    );
    assert!(!menu.busy());
    menu.apply(Event::Packs {
        id: "other".to_owned(),
        packs: WorldPacks::default(),
    });
    assert_eq!(menu.view().packs.unwrap().resource.len(), 2);
    assert_eq!(
        menu.update(Input::AddPack(PackKind::Behaviour)),
        vec![Effect::AddPack {
            id: "id0".to_owned(),
            kind: PackKind::Behaviour,
        }]
    );
}

fn staged(kind: PackKind, file: &str, id: &str) -> StagedPack {
    StagedPack {
        file: PackFile {
            kind,
            path: file.into(),
            subpack: None,
        },
        pack: pack(id),
        contents: Default::default(),
    }
}

fn ids(menu: &WorldsMenu, kind: PackKind) -> Vec<String> {
    menu.view()
        .packs
        .expect("the create tabs always list")
        .list(kind)
        .iter()
        .map(|pack| pack.id.clone())
        .collect()
}

#[test]
fn packs_chosen_while_creating_ride_with_the_new_world() {
    use PackKind::{Behaviour, Resource};
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginCreate);
    menu.update(Input::SelectTab(Tab::ResourcePacks));
    assert_eq!(menu.view().tab, Tab::ResourcePacks);
    assert!(ids(&menu, Resource).is_empty());

    assert_eq!(
        menu.update(Input::AddPack(Resource)),
        vec![Effect::StagePack(Resource, menu.packs.form())]
    );
    assert!(menu.busy(), "the form waits for the file to be read");
    menu.apply(Event::PackStaged(menu.packs.form(), None));
    assert!(!menu.busy(), "a cancelled dialog changes nothing");
    assert!(ids(&menu, Resource).is_empty());

    menu.apply(Event::PackStageFailed(
        menu.packs.form(),
        "Not a pack".to_owned(),
    ));
    assert_eq!(menu.view().pack_error.as_deref(), Some("Not a pack"));

    for (kind, file, id) in [
        (Resource, "a.mcpack", "a"),
        (Resource, "b.mcpack", "b"),
        (Behaviour, "c.mcpack", "c"),
    ] {
        menu.update(Input::AddPack(kind));
        menu.apply(Event::PackStaged(
            menu.packs.form(),
            Some(staged(kind, file, id)),
        ));
    }
    assert!(menu.view().pack_error.is_none());
    assert_eq!(
        ids(&menu, Resource),
        ["b", "a"],
        "a new pack leads its list"
    );
    menu.apply(Event::PackStaged(
        menu.packs.form(),
        Some(staged(Resource, "a2.mcpack", "a")),
    ));
    assert_eq!(
        ids(&menu, Resource),
        ["a", "b"],
        "the same pack is replaced"
    );

    assert!(menu.update(Input::MovePack(Resource, 0, false)).is_empty());
    assert_eq!(ids(&menu, Resource), ["b", "a"]);
    assert!(menu.update(Input::MovePack(Resource, 0, true)).is_empty());
    assert!(menu.update(Input::MovePack(Resource, 1, false)).is_empty());
    assert_eq!(ids(&menu, Resource), ["b", "a"], "the ends stay put");
    assert_eq!(ids(&menu, Behaviour), ["c"]);

    menu.update(Input::SetName("Fresh".to_owned()));
    let effects = menu.update(Input::SubmitCreate);
    let [Effect::Create(new_world)] = effects.as_slice() else {
        panic!("expected one create effect, got {effects:?}");
    };
    let installs: Vec<_> = new_world
        .packs
        .iter()
        .map(|file| file.path.to_str().unwrap())
        .collect();
    assert_eq!(
        installs,
        ["a2.mcpack", "c.mcpack", "b.mcpack"],
        "installed last to first, so each list's first pack ends first"
    );
}

#[test]
fn switching_to_rust_bds_excludes_staged_bds_packs() {
    let mut menu = loaded(&[]);
    menu.update(Input::BeginCreate);
    menu.update(Input::SelectTab(Tab::ResourcePacks));
    assert_eq!(menu.view().tab, Tab::ResourcePacks);
    menu.update(Input::AddPack(PackKind::Resource));
    menu.apply(Event::PackStaged(
        menu.packs.form(),
        Some(staged(PackKind::Resource, "a.mcpack", "a")),
    ));
    menu.update(Input::SetBackend(Backend::Unastar));
    assert_eq!(menu.view().tab, Tab::General);
    assert!(menu.update(Input::AddPack(PackKind::Resource)).is_empty());
    menu.update(Input::SetBackend(Backend::Bds));
    assert_eq!(ids(&menu, PackKind::Resource), ["a"]);
    menu.update(Input::SetBackend(Backend::Unastar));
    let effects = menu.update(Input::SubmitCreate);
    let [Effect::Create(spec)] = effects.as_slice() else {
        panic!("expected create, got {effects:?}");
    };
    assert_eq!(spec.backend, Some(Backend::Unastar));
    assert!(spec.packs.is_empty());
}

#[test]
fn staged_packs_are_dropped_with_the_screen() {
    use PackKind::Resource;
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginCreate);
    menu.update(Input::AddPack(Resource));
    menu.apply(Event::PackStaged(
        menu.packs.form(),
        Some(staged(Resource, "a.mcpack", "a")),
    ));
    menu.update(Input::Back);
    menu.update(Input::BeginCreate);
    assert!(ids(&menu, Resource).is_empty(), "a new world starts empty");
}

/// Leaving Create while a pack is being read and starting Create again must not let the first
/// form's answer into the second: it would be installed into a world the user never gave it to.
#[test]
fn a_pack_read_for_an_earlier_create_form_does_not_reach_the_next_one() {
    use PackKind::Resource;
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginCreate);
    let effects = menu.update(Input::AddPack(Resource));
    let [Effect::StagePack(_, earlier)] = effects.as_slice() else {
        panic!("expected one stage effect, got {effects:?}");
    };
    let earlier = *earlier;
    menu.update(Input::Back);
    menu.update(Input::BeginCreate);
    assert_ne!(menu.packs.form(), earlier);

    menu.apply(Event::PackStaged(
        earlier,
        Some(staged(Resource, "old.mcpack", "a")),
    ));
    assert!(ids(&menu, Resource).is_empty());
    menu.apply(Event::PackStageFailed(earlier, "Not a pack".to_owned()));
    assert!(menu.view().pack_error.is_none());

    menu.apply(Event::PackStaged(
        menu.packs.form(),
        Some(staged(Resource, "new.mcpack", "a")),
    ));
    assert_eq!(ids(&menu, Resource), ["a"]);
}

/// Ending the wait early would let the world be created without the pack still being read.
#[test]
fn an_earlier_forms_answer_does_not_end_the_wait_of_the_form_open_now() {
    use PackKind::Resource;
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginCreate);
    menu.update(Input::AddPack(Resource));
    let earlier = menu.packs.form();
    let stale = || {
        [
            Event::PackStaged(earlier, None),
            Event::PackStaged(earlier, Some(staged(Resource, "old.mcpack", "a"))),
            Event::PackStageFailed(earlier, "Not a pack".to_owned()),
        ]
    };
    menu.update(Input::Back);
    menu.update(Input::Refresh);
    for event in stale() {
        menu.apply(event);
        assert!(menu.busy(), "the list is still being read");
    }
    menu.apply(Event::Listed(vec![world("id0", "Home")]));

    menu.update(Input::BeginCreate);
    menu.update(Input::AddPack(Resource));
    for event in stale() {
        menu.apply(event);
        assert!(menu.busy(), "the second file is still being read");
        assert!(menu.update(Input::SubmitCreate).is_empty());
    }
    menu.apply(Event::PackStaged(
        menu.packs.form(),
        Some(staged(Resource, "new.mcpack", "b")),
    ));
    assert!(!menu.busy());
    assert_eq!(ids(&menu, Resource), ["b"]);
}

/// Reopening a world asks for its packs again, so an earlier read's failure can be answered by a
/// success.
#[test]
fn a_successful_read_clears_an_earlier_failure() {
    let mut menu = editing_packs();
    menu.apply(Event::PackFailed {
        id: "id0".to_owned(),
        message: "Could not read".to_owned(),
    });
    assert!(menu.view().pack_error.is_some());
    menu.apply(Event::Packs {
        id: "id0".to_owned(),
        packs: WorldPacks::default(),
    });
    assert_eq!(menu.view().pack_error, None);
}

#[test]
fn only_a_pack_the_world_lacks_can_be_found_in_the_game_folders() {
    let mut menu = editing_packs();
    menu.apply(Event::Packs {
        id: "id0".to_owned(),
        packs: WorldPacks {
            resource: vec![
                pack("a"),
                WorldPack {
                    external: true,
                    ..pack("b")
                },
            ],
            ..WorldPacks::default()
        },
    });
    assert!(
        menu.update(Input::FindPack(PackKind::Resource, 0))
            .is_empty(),
        "a pack the world holds has nothing to find"
    );
    assert!(!menu.busy());
    assert!(
        menu.update(Input::FindPack(PackKind::Resource, 9))
            .is_empty()
    );
    assert_eq!(
        menu.update(Input::FindPack(PackKind::Resource, 1)),
        vec![Effect::FindPack {
            id: "id0".to_owned(),
            kind: PackKind::Resource,
            pack: "b".to_owned(),
        }]
    );
    assert!(menu.busy(), "the form waits for the copy");
    menu.apply(Event::PackFailed {
        id: "id0".to_owned(),
        message: "No copy".to_owned(),
    });
    assert!(!menu.busy());
    assert_eq!(menu.view().pack_error.as_deref(), Some("No copy"));
}

#[test]
fn experiments_allow_changes_before_save_and_lock_saved_toggles() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = editing_packs();
    let beta = O::ALL
        .iter()
        .copied()
        .find(|id| id.definition().label == "Beta APIs")
        .unwrap();
    menu.update(Input::SelectTab(Tab::Experiments));
    assert_eq!(menu.view().tab, Tab::Experiments);
    for value in [1, 0, 1] {
        menu.update(Input::SetOption(beta, value));
        assert_eq!(menu.view().edit.unwrap().options.get(beta), value);
    }
    let mut saved = menu.view().edited.unwrap();
    saved.options.set(beta, 1);
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(vec![saved]));
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetOption(beta, 0));
    assert!(menu.view().edit.unwrap().options.enabled(beta));
    assert!(!beta.supported_by(Backend::Unastar));
}

#[test]
fn staged_dependencies_follow_additions_and_removals_on_either_tab() {
    let mut menu = loaded(&[]);
    menu.update(Input::BeginCreate);
    let mut rules = staged(PackKind::Behaviour, "rules.mcpack", "rules");
    rules.contents.required.push("art".into());
    let mut art = staged(PackKind::Resource, "art.mcpack", "art");
    art.contents.provided.push("art".into());
    let missing = |menu: &WorldsMenu| {
        menu.view().packs.unwrap().behaviour[0]
            .description
            .contains("Missing pack art")
    };
    menu.apply(Event::PackStaged(menu.packs.form(), Some(rules)));
    assert!(missing(&menu));
    menu.apply(Event::PackStaged(menu.packs.form(), Some(art)));
    assert!(!missing(&menu));
    menu.update(Input::RemovePack(PackKind::Resource, 0));
    assert!(missing(&menu));
}

#[test]
fn subpack_control_cycles_staged_and_saved_worlds_by_folder() {
    use crate::menu::LocalWorldAction;
    let kind = PackKind::Resource;
    let mut staged = staged(kind, "art.mcpack", "art");
    staged.pack.subpacks = vec![resource_pack::Subpack {
        name: "Detailed".into(),
        folder: "high".into(),
        memory_tier: 1,
    }];
    let mut edit = editing_packs();
    edit.apply(Event::Packs {
        id: "id0".into(),
        packs: WorldPacks {
            resource: vec![staged.pack.clone()],
            ..Default::default()
        },
    });
    let actions = LocalWorldAction::pack_list(kind, &edit.view().packs.unwrap().resource);
    let action = LocalWorldAction::CycleSubpack(kind, 0);
    assert!(actions.contains(&action));
    let effects = edit.update(action.input().unwrap());
    let [
        Effect::SelectSubpack {
            id,
            kind: selected_kind,
            selection,
        },
    ] = effects.as_slice()
    else {
        panic!("expected a subpack edit, got {effects:?}");
    };
    assert_eq!(id, "id0");
    assert_eq!(*selected_kind, kind);
    assert_eq!(selection.pack, "art");
    assert_eq!(selection.folder.as_deref(), Some("high"));
    assert!(edit.busy());

    let mut create = loaded(&["a"]);
    create.update(Input::BeginCreate);
    create.apply(Event::PackStaged(create.packs.form(), Some(staged)));
    for expected in [Some("high"), None, Some("high")] {
        assert!(create.update(action.input().unwrap()).is_empty());
        assert_eq!(
            create.view().packs.unwrap().resource[0].subpack.as_deref(),
            expected
        );
    }
    create.update(Input::SetName("New".into()));
    let effects = create.update(Input::SubmitCreate);
    let [Effect::Create(new)] = effects.as_slice() else {
        panic!("expected create")
    };
    assert_eq!(new.packs[0].subpack.as_ref(), Some(selection));
}
