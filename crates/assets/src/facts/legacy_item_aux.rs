//! Legacy colour auxiliary values carried by flattened white base items.
//!
//! Bedrock keeps the original positive network ID on one white member of each
//! coloured block-item family while the other colours have negative IDs. Servers
//! still encode the old data value in the low half of an item key, so a flattened
//! white base item with a nonzero aux selects its coloured sibling. The mapping is
//! derived from the pinned retail registry rather than maintained by hand.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::item::retail;

/// Bedrock legacy data-value colour order, white through black.
const COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// A flattened colour sibling and its pinned retail network ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LegacyColorSibling {
    pub identifier: &'static str,
    pub network_id: i32,
}

/// Returns the flattened colour sibling selected by a legacy aux value.
///
/// Only the white member of a coloured family (with all other colours carrying
/// negative IDs) and aux values 1..=15 map; metadata 0 and other items keep their
/// own key.
#[must_use]
pub fn legacy_color_sibling(identifier: &str, metadata: u32) -> Option<LegacyColorSibling> {
    if metadata == 0 || metadata >= COLORS.len() as u32 {
        return None;
    }
    let variants = families().get(identifier)?;
    Some(variants[metadata as usize])
}

/// Returns the flattened colour identifier selected by a legacy aux value.
#[must_use]
pub fn legacy_color_variant(identifier: &str, metadata: u32) -> Option<&'static str> {
    legacy_color_sibling(identifier, metadata).map(|sibling| sibling.identifier)
}

fn families() -> &'static BTreeMap<&'static str, [LegacyColorSibling; 16]> {
    static FAMILIES: LazyLock<BTreeMap<&'static str, [LegacyColorSibling; 16]>> =
        LazyLock::new(build_families);
    &FAMILIES
}

fn build_families() -> BTreeMap<&'static str, [LegacyColorSibling; 16]> {
    let ids = parse_ids();
    let mut families = BTreeMap::new();
    for (&identifier, &network_id) in &ids {
        if !(0..=255).contains(&network_id) {
            continue;
        }
        let Some((namespace, base)) = identifier.split_once(':') else {
            continue;
        };
        let (prefix, suffix) = if let Some(suffix) = base.strip_prefix("white_") {
            ("", suffix)
        } else if let Some(suffix) = base.strip_prefix("hard_white_") {
            ("hard_", suffix)
        } else {
            continue;
        };
        let mut variants = [LegacyColorSibling {
            identifier: "",
            network_id: 0,
        }; 16];
        let complete = COLORS.iter().enumerate().all(|(index, color)| {
            let wanted = format!("{namespace}:{prefix}{color}_{suffix}");
            let Some((&key, &id)) = ids.get_key_value(wanted.as_str()) else {
                return false;
            };
            if (index == 0) != (id == network_id) || (index != 0 && id >= 0) {
                return false;
            }
            variants[index] = LegacyColorSibling {
                identifier: key,
                network_id: id,
            };
            true
        });
        if complete {
            families.insert(identifier, variants);
        }
    }
    families
}

fn parse_ids() -> BTreeMap<&'static str, i32> {
    let text = std::str::from_utf8(retail::SOURCE_BYTES).expect("retail item table is UTF-8");
    text.lines()
        .map(|line| {
            let (network_id, identifier) = line
                .split_once('\t')
                .expect("retail item row must contain an ID and identifier");
            (
                identifier,
                network_id
                    .parse::<i32>()
                    .expect("retail item ID must be an i32"),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_aux_selects_flattened_color_siblings() {
        assert_eq!(
            legacy_color_variant("minecraft:white_stained_glass_pane", 2),
            Some("minecraft:magenta_stained_glass_pane")
        );
        assert_eq!(
            legacy_color_variant("minecraft:white_stained_glass_pane", 10),
            Some("minecraft:purple_stained_glass_pane")
        );
        assert_eq!(
            legacy_color_variant("minecraft:white_wool", 2),
            Some("minecraft:magenta_wool")
        );
        assert_eq!(
            legacy_color_variant("minecraft:white_terracotta", 2),
            Some("minecraft:magenta_terracotta")
        );
        assert_eq!(
            legacy_color_variant("minecraft:white_concrete_powder", 15),
            Some("minecraft:black_concrete_powder")
        );
    }

    #[test]
    fn zero_unknown_and_non_legacy_keys_stay_unchanged() {
        assert_eq!(
            legacy_color_variant("minecraft:white_stained_glass_pane", 0),
            None
        );
        assert_eq!(
            legacy_color_variant("minecraft:white_stained_glass_pane", 16),
            None
        );
        assert_eq!(
            legacy_color_variant("minecraft:magenta_stained_glass_pane", 2),
            None
        );
        for identifier in [
            "minecraft:white_glazed_terracotta",
            "minecraft:white_cushion",
            "minecraft:white_harness",
            "minecraft:white_bundle",
            "minecraft:white_dye",
        ] {
            assert_eq!(legacy_color_variant(identifier, 2), None, "{identifier}");
        }
    }

    #[test]
    fn every_derived_family_resolves_all_nonwhite_colors() {
        let families = families();
        assert!(families.len() >= 8);
        for (&base, variants) in families {
            assert_eq!(legacy_color_variant(base, 0), None);
            for (index, variant) in variants.iter().enumerate().skip(1) {
                assert_eq!(legacy_color_sibling(base, index as u32), Some(*variant));
                assert_eq!(
                    legacy_color_variant(base, index as u32),
                    Some(variant.identifier)
                );
            }
            assert_eq!(legacy_color_variant(base, 16), None);
        }
        assert_eq!(
            legacy_color_sibling("minecraft:white_stained_glass_pane", 2)
                .unwrap()
                .network_id,
            parse_ids()["minecraft:magenta_stained_glass_pane"]
        );
    }
}
