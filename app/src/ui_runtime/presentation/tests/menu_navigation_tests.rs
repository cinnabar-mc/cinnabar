//! Launcher actions remain app-owned while UI consumes their views.
use std::sync::Arc;
use {
    client_shell::menu::MenuRuntime,
    launcher::{
        global_resources::{Action, Snapshot},
        menu::{MenuAction, MenuScreen},
    },
};

#[test]
fn back_closes_pack_settings_before_leaving_global_resources() {
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.content.global_resources = Arc::new(Snapshot {
        settings: Some(0),
        ..Default::default()
    });
    menu.activate(MenuAction::AddBack);
    assert_eq!(menu.view().screen, MenuScreen::Settings);
    assert_eq!(
        menu.content.global_resource_actions,
        vec![Action::CloseSettings]
    );
}
