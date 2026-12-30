//! Item uses on a block whose result only the server resolves.

use super::{GLASS_BOTTLE_IDENTIFIER, ItemTraits, SPAWN_EGG_SUFFIX, is_boat_item};

/// Whether `item` may act on `block` in a way the client does not predict, such as an axe
/// stripping a log. Errs toward `true`, since callers then leave the click to the server.
pub fn may_use_on_block(traits: ItemTraits, item: &str, block: &str) -> bool {
    let block = block.strip_prefix("minecraft:").unwrap_or(block);
    let soil = matches!(
        block,
        "grass_block" | "dirt" | "coarse_dirt" | "dirt_with_roots"
    );
    let wood = ["_log", "_wood", "_stem", "_hyphae", "bamboo_block"]
        .iter()
        .any(|suffix| block.ends_with(suffix));
    item.ends_with(SPAWN_EGG_SUFFIX)
        || is_boat_item(item)
        || traits.contains(ItemTraits::FLINT_AND_STEEL)
        || traits.contains(ItemTraits::AXE)
            && (block.contains("copper") || wood && !block.starts_with("stripped_"))
        || traits.contains(ItemTraits::HOE) && (soil || block == "grass_path")
        || traits.contains(ItemTraits::SHOVEL)
            && (soil || matches!(block, "podzol" | "mycelium") || block.ends_with("campfire"))
        || traits.contains(ItemTraits::SHEARS)
            && matches!(block, "pumpkin" | "beehive" | "bee_nest")
        || match item.strip_prefix("minecraft:").unwrap_or(item) {
            "bone_meal" | "fire_charge" | "armor_stand" | "painting" => true,
            "end_crystal" => matches!(block, "obsidian" | "bedrock"),
            "ender_eye" => block == "end_portal_frame",
            "honeycomb" => block.contains("copper"),
            name if name.ends_with("minecart") => block.ends_with("rail"),
            _ => {
                item == GLASS_BOTTLE_IDENTIFIER
                    && matches!(
                        block,
                        "water" | "flowing_water" | "cauldron" | "beehive" | "bee_nest"
                    )
            }
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_items_that_can_change_the_block_claim_the_click() {
        let none = ItemTraits::default();
        for (traits, item, block, expected) in [
            (ItemTraits::AXE, "iron_axe", "oak_log", true),
            (ItemTraits::AXE, "iron_axe", "stripped_oak_log", false),
            (ItemTraits::AXE, "iron_axe", "stone", false),
            (ItemTraits::PICKAXE, "iron_pickaxe", "oak_log", false),
            (ItemTraits::HOE, "iron_hoe", "dirt", true),
            (ItemTraits::HOE, "iron_hoe", "farmland", false),
            (ItemTraits::SHOVEL, "iron_shovel", "grass_block", true),
            (none, "bone_meal", "wheat", true),
            (none, "pig_spawn_egg", "stone", true),
            (none, "oak_boat", "water", true),
            (none, "glass_bottle", "water", true),
            (none, "glass_bottle", "stone", false),
            (none, "stick", "oak_log", false),
        ] {
            assert_eq!(
                may_use_on_block(
                    traits,
                    &format!("minecraft:{item}"),
                    &format!("minecraft:{block}")
                ),
                expected,
                "{item} on {block}"
            );
        }
    }
}
