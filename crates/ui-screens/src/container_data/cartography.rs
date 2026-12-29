//! The cartography table's mode picture, description and editable map name.

use inventory::CartographyMode;
use json_ui::{DataSource, Scalar};

use crate::container_source::{ContainerSource, StationOutput};

/// Binds the operation the inputs select and the name box over its predicted `output`.
pub(super) fn controls(
    source: &dyn ContainerSource,
    output: Option<&StationOutput>,
    data: &mut DataSource,
) {
    let mode = source.player().inventory.cartography_mode();
    for (name, active) in mode_bindings(mode) {
        data.set_global(name, Scalar::Bool(active));
    }
    let description = match mode {
        CartographyMode::None => String::new(),
        CartographyMode::Rename => text(source, "map.rename", "Rename Map"),
        CartographyMode::BasicMap => text(source, "map.basicMap", "Basic Map"),
        CartographyMode::LocatorMap => text(source, "map.locatorMap", "Map that Shows Players"),
        CartographyMode::Extend => text(source, "map.extendAndClear", "Zoom Out & Clear"),
        CartographyMode::Clone => text(source, "map.clone", "Copy Map"),
        CartographyMode::Lock => text(source, "map.lock", "Lock Map"),
    };
    data.set_global("#output_description", Scalar::Text(description));
    data.set_global(
        "#text_box_item_name",
        Scalar::Text(source.screen().cartography_name.to_owned()),
    );
    // An unnamed result shows its own item name; without a result the box stays blank.
    let placeholder = output
        .and_then(|output| output.default_name.as_deref())
        .unwrap_or_default();
    data.set_global(
        "#text_box_placeholder_name",
        Scalar::Text(placeholder.to_owned()),
    );
}

/// The seven mode bindings the vanilla cartography screen selects its map picture with.
fn mode_bindings(mode: CartographyMode) -> [(&'static str, bool); 7] {
    [
        ("#is_none_mode", mode == CartographyMode::None),
        ("#is_rename_mode", mode == CartographyMode::Rename),
        ("#is_basic_map_mode", mode == CartographyMode::BasicMap),
        ("#is_locator_map_mode", mode == CartographyMode::LocatorMap),
        ("#is_extend_mode", mode == CartographyMode::Extend),
        ("#is_clone_mode", mode == CartographyMode::Clone),
        ("#is_locked_mode", mode == CartographyMode::Lock),
    ]
}

/// The localized `key`, or its English text before a language loads.
fn text(source: &dyn ContainerSource, key: &str, fallback: &str) -> String {
    source
        .translation(key)
        .map_or_else(|| fallback.to_owned(), |text| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container_data::banner_tests::loom_fixture;

    #[test]
    fn each_mode_selects_exactly_one_picture() {
        for (mode, active) in [
            (CartographyMode::None, "#is_none_mode"),
            (CartographyMode::Rename, "#is_rename_mode"),
            (CartographyMode::BasicMap, "#is_basic_map_mode"),
            (CartographyMode::LocatorMap, "#is_locator_map_mode"),
            (CartographyMode::Extend, "#is_extend_mode"),
            (CartographyMode::Clone, "#is_clone_mode"),
            (CartographyMode::Lock, "#is_locked_mode"),
        ] {
            let bindings = mode_bindings(mode);
            let shown: Vec<_> = bindings
                .iter()
                .filter_map(|(name, shown)| shown.then_some(*name))
                .collect();
            assert_eq!(shown, [active], "{mode:?}");
        }
    }

    #[test]
    fn the_name_box_placeholder_is_the_result_items_own_name() {
        let mut source = loom_fixture();
        source.screen.cartography_name = "Island";
        let output = StationOutput {
            stack: protocol::NetworkItemStack::empty(),
            icon: None,
            durability: None,
            default_name: Some("Map".into()),
        };
        for (output, placeholder) in [(None, ""), (Some(&output), "Map")] {
            let mut data = DataSource::new();
            controls(&source, output, &mut data);
            let mut expected = DataSource::new();
            for (name, active) in mode_bindings(CartographyMode::None) {
                expected.set_global(name, Scalar::Bool(active));
            }
            expected.set_global("#output_description", Scalar::Text(String::new()));
            expected.set_global("#text_box_item_name", Scalar::Text("Island".into()));
            expected.set_global(
                "#text_box_placeholder_name",
                Scalar::Text(placeholder.into()),
            );
            assert_eq!(data, expected);
        }
    }
}
