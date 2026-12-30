//! A delayed list after leaving a world can arrive during the next menu action.

use super::*;

/// A late list or read error cannot interrupt the pending open.
#[test]
fn leave_refresh_keeps_the_active_request() {
    let mut menu = loaded(&["a", "b"]);
    menu.update(Input::Select(1));
    menu.update(Input::Play);
    menu.apply(Event::Listed(vec![world("id1", "b"), world("id0", "a")]));
    menu.apply(Event::ListFailed("unavailable".into()));
    assert_eq!(menu.screen(), Screen::Opening);
    assert_eq!(menu.selected().unwrap().id, "id1");
    menu.apply(Event::Status(status(WorldState::Running, "id1")));
    assert_eq!(menu.take_ready().as_deref(), Some("id1"));
    menu.update(Input::Refresh);
    menu.apply(Event::ListFailed("unavailable".into()));
    assert_eq!(menu.screen(), Screen::Error);
    assert!(!menu.busy());
}

#[test]
fn leave_refresh_retries_a_failed_pack_read_without_resetting_edit() {
    let mut menu = bds_edit_menu();
    let listed = Event::Listed(menu.worlds().to_vec());
    menu.update(Input::SetEditName("Renamed".into()));
    menu.update(Input::SelectTab(Tab::ResourcePacks));
    menu.apply(Event::PackFailed {
        id: "id0".into(),
        message: "world is open".into(),
    });
    assert_eq!(
        menu.apply(listed.clone()),
        vec![Effect::LoadPacks("id0".into())]
    );
    assert!(menu.apply(listed).is_empty(), "a read is already pending");
    assert_eq!(menu.view().pack_error, None);
    assert!(!menu.busy());
    menu.apply(Event::Packs {
        id: "id0".into(),
        packs: WorldPacks::default(),
    });
    assert_eq!(menu.edit_form().unwrap().name, "Renamed");
    assert_eq!(menu.view().tab, Tab::ResourcePacks);
    assert!(!menu.update(Input::AddPack(PackKind::Resource)).is_empty());
}

#[test]
fn leave_refresh_skips_a_closed_pack_form() {
    let mut menu = bds_edit_menu();
    menu.apply(Event::PackFailed {
        id: "id0".into(),
        message: "world is open".into(),
    });
    menu.update(Input::Back);
    assert_eq!(menu.screen(), Screen::List);
    assert!(menu.apply(Event::Listed(menu.worlds().to_vec())).is_empty());
}

/// A background list cannot release the form while its pack is being read.
#[test]
fn leave_refresh_keeps_the_form_busy() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginCreate);
    menu.update(Input::SetName("New".into()));
    assert!(!menu.update(Input::AddPack(PackKind::Resource)).is_empty());
    menu.apply(Event::Listed(vec![world("id0", "a")]));
    assert_eq!(menu.screen(), Screen::Create);
    assert_eq!(menu.create_form().name, "New");
    assert!(menu.busy());
    assert!(menu.update(Input::SubmitCreate).is_empty());
}
