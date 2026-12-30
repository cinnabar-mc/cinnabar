//! Every screen family's registration with the engine, in the order its catalog patches layer.

use std::sync::LazyLock;

use ui_engine::engine::screen::{Screen, ScreenRegistry};

static REGISTRY: LazyLock<ScreenRegistry> = LazyLock::new(compose);

/// The registry the engine and the server-pack workers share.
pub(in crate::ui_runtime::presentation) fn registry() -> &'static ScreenRegistry {
    &REGISTRY
}

fn compose() -> ScreenRegistry {
    let mut registry = ScreenRegistry::new(ui_screens::menu_screens::retail_context());
    for &reference in json_ui::ENGINE_SCREENS {
        registry.screen(reference);
    }
    ui_screens::credits_screen::CreditsScreen::register(&mut registry);
    ui_screens::hud::register(&mut registry);
    let (path, bytes) = assets::TOUCH_UTILITIES_ICON;
    registry.builtin_image(path, bytes);
    let catalog = registry.catalog_mut();
    // A server HUD uses the item text frame at the user's background opacity.
    // Set the built-in template before layering so the pack can still override it.
    catalog.restore_before(ui_engine::engine::pack_catalog::CarrierRestore {
        authored: |catalog, files| {
            catalog
                .overlay_controls(
                    files
                        .iter()
                        .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
                )
                .iter()
                .any(|control| {
                    // Styling chat alone leaves the selected item in the built-in HUD.
                    control.namespace == "hud"
                        && !control.name.starts_with("chat_")
                        && !control.name.starts_with("root_panel/chat_stack")
                })
        },
        restore: |catalog, _| {
            if let Some(item) = catalog.lookup_mut("hud", "java_item_name_text") {
                item.props
                    .insert("$show_text_background".into(), true.into());
            }
        },
    });
    catalog.layer_builtin(ui_screens::menu_renderers::install_brand_overlays);
    catalog.layer_builtin(ui_screens::menu_policy::apply);
    catalog.after_layers(|catalog, _| {
        ui_screens::menu_policy::apply(catalog);
        Vec::new()
    });
    catalog.layer_builtin(ui_screens::loading_screen::install_brand_layout);
    catalog.layer_builtin(ui_screens::disconnect_retry::install);
    catalog.layer_builtin(ui_screens::emote_screen::install);
    catalog.restore_before(ui_engine::engine::pack_catalog::CarrierRestore {
        authored: ui_screens::emote_screen::replaced,
        restore: ui_screens::emote_screen::uninstall,
    });
    ui_screens::chat_screen::register(&mut registry);
    ui_screens::death_screen::register(&mut registry);
    oreui::OreUiScreen::register(&mut registry);
    registry
}
