use client_ui::ui_runtime::presentation::UiPresentationRuntime;
use launcher::menu::{MenuList, MenuView, view::MenuServerCard};

type Cards = MenuList<MenuServerCard>;

/// One catalog generation and its last resolved artwork. The catalog is copy-on-write.
#[derive(Default)]
pub(super) struct Featured(Option<(Cards, Cards)>);

impl Featured {
    /// Rechecks atlas references even on a quiet menu, sharing the painted list until an
    /// icon or its source card changes. Only a changed icon detaches the source storage.
    fn resolve(&mut self, cards: &mut Cards, icon: impl Fn(&str) -> Option<ui::IconRef>) {
        if cards.is_empty() {
            self.0 = None;
            return;
        }
        if let Some((source, painted)) = &self.0
            && cards.shares_storage(source)
            && painted
                .iter()
                .all(|card| card.icon == icon(&card.image_path))
        {
            *cards = painted.clone();
            return;
        }
        let source = cards.clone();
        for (index, card) in source.iter().enumerate() {
            let next = icon(&card.image_path);
            if next != card.icon {
                cards[index].icon = next;
            }
        }
        self.0 = Some((source, cards.clone()));
    }
}

/// New artwork can change pixels even if every icon keeps its atlas coordinates.
pub(super) fn sync_view(
    presentation: &mut UiPresentationRuntime,
    view: Option<MenuView>,
    featured: &mut Featured,
) -> bool {
    let Some(mut view) = view else {
        featured.0 = None;
        return presentation.set_menu_view(None);
    };
    let artwork = presentation.sync_menu_artwork_view(&view);
    featured.resolve(&mut view.featured, |path| {
        presentation.menu_artwork_icon(path)
    });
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
    fn cards_reuse_storage_until_the_catalog_or_atlas_changes() {
        let mut source: Cards = vec![MenuServerCard {
            name: "Fixture".into(),
            address: String::new(),
            caption: String::new(),
            image_path: "art".into(),
            icon: None,
        }]
        .into();
        let icon = ui::IconRef {
            page: 1,
            uv: [0, 0, 16, 16],
            color_mask: None,
            glint: false,
        };
        let mut cache = Featured::default();
        let mut first = source.clone();
        cache.resolve(&mut first, |_| Some(icon));
        let mut next = source.clone();
        cache.resolve(&mut next, |_| Some(icon));
        assert!(next.shares_storage(&first));
        assert_eq!(source[0].icon, None);
        let mut removed = source.clone();
        cache.resolve(&mut removed, |_| None);
        assert!(removed.shares_storage(&source));
        assert_eq!(first[0].icon, Some(icon));
        source[0].name = "Replacement".into();
        cache.resolve(&mut source, |_| None);
        assert_eq!(source[0].name, "Replacement");
    }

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
