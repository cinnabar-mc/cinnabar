use launcher::dressing_room::SkinModel;
use std::fs;
use {
    super::*,
    launcher::menu::{MenuAction, MenuField, MenuScreen},
};

fn wait(
    menu: &mut MenuRuntime,
    local: &mut crate::player_skin::LocalPlayerSkin,
    world: &mut Option<chunk_pipeline::WorldStream>,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while menu.skins.dressing_room.busy {
        menu.poll_dressing_room(Some(&mut *local), world.as_mut(), None, 0);
        assert!(
            std::time::Instant::now() < deadline,
            "skin worker did not publish"
        );
        std::thread::yield_now();
    }
}

#[test]
fn dressing_room_keeps_pause_history_and_selected_skin_login_state() {
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    let mut local = menu.skins.player_skin.clone();
    let mut world = None;
    menu.open_pause();
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    assert_eq!(menu.screen(), MenuScreen::DressingRoom);
    assert!(!menu.uses_panorama());
    wait(&mut menu, &mut local, &mut world);
    let source = menu.layout.user_data_root.join("import.png");
    fs::create_dir_all(&menu.layout.user_data_root).unwrap();
    image::RgbaImage::from_pixel(
        render_api::CLASSIC_SKIN_SIDE as u32,
        render_api::CLASSIC_SKIN_SIDE as u32,
        image::Rgba([5, 150, 220, 255]),
    )
    .save(&source)
    .unwrap();
    menu.import_skin_path(source);
    wait(&mut menu, &mut local, &mut world);
    let view = menu.view();
    let entry = view.dressing_room.selected_skin().unwrap();
    assert!(entry.imported);
    assert_eq!(entry.model, SkinModel::Classic);
    assert_eq!(view.player_skin.as_ref(), Some(&local.standard_skin()));
    assert_eq!(
        menu.player_skin().to_client_skin().rgba8,
        local.rgba8.as_ref()
    );
    assert!(
        menu.focus_actions()
            .contains(&MenuAction::DressingRoom(Action::SetModel(SkinModel::Slim)))
    );
    menu.activate(MenuAction::AddBack);
    assert_eq!(menu.screen(), MenuScreen::Pause);
    assert_eq!(
        crate::player_skin::LocalPlayerSkin::load(&menu.layout, "fixture").standard_skin(),
        local.standard_skin()
    );
}

#[test]
fn skin_editor_traps_input_and_saves_the_same_bounded_draft() {
    let mut menu = MenuRuntime::new(false, 2, "skin editor".to_owned());
    let mut local = menu.skins.player_skin.clone();
    let mut world = None;
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    wait(&mut menu, &mut local, &mut world);
    let source = menu.layout.user_data_root.join("rename.png");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    image::RgbaImage::from_pixel(
        render_api::CLASSIC_SKIN_SIDE as u32,
        render_api::CLASSIC_SKIN_SIDE as u32,
        image::Rgba([50, 190, 240, 255]),
    )
    .save(&source)
    .unwrap();
    menu.import_skin_path(source.clone());
    wait(&mut menu, &mut local, &mut world);
    let index = menu.skins.dressing_room.selected.unwrap();
    menu.activate(MenuAction::DressingRoom(Action::BeginRename(index)));
    assert!(menu.view().popup_open());
    assert_eq!(menu.text.field, Some(MenuField::SkinName));
    assert_eq!(
        menu.focus_actions(),
        vec![
            MenuAction::DressingRoom(Action::Cancel),
            MenuAction::EditSkinName,
            MenuAction::DressingRoom(Action::SaveRename)
        ]
    );
    menu.text.skin_name.move_home(false);
    menu.text.skin_name.move_end(true);
    menu.edit_text(&"é".repeat(launcher::dressing_room::MAX_SKIN_NAME_BYTES));
    let draft = menu
        .skins
        .dressing_room
        .editor
        .as_ref()
        .unwrap()
        .draft
        .clone();
    assert!(!draft.is_empty() && draft.len() <= launcher::dressing_room::MAX_SKIN_NAME_BYTES);
    assert_eq!(draft, menu.text.skin_name.as_str());
    menu.activate(MenuAction::DressingRoom(Action::Select(0)));
    menu.activate(MenuAction::Navigate(MenuScreen::Home));
    assert_eq!(menu.skins.dressing_room.selected, Some(index));
    assert_eq!(menu.screen(), MenuScreen::DressingRoom);
    let pixels = local.standard_skin();
    menu.activate(MenuAction::DressingRoom(Action::SaveRename));
    wait(&mut menu, &mut local, &mut world);
    assert!(!menu.view().popup_open());
    assert_eq!(menu.text.field, None);
    assert_eq!(
        menu.skins.dressing_room.selected_skin().unwrap().name,
        draft
    );
    assert_eq!(local.standard_skin(), pixels);
    menu.activate(MenuAction::DressingRoom(Action::BeginDelete(index)));
    assert_eq!(
        menu.focus_actions(),
        vec![
            MenuAction::DressingRoom(Action::Cancel),
            MenuAction::DressingRoom(Action::ConfirmDelete)
        ]
    );
    menu.activate(MenuAction::AddBack);
    assert!(!menu.view().popup_open());
    assert_eq!(menu.screen(), MenuScreen::DressingRoom);
    assert_eq!(menu.skins.dressing_room.selected, Some(index));
    menu.activate(MenuAction::DressingRoom(Action::Select(0)));
    wait(&mut menu, &mut local, &mut world);
    menu.activate(MenuAction::DressingRoom(Action::BeginDelete(index)));
    menu.activate(MenuAction::DressingRoom(Action::ConfirmDelete));
    wait(&mut menu, &mut local, &mut world);
    assert!(
        menu.skins
            .dressing_room
            .skins
            .iter()
            .all(|entry| !entry.imported)
    );
    assert!(source.is_file());
}

#[test]
fn cape_section_selection_and_editor_target_preserve_active_skin() {
    use launcher::dressing_room::{DressingRoomSection, SkinEditorTarget};
    let mut menu = MenuRuntime::new(false, 2, "cape editor".to_owned());
    Arc::make_mut(&mut menu.preferences.settings_options)
        .set_platform(launcher::graphics_backend::Platform::Android);
    let mut local = menu.skins.player_skin.clone();
    let mut world = None;
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    wait(&mut menu, &mut local, &mut world);
    let body = local.rgba8.clone();
    let source = menu.layout.user_data_root.join("cape.png");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let size = render_api::CAPE_DIMENSIONS[0];
    image::RgbaImage::from_pixel(size.0, size.1, image::Rgba([50, 90, 240, 255]))
        .save(&source)
        .unwrap();
    menu.activate(MenuAction::DressingRoom(Action::SetSection(
        DressingRoomSection::Capes,
    )));
    assert!(
        menu.focus_actions()
            .contains(&MenuAction::DressingRoom(Action::ImportCape))
    );
    assert!(
        !menu
            .focus_actions()
            .contains(&MenuAction::DressingRoom(Action::Import))
    );
    menu.import_cape_path(source);
    wait(&mut menu, &mut local, &mut world);
    assert_eq!(menu.skins.dressing_room.section, DressingRoomSection::Capes);
    let index = menu.skins.dressing_room.selected_cape.unwrap();
    assert_eq!(menu.view().player_skin.as_ref().unwrap().cape, local.cape);
    assert_eq!(local.rgba8, body);
    assert!(local.to_client_skin().cape.is_some());
    menu.activate(MenuAction::DressingRoom(Action::BeginRenameCape(index)));
    assert_eq!(
        menu.skins.dressing_room.editor.as_ref().unwrap().target,
        SkinEditorTarget::Cape
    );
    menu.text.skin_name.move_home(false);
    menu.text.skin_name.move_end(true);
    menu.edit_text("Renamed cape");
    menu.activate(MenuAction::DressingRoom(Action::SaveRename));
    wait(&mut menu, &mut local, &mut world);
    assert_eq!(
        menu.skins.dressing_room.selected_cape().unwrap().name,
        "Renamed cape"
    );
    menu.activate(MenuAction::DressingRoom(Action::BeginDeleteCape(index)));
    menu.activate(MenuAction::DressingRoom(Action::ConfirmDelete));
    wait(&mut menu, &mut local, &mut world);
    assert!(local.cape.is_none());
    assert!(menu.skins.dressing_room.selected_cape().is_none());
    assert_eq!(local.rgba8, body);
}

#[test]
fn cached_roster_and_skin_commands_publish_while_cape_refresh_is_blocked() {
    let layout = launcher::test_support::scratch("dressing-room-refresh");
    let local = crate::player_skin::LocalPlayerSkin::generated_default("refresh fixture");
    let (entered, started) = crossbeam_channel::bounded(1);
    let (release, continue_refresh) = crossbeam_channel::bounded(1);
    let worker = Worker::start_with_refresh(layout.clone(), local, move |_| {
        entered.send(()).unwrap();
        continue_refresh.recv().unwrap();
    })
    .unwrap();
    let timeout = std::time::Duration::from_secs(5);
    let cached = worker
        .results
        .recv_timeout(timeout)
        .expect("cached skin roster must not await texture acquisition");
    assert!(cached.completed_command);
    assert!(!cached.view.skins.is_empty());
    started.recv_timeout(timeout).unwrap();
    let source = layout.user_data_root.join("during-refresh.png");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    image::RgbaImage::from_pixel(
        render_api::CLASSIC_SKIN_SIDE as u32,
        render_api::CLASSIC_SKIN_SIDE as u32,
        image::Rgba([210, 90, 50, 255]),
    )
    .save(&source)
    .unwrap();
    worker.commands.send(Job::Import(Some(source))).unwrap();
    let selected = worker
        .results
        .recv_timeout(timeout)
        .expect("selection commands must not wait for texture acquisition");
    assert!(selected.completed_command);
    assert!(selected.view.selected_skin().unwrap().imported);
    assert!(selected.view.message.is_none());
    release.send(()).unwrap();
    let refreshed = worker.results.recv_timeout(timeout).unwrap();
    assert!(!refreshed.completed_command);
    assert_eq!(
        refreshed.view.selected_skin(),
        selected.view.selected_skin()
    );
    assert_eq!(refreshed.view.skins, selected.view.skins);
}

#[test]
fn passive_cape_refresh_preserves_open_editor_and_pending_command_count() {
    let mut menu = MenuRuntime::new(false, 2, "passive refresh".to_owned());
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    let mut view = menu.skins.dressing_room.as_ref().clone();
    let editor = launcher::dressing_room::SkinEditor {
        index: 0,
        mode: launcher::dressing_room::SkinEditorMode::Rename,
        target: launcher::dressing_room::SkinEditorTarget::Cape,
        draft: "Unsubmitted name".to_owned(),
    };
    view.editor = Some(editor.clone());
    view.message = Some("Current editor message".to_owned());
    menu.skins.dressing_room = Arc::new(view.clone());
    menu.text.field = Some(MenuField::SkinName);
    let (results, receive) = crossbeam_channel::unbounded();
    let (commands, _jobs) = crossbeam_channel::bounded(1);
    view.editor = None;
    view.message = None;
    results
        .send(Outcome {
            view,
            changed: false,
            packet: None,
            completed_command: false,
        })
        .unwrap();
    menu.skins.dressing_room_worker = Some(Worker {
        commands,
        results: receive,
        pending: 1,
    });
    menu.poll_dressing_room(None, None, None, 0);
    assert_eq!(menu.skins.dressing_room.editor.as_ref(), Some(&editor));
    assert_eq!(menu.text.field, Some(MenuField::SkinName));
    assert_eq!(menu.skins.dressing_room_worker.as_ref().unwrap().pending, 1);
    assert!(menu.skins.dressing_room.busy);
    assert_eq!(
        menu.skins.dressing_room.message.as_deref(),
        Some("Current editor message")
    );
}

#[test]
fn busy_cancel_dismisses_editor_without_cancelling_pending_work() {
    let mut menu = MenuRuntime::new(false, 2, "busy cancel".to_owned());
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    let (commands, jobs) = crossbeam_channel::bounded(1);
    let (_results, receive) = crossbeam_channel::unbounded();
    commands
        .send(Job::RenameCape(0, "Queued name".to_owned()))
        .unwrap();
    menu.skins.dressing_room_worker = Some(Worker {
        commands,
        results: receive,
        pending: 1,
    });
    let view = Arc::make_mut(&mut menu.skins.dressing_room);
    view.busy = true;
    view.editor = Some(launcher::dressing_room::SkinEditor {
        index: 0,
        mode: launcher::dressing_room::SkinEditorMode::Rename,
        target: launcher::dressing_room::SkinEditorTarget::Cape,
        draft: "Queued name".to_owned(),
    });
    menu.text.field = Some(MenuField::SkinName);
    assert_eq!(
        menu.focus_actions(),
        vec![MenuAction::DressingRoom(Action::Cancel)]
    );
    menu.activate(MenuAction::DressingRoom(Action::Cancel));
    assert!(menu.skins.dressing_room.editor.is_none());
    assert_eq!(menu.text.field, None);
    assert!(menu.skins.dressing_room.busy);
    assert_eq!(menu.skins.dressing_room_worker.as_ref().unwrap().pending, 1);
    assert!(matches!(jobs.try_recv(),Ok(Job::RenameCape(0,name)) if name=="Queued name"));
}

#[test]
fn dressing_room_focus_excludes_selected_section_and_model_tabs() {
    use launcher::dressing_room::DressingRoomSection;
    let mut menu = MenuRuntime::new(false, 2, "focus tabs".to_owned());
    let view = launcher::dressing_room::DressingRoomView {
        skins: vec![launcher::dressing_room::DressingRoomSkin {
            engine_version: render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION.into(),
            id: "fixture".to_owned(),
            name: "Custom".to_owned(),
            path: "private.png".to_owned(),
            imported: true,
            model: SkinModel::Classic,
            skin: menu.skins.player_skin.standard_skin(),
        }]
        .into(),
        selected: Some(0),
        ..Default::default()
    };
    menu.skins.dressing_room = Arc::new(view);
    let actions = menu.dressing_room_focus();
    assert!(
        !actions.contains(&MenuAction::DressingRoom(Action::SetSection(
            DressingRoomSection::Skins
        )))
    );
    assert!(
        actions.contains(&MenuAction::DressingRoom(Action::SetSection(
            DressingRoomSection::Capes
        )))
    );
    assert!(
        !actions.contains(&MenuAction::DressingRoom(Action::SetModel(
            SkinModel::Classic
        )))
    );
    assert!(actions.contains(&MenuAction::DressingRoom(Action::SetModel(SkinModel::Slim))));
    let view = Arc::make_mut(&mut menu.skins.dressing_room);
    view.section = DressingRoomSection::Capes;
    let actions = menu.dressing_room_focus();
    assert!(
        actions.contains(&MenuAction::DressingRoom(Action::SetSection(
            DressingRoomSection::Skins
        )))
    );
    assert!(
        !actions.contains(&MenuAction::DressingRoom(Action::SetSection(
            DressingRoomSection::Capes
        )))
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, MenuAction::DressingRoom(Action::SetModel(_))))
    );
}

#[test]
fn rename_focus_omits_save_for_blank_draft() {
    let mut menu = MenuRuntime::new(false, 2, "blank name focus".to_owned());
    Arc::make_mut(&mut menu.skins.dressing_room).editor =
        Some(launcher::dressing_room::SkinEditor {
            index: 0,
            mode: launcher::dressing_room::SkinEditorMode::Rename,
            target: launcher::dressing_room::SkinEditorTarget::Skin,
            draft: " \t  ".to_owned(),
        });
    assert_eq!(
        menu.dressing_room_focus(),
        vec![
            MenuAction::DressingRoom(Action::Cancel),
            MenuAction::EditSkinName
        ]
    );
    Arc::make_mut(&mut menu.skins.dressing_room)
        .editor
        .as_mut()
        .unwrap()
        .draft = "Name".to_owned();
    assert!(
        menu.dressing_room_focus()
            .contains(&MenuAction::DressingRoom(Action::SaveRename))
    );
}

#[test]
fn busy_skin_name_cannot_receive_text_or_focus() {
    let mut menu = MenuRuntime::new(false, 2, "busy name field".to_owned());
    let view = Arc::make_mut(&mut menu.skins.dressing_room);
    view.busy = true;
    view.editor = Some(launcher::dressing_room::SkinEditor {
        index: 0,
        mode: launcher::dressing_room::SkinEditorMode::Rename,
        target: launcher::dressing_room::SkinEditorTarget::Skin,
        draft: "Queued".to_owned(),
    });
    menu.text.skin_name.set_text("Queued");
    menu.text.field = Some(MenuField::SkinName);
    menu.edit_text(" changes");
    assert_eq!(menu.text.skin_name.as_str(), "Queued");
    assert_eq!(
        menu.skins.dressing_room.editor.as_ref().unwrap().draft,
        "Queued"
    );
    menu.text.field = None;
    menu.activate(MenuAction::EditSkinName);
    assert_eq!(menu.text.field, None);
    assert_eq!(
        menu.dressing_room_focus(),
        vec![MenuAction::DressingRoom(Action::Cancel)]
    );
}

#[test]
fn changing_skin_metadata_updates_the_local_and_wire_selection() {
    let mut view = DressingRoomView::default();
    let skin = crate::player_skin::LocalPlayerSkin::generated_default("fixture").standard_skin();
    view.skins = vec![launcher::dressing_room::DressingRoomSkin {
        id: "fixture".into(),
        name: "Fixture".into(),
        path: String::new(),
        imported: true,
        model: SkinModel::Custom,
        skin: skin.clone(),
        engine_version: "1.12.0".into(),
    }]
    .into();
    view.selected = Some(0);
    let id = crate::player_skin::selected_skin_id(view.selected_skin().unwrap());
    let previous = Some((SkinModel::Custom, Arc::from("0.0.0"), id.clone()));
    let outcome = Outcome::new(&view, Some(skin.clone()), previous, [9; 16], true);
    assert!(outcome.changed);
    let packet = outcome.packet.unwrap();
    assert_eq!(
        protocol::test_support::packets::skin_engine_version(&packet),
        Some("1.12.0"),
        "skin packet"
    );
    let unchanged = Outcome::new(
        &view,
        Some(skin.clone()),
        Some((SkinModel::Custom, "1.12.0".into(), id)),
        [9; 16],
        true,
    );
    assert!(!unchanged.changed);
    let previous = view.selected_skin().map(selection_key);
    Arc::make_mut(&mut view.skins)[0].path = "other.png".into();
    let identity_change = Outcome::new(&view, Some(skin), previous, [9; 16], true);
    assert!(identity_change.changed);
    assert!(identity_change.packet.is_some());
}

#[test]
fn custom_skin_focus_keeps_item_edits_without_classic_arm_choices() {
    let mut menu = MenuRuntime::new(false, 2, "fixture custom focus".to_owned());
    let selected = 0;
    menu.skins.dressing_room = Arc::new(DressingRoomView {
        selected: Some(selected),
        skins: vec![launcher::dressing_room::DressingRoomSkin {
            id: "fixture".into(),
            name: "Fixture".into(),
            path: String::new(),
            imported: true,
            model: SkinModel::Custom,
            skin: menu.skins.player_skin.standard_skin(),
            engine_version: render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION.into(),
        }]
        .into(),
        ..Default::default()
    });
    let actions = menu.dressing_room_focus();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, MenuAction::DressingRoom(Action::SetModel(_))))
    );
    assert!(actions.contains(&MenuAction::DressingRoom(Action::BeginRename(selected))));
    assert!(actions.contains(&MenuAction::DressingRoom(Action::BeginDelete(selected))));
}

#[test]
fn cosmetic_keyboard_focus_never_equips_unowned_items() {
    let free = render_model::hats::fixture::bunny();
    let locked = render_model::hats::fixture::locked_bunny();
    let mut menu = MenuRuntime::new(false, 2, "fixture".into());
    Arc::make_mut(&mut menu.skins.dressing_room).section =
        launcher::dressing_room::DressingRoomSection::Cosmetics;
    let actions = menu.dressing_room_focus();
    assert!(
        actions.contains(&MenuAction::DressingRoom(Action::SelectCosmetic(Some(
            free
        ))))
    );
    assert!(
        !actions.contains(&MenuAction::DressingRoom(Action::SelectCosmetic(Some(
            locked
        ))))
    );
    assert!(
        actions.contains(&MenuAction::DressingRoom(Action::InspectCosmetic(locked))),
        "keys can still describe a locked item"
    );
}

#[test]
fn cosmetic_selection_updates_local_presentation_without_sending_a_skin_change() {
    use launcher::dressing_room::{CosmeticCategory, DressingRoomSection};
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    let mut local = menu.skins.player_skin.clone();
    let mut world = None;
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    wait(&mut menu, &mut local, &mut world);
    menu.activate(MenuAction::DressingRoom(Action::SetSection(
        DressingRoomSection::Cosmetics,
    )));
    assert!(
        !menu
            .dressing_room_focus()
            .contains(&MenuAction::DressingRoom(Action::Import))
    );
    let before = local.standard_skin();
    menu.activate(MenuAction::DressingRoom(Action::SetCosmeticCategory(
        CosmeticCategory::Head,
    )));
    menu.activate(MenuAction::DressingRoom(Action::SelectCosmetic(Some(
        render_model::hats::fixture::bunny(),
    ))));
    wait(&mut menu, &mut local, &mut world);
    assert_eq!(local.cosmetics, vec![render_model::hats::fixture::bunny()]);
    assert_eq!(menu.skins.player_skin.cosmetics, local.cosmetics);
    assert!(
        menu.dressing_room_focus()
            .contains(&MenuAction::DressingRoom(Action::SelectCosmetic(None)))
    );
    assert_eq!(local.standard_skin(), before);
    assert!(menu.skins.skin_packet_pending.is_none());
    assert_eq!(
        menu.skins.dressing_room.cosmetic_category,
        CosmeticCategory::Head
    );
    let back = render_model::hats::fixture::dragon_wings();
    menu.activate(MenuAction::DressingRoom(Action::SetCosmeticCategory(
        CosmeticCategory::Back,
    )));
    let actions = menu.dressing_room_focus();
    for category in CosmeticCategory::ALL {
        assert!(
            actions.contains(&MenuAction::DressingRoom(Action::SetCosmeticCategory(
                category,
            )))
        );
    }
    assert!(
        actions.contains(&MenuAction::DressingRoom(Action::SelectCosmetic(Some(
            back
        ))))
    );
    assert!(
        !actions.contains(&MenuAction::DressingRoom(Action::SelectCosmetic(Some(
            render_model::hats::fixture::bunny(),
        ))))
    );
    assert_eq!(local.cosmetics, vec![render_model::hats::fixture::bunny()]);
    menu.activate(MenuAction::DressingRoom(Action::SelectCosmetic(None)));
    wait(&mut menu, &mut local, &mut world);
    assert!(local.cosmetics.is_empty());
    assert_eq!(
        menu.skins.dressing_room.cosmetic_category,
        CosmeticCategory::Back
    );
}

#[test]
fn slot_tabs_keep_equipped_items_when_confirmed_twice() {
    use launcher::dressing_room::{CosmeticCategory, DressingRoomSection};
    render_model::hats::fixture::dragon_wings();
    let tab = MenuAction::DressingRoom(Action::SetCosmeticCategory(CosmeticCategory::Back));
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    menu.nav.screen = MenuScreen::DressingRoom;
    Arc::make_mut(&mut menu.skins.dressing_room).section = DressingRoomSection::Cosmetics;
    let equipped = menu.skins.dressing_room.selected_cosmetics.clone();
    menu.activate_from_navigation(tab);
    for _ in 0..2 {
        let room = &menu.skins.dressing_room;
        assert_eq!(room.cosmetic_category, CosmeticCategory::Back);
        assert_eq!(room.selected_cosmetics, equipped);
        assert!(!room.busy, "a filter never queues an outfit change");
        assert_eq!(menu.dressing_room_focus()[menu.nav.focused], tab);
        menu.activate_focused();
    }
}

#[test]
fn equipping_and_removing_a_cosmetic_keeps_focus_on_its_tile() {
    let tile = MenuAction::DressingRoom(Action::SelectCosmetic(Some(
        render_model::hats::fixture::dragon_wings(),
    )));
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    let mut local = menu.skins.player_skin.clone();
    let mut world = None;
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    wait(&mut menu, &mut local, &mut world);
    menu.activate(MenuAction::DressingRoom(Action::SetSection(
        launcher::dressing_room::DressingRoomSection::Cosmetics,
    )));
    menu.activate(MenuAction::DressingRoom(Action::SelectCosmetic(None)));
    wait(&mut menu, &mut local, &mut world);
    let index = |menu: &MenuRuntime| {
        menu.dressing_room_focus()
            .iter()
            .position(|action| *action == tile)
            .unwrap()
    };
    menu.nav.focused = index(&menu);
    let bare = menu.nav.focused;
    for worn in [1, 0] {
        menu.activate(tile);
        wait(&mut menu, &mut local, &mut world);
        assert_eq!(local.cosmetics.len(), worn);
        assert_eq!(menu.nav.focused, index(&menu));
        assert_eq!(menu.nav.focused == bare, worn == 0);
    }
}

#[test]
fn removing_the_focused_slot_moves_focus_to_a_harmless_control() {
    use launcher::dressing_room::{CosmeticCategory, DressingRoomSection};
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    let mut local = menu.skins.player_skin.clone();
    let mut world = None;
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    wait(&mut menu, &mut local, &mut world);
    menu.activate(MenuAction::DressingRoom(Action::SetSection(
        DressingRoomSection::Cosmetics,
    )));
    for item in [
        render_model::hats::fixture::bunny(),
        render_model::hats::fixture::dragon_wings(),
    ] {
        menu.activate(MenuAction::DressingRoom(Action::SelectCosmetic(Some(item))));
        wait(&mut menu, &mut local, &mut world);
    }
    for (category, left) in [(CosmeticCategory::Head, 1), (CosmeticCategory::Back, 0)] {
        let remove = MenuAction::DressingRoom(Action::ClearCosmeticSlot(category));
        menu.nav.focused = menu
            .dressing_room_focus()
            .iter()
            .position(|action| *action == remove)
            .unwrap();
        menu.activate(remove);
        menu.activate_focused();
        assert_eq!(
            menu.screen(),
            MenuScreen::DressingRoom,
            "confirming again while the removal is saved must not press Back"
        );
        wait(&mut menu, &mut local, &mut world);
        assert_eq!(local.cosmetics.len(), left);
        assert_eq!(
            menu.dressing_room_focus()[menu.nav.focused],
            MenuAction::DressingRoom(Action::ToggleOwnedCosmetics)
        );
    }
}

#[test]
fn an_ownership_grant_keeps_focus_on_the_same_tile() {
    use launcher::dressing_room::DressingRoomSection;
    let [other, granted] = ["first", "second"].map(|name| {
        let mut item = render_model::hats::fixture::bunny().descriptor().clone();
        item.id = format!("fixture:focus-grant-{name}");
        item.slot = "aura".into();
        item.tags = vec!["focus-grant".into()];
        item.free = false;
        cosmetics::Item::admit(item).unwrap()
    });
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    menu.nav.screen = MenuScreen::DressingRoom;
    Arc::make_mut(&mut menu.skins.dressing_room).section = DressingRoomSection::Cosmetics;
    let locked = MenuAction::DressingRoom(Action::InspectCosmetic(granted));
    let before = menu
        .dressing_room_focus()
        .iter()
        .position(|action| *action == locked)
        .unwrap();
    menu.nav.focused = before;
    menu.poll_dressing_room(None, None, None, 0);
    cosmetics::set_ownership("1", &[granted.id().into()]);
    menu.poll_dressing_room(None, None, None, 0);
    assert_ne!(menu.nav.focused, before, "owned items move to the front");
    assert_eq!(
        menu.dressing_room_focus()[menu.nav.focused],
        MenuAction::DressingRoom(Action::SelectCosmetic(Some(granted)))
    );
    cosmetics::set_ownership("", &[]);
    let chosen = MenuAction::DressingRoom(Action::InspectCosmetic(other));
    menu.focus_pointer(chosen);
    menu.poll_dressing_room(None, None, None, 0);
    assert_eq!(
        menu.dressing_room_focus()[menu.nav.focused],
        chosen,
        "input after the change wins over the remembered tile"
    );
}

#[test]
fn worn_cosmetics_are_removed_one_slot_at_a_time() {
    use launcher::dressing_room::{CosmeticCategory, DressingRoomSection};
    let head = render_model::hats::fixture::bunny();
    let back = render_model::hats::fixture::dragon_wings();
    let locked = render_model::hats::fixture::locked_bunny();
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    let mut local = menu.skins.player_skin.clone();
    let mut world = None;
    menu.activate(MenuAction::Navigate(MenuScreen::DressingRoom));
    wait(&mut menu, &mut local, &mut world);
    menu.activate(MenuAction::DressingRoom(Action::SetSection(
        DressingRoomSection::Cosmetics,
    )));
    menu.activate(MenuAction::DressingRoom(Action::ToggleOwnedCosmetics));
    let mut act = |action| {
        menu.activate(MenuAction::DressingRoom(action));
        wait(&mut menu, &mut local, &mut world);
        let room = &menu.skins.dressing_room;
        assert!(room.owned_cosmetics_only, "the filter outlives a selection");
        (local.cosmetics.clone(), room.described_cosmetic())
    };
    act(Action::SelectCosmetic(Some(head)));
    let (worn, described) = act(Action::SelectCosmetic(Some(back)));
    assert_eq!((worn.len(), described), (2, Some(back)));
    let (worn, described) = act(Action::ClearCosmeticSlot(CosmeticCategory::Back));
    assert_eq!((worn, described), (vec![head], Some(back)));
    let (worn, _) = act(Action::ToggleDescribedCosmetic(back));
    assert_eq!(
        worn.len(),
        2,
        "the details button equips the described item"
    );
    let (worn, described) = act(Action::InspectCosmetic(locked));
    assert_eq!(
        (worn.len(), described),
        (2, None),
        "Owned only hides locked items from the details too"
    );
    menu.activate(MenuAction::DressingRoom(Action::ToggleOwnedCosmetics));
    assert_eq!(menu.skins.dressing_room.described_cosmetic(), Some(locked));
}

#[test]
fn pet_filter_lists_the_parrot_without_changing_equipped_cosmetics() {
    use launcher::dressing_room::{CosmeticCategory, DressingRoomSection};
    let pet = render_model::hats::fixture::shoulder_parrot();
    let hat = render_model::hats::fixture::bunny();
    let mut menu = MenuRuntime::new(false, 2, "fixture".to_owned());
    menu.nav.screen = MenuScreen::DressingRoom;
    let wardrobe = Arc::make_mut(&mut menu.skins.dressing_room);
    wardrobe.section = DressingRoomSection::Cosmetics;
    wardrobe
        .selected_cosmetics
        .insert(hat.descriptor().slot.clone(), Some(hat.id().into()));
    let equipped = wardrobe.selected_cosmetics.clone();
    menu.activate(MenuAction::DressingRoom(Action::SetCosmeticCategory(
        CosmeticCategory::Pet,
    )));
    let focus = menu.dressing_room_focus();
    assert!(focus.contains(&MenuAction::DressingRoom(Action::SelectCosmetic(Some(pet)))));
    assert!(!focus.contains(&MenuAction::DressingRoom(Action::SelectCosmetic(Some(hat)))));
    assert_eq!(menu.skins.dressing_room.selected_cosmetics, equipped);
}

/// A menu launch without optional skin inputs retains the default when world assets arrive.
#[test]
fn deferred_default_skin_replaces_the_retained_fallback_and_late_catalog_results() {
    let layout = launcher::test_support::scratch("deferred-default");
    assert!(!layout.player_skin_asset().exists());
    assert!(!layout.starter_skins_asset().exists());
    let mut local = crate::player_skin::LocalPlayerSkin::load(&layout, "fixture");
    let mut menu =
        MenuRuntime::new_with_layout(true, None, "fixture".into(), layout, local.clone());
    // Hold a catalog publication made before the validated default was available.
    let view = crate::player_skin::catalog::load(&menu.layout, &local);
    let result = Outcome::new(
        &view,
        Some(local.standard_skin()),
        Some((
            local.model(),
            local.engine_version.clone(),
            local.skin_id.clone(),
        )),
        local.local_uuid,
        true,
    );
    let (commands, _incoming) = crossbeam_channel::bounded(1);
    let (outgoing, results) = crossbeam_channel::unbounded();
    menu.skins.dressing_room_worker = Some(Worker {
        commands,
        results,
        pending: 1,
        #[cfg(target_arch = "wasm32")]
        alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    });
    let mut carrier = local.standard_skin();
    carrier.rgba8 = [19, 89, 157, 255]
        .repeat((carrier.width * carrier.height) as usize)
        .into();
    assert_ne!(carrier.rgba8, local.rgba8);
    menu.skins.skin_packet_pending = Some(protocol::player_skin_packet(
        local.local_uuid,
        &local.standard_skin(),
        local.model().arm_size(),
        &local.skin_id,
        "Current skin",
    ));
    menu.refresh_default_player_skin(carrier.clone());
    assert!(menu.skins.skin_packet_pending.is_none());
    assert_eq!(
        menu.player_skin().to_client_skin().rgba8,
        carrier.rgba8.as_ref()
    );
    outgoing.send(result).unwrap();
    menu.show_connecting();
    menu.poll_dressing_room(Some(&mut local), None, None, 0);
    assert!(!menu.skins.skin_update_pending);
    assert_eq!(local.standard_skin(), carrier);
    assert_eq!(
        menu.skins.dressing_room.selected_skin().unwrap().skin,
        carrier
    );
    assert_eq!(
        menu.player_skin().to_client_skin().rgba8,
        carrier.rgba8.as_ref()
    );
}

/// A real player image and an import selected while loading both survive default publication.
#[test]
fn deferred_default_skin_preserves_player_images_and_new_selections() {
    for has_player_image in [false, true] {
        let layout = launcher::test_support::scratch("default-preserves-selection");
        let source = layout.user_data_root.join("selected.png");
        fs::create_dir_all(&layout.user_data_root).unwrap();
        let side = render_api::CLASSIC_SKIN_SIDE as u32;
        let image = image::RgbaImage::from_pixel(side, side, image::Rgba([91, 43, 11, 255]));
        image.save(&source).unwrap();
        if has_player_image {
            fs::create_dir_all(layout.player_skin_asset().parent().unwrap()).unwrap();
            image.save(layout.player_skin_asset()).unwrap();
        }
        let mut local = crate::player_skin::LocalPlayerSkin::load(&layout, "fixture");
        let mut menu =
            MenuRuntime::new_with_layout(true, None, "fixture".into(), layout, local.clone());
        if !has_player_image {
            menu.import_skin_path(source);
            wait(&mut menu, &mut local, &mut None);
        }
        let selected = menu.player_skin().standard_skin();
        let identity = menu.player_skin().skin_id.clone();
        let mut carrier = selected.clone();
        carrier.rgba8 = [1, 2, 3, 255].repeat((side * side) as usize).into();
        menu.refresh_default_player_skin(carrier);
        menu.poll_dressing_room(Some(&mut local), None, None, 0);
        assert_eq!(menu.player_skin().standard_skin(), selected);
        assert_eq!(local.standard_skin(), selected);
        assert_eq!(menu.player_skin().skin_id, identity);
    }
}
