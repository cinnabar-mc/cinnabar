use client_ui::ui_runtime::presentation::UiPresentationRuntime;
use launcher::menu::MenuView;

/// New artwork can change pixels even if every icon keeps its atlas coordinates.
pub(super) fn sync_view(presentation: &mut UiPresentationRuntime, view: Option<MenuView>) -> bool {
    let Some(mut view) = view else {
        return presentation.set_menu_view(None);
    };
    let artwork = presentation.sync_menu_artwork_view(&view);
    for server in view.featured.iter_mut() {
        server.icon = presentation.menu_artwork_icon(&server.image_path);
    }
    install(presentation, &mut view);
    view.profile_icon = presentation.player_preview_icon();
    presentation.set_menu_view(Some(view)) || artwork
}

/// Resolves navigation artwork through canonical item identities.
fn install(presentation: &UiPresentationRuntime, view: &mut MenuView) {
    view.featured_icon =
        presentation.item_icon(assets::facts::UiItemIcon::Featured.identifier(), 0);
    view.realm_icon = presentation.item_icon(assets::facts::UiItemIcon::Realm.identifier(), 0);
    view.friend_icon = presentation.item_icon(assets::facts::UiItemIcon::Friend.identifier(), 0);
    view.saved_icon = presentation.item_icon(assets::facts::UiItemIcon::Book.identifier(), 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn navigation_icons_resolve_in_the_pinned_item_inventory() {
        let mut entries = protocol::vanilla_item_registry()
            .iter()
            .map(|item| assets::IconEntry {
                identifier: item.identifier.to_string().into(),
                metadata: 0,
                sprite: 0,
            })
            .collect::<Vec<_>>();
        entries.sort_by(|a, b| a.identifier.cmp(&b.identifier));
        let bytes = assets::encode_icon_catalog(
            [1; 32],
            &[assets::IconSprite {
                width: 1,
                height: 1,
                rgba8: Arc::from([90, 65, 40, 255]),
            }],
            &entries,
        )
        .unwrap();
        let presentation = UiPresentationRuntime::with_hud_and_icons(
            ui_engine::test_support::fixture_font(),
            client_ui::test_support::fixture_hud(),
            Arc::new(assets::RuntimeIconCatalog::decode(&bytes).unwrap()),
        )
        .unwrap();
        let mut view = MenuView::new(true, "Fixture".into());
        install(&presentation, &mut view);
        assert!(view.featured_icon.is_some());
        assert!(view.realm_icon.is_some());
        assert!(view.friend_icon.is_some());
        assert!(view.saved_icon.is_some());
    }
}
