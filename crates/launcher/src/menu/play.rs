//! Shared Play tab order and entry actions.

use super::{MenuAction, MenuScreen, MenuView, server_list::ServerRow};

/// The Play screen's tabs in tab-bar order: Worlds, Realms and Servers.
pub const PLAY_TABS: [MenuScreen; 3] = [MenuScreen::Play, MenuScreen::Social, MenuScreen::Servers];

/// Joining the catalog or directory server that `row` shows.
pub fn play_catalog(view: &MenuView, row: ServerRow) -> Option<MenuAction> {
    view.server_rows()
        .catalog_server(row)
        .map(|_| MenuAction::PlayCatalog(row))
}
