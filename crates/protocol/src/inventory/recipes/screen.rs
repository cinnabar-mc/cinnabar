//! Recipes the non-crafting-table screens use, and the multi-recipe ids the
//! anvil names in its requests.

use bedrock_protocol_1_26_70::wire::Decode;
use std::sync::Arc;

use super::crafting::RecipeOutput;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenRecipeKind {
    Stonecutter,
    Cartography,
    SmithingTransform,
    SmithingTrim,
    Furnace,
    BlastFurnace,
    Smoker,
}

/// One accepted input of a screen recipe: an item name or a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenIngredient {
    pub name: Arc<str>,
    pub tag: bool,
    pub aux: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenRecipe {
    pub id: u32,
    pub kind: ScreenRecipeKind,
    /// Furnaces and stonecutter: the input. Cartography: one or two shapeless inputs. Smithing:
    /// template, base, addition.
    pub ingredients: Arc<[ScreenIngredient]>,
    /// Absent for smithing trims, which decorate the base item.
    pub output: Option<RecipeOutput>,
}

/// A special recipe (item repair, banner copy, ...) identified by its UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MultiRecipe {
    pub uuid: [u8; 16],
    pub id: u32,
}

/// Exact identifier of the item-repair multi recipe.
const REPAIR_MULTI_UUID: uuid::Uuid = uuid::Uuid::from_u128(1);
/// Exact identifier of the banner-on-shield special recipe.
const SHIELD_MULTI_UUID: uuid::Uuid = uuid::Uuid::from_u128(200);

/// The cartography-table multi recipes Bedrock advertises by UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CartographyMultiRecipe {
    Clone,
    Extend,
    Lock,
    Upgrade,
}

impl CartographyMultiRecipe {
    /// Exact identifier of the map-copy multi recipe.
    const CLONE_UUID: uuid::Uuid = uuid::Uuid::from_u128(0x442d85ed_8272_4543_a6f1_418f90ded05d);
    /// Exact identifier of the zoom-out multi recipe.
    const EXTEND_UUID: uuid::Uuid = uuid::Uuid::from_u128(0x8b36268c_1829_483c_a0f1_993b7156a8f2);
    /// Exact identifier of the map-lock multi recipe.
    const LOCK_UUID: uuid::Uuid = uuid::Uuid::from_u128(0x602234e4_cac1_4353_8bb7_b1ebff70024b);
    /// Exact identifier of the locator-map upgrade multi recipe.
    const UPGRADE_UUID: uuid::Uuid = uuid::Uuid::from_u128(0x98c84b38_1085_46bd_b1ce_dd38c159e6cc);

    /// Resolves a decoded multi-recipe identifier to its cartography operation.
    #[must_use]
    pub fn from_uuid(uuid: uuid::Uuid) -> Option<Self> {
        match uuid {
            Self::CLONE_UUID => Some(Self::Clone),
            Self::EXTEND_UUID => Some(Self::Extend),
            Self::LOCK_UUID => Some(Self::Lock),
            Self::UPGRADE_UUID => Some(Self::Upgrade),
            _ => None,
        }
    }

    /// This operation's exact UUID.
    #[must_use]
    pub const fn uuid(self) -> uuid::Uuid {
        match self {
            Self::Clone => Self::CLONE_UUID,
            Self::Extend => Self::EXTEND_UUID,
            Self::Lock => Self::LOCK_UUID,
            Self::Upgrade => Self::UPGRADE_UUID,
        }
    }
}

impl MultiRecipe {
    /// Decode the wire's little-endian UUID halves and match the exact repair identifier.
    #[must_use]
    pub fn is_repair(&self) -> bool {
        uuid::Uuid::decode_exact(&self.uuid).is_ok_and(|uuid| uuid == REPAIR_MULTI_UUID)
    }

    /// Matches the exact shield identifier after decoding the wire's UUID halves.
    pub fn is_shield(&self) -> bool {
        uuid::Uuid::decode_exact(&self.uuid).is_ok_and(|uuid| uuid == SHIELD_MULTI_UUID)
    }

    /// Resolves the cartography-table multi recipe this entry advertises.
    #[must_use]
    pub fn cartography_recipe(&self) -> Option<CartographyMultiRecipe> {
        uuid::Uuid::decode_exact(&self.uuid)
            .ok()
            .and_then(CartographyMultiRecipe::from_uuid)
    }
}

/// One item of a brewing recipe, by network id; a container change takes any `aux`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrewingItem {
    pub network_id: i32,
    pub aux: Option<i32>,
}

/// A brewing stand recipe: the potion vector's, or a container change's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrewingRecipe {
    pub input: BrewingItem,
    pub reagent: BrewingItem,
    pub output: BrewingItem,
}

/// Everything one CraftingData update advertises for the screens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenRecipes {
    pub recipes: Vec<ScreenRecipe>,
    pub multi: Vec<MultiRecipe>,
    /// The brewing stand's recipes; an update without any keeps the retained ones.
    pub brewing: Vec<BrewingRecipe>,
    /// Station recipes skipped because their inputs or output cannot be represented.
    pub skipped: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cartography_multi_recipes_decode_canonical_uuids() {
        use bedrock_protocol_1_26_70::wire::Encode;
        for (text, expected) in [
            (
                "442d85ed-8272-4543-a6f1-418f90ded05d",
                CartographyMultiRecipe::Clone,
            ),
            (
                "8b36268c-1829-483c-a0f1-993b7156a8f2",
                CartographyMultiRecipe::Extend,
            ),
            (
                "602234e4-cac1-4353-8bb7-b1ebff70024b",
                CartographyMultiRecipe::Lock,
            ),
            (
                "98c84b38-1085-46bd-b1ce-dd38c159e6cc",
                CartographyMultiRecipe::Upgrade,
            ),
        ] {
            let uuid = uuid::Uuid::parse_str(text).unwrap();
            assert_eq!(expected.uuid(), uuid);
            let wire = uuid.encode_to_vec().unwrap();
            let multi = MultiRecipe {
                uuid: wire.try_into().unwrap(),
                id: 1,
            };
            assert_eq!(multi.cartography_recipe(), Some(expected), "{text}");
        }
        assert_eq!(
            MultiRecipe {
                uuid: [0; 16],
                id: 1,
            }
            .cartography_recipe(),
            None
        );
    }

    #[test]
    fn only_the_exact_wire_uuid_is_repair() {
        for position in 0..16 {
            let mut uuid = [0; 16];
            uuid[position] = 1;
            assert_eq!(MultiRecipe { uuid, id: 1 }.is_repair(), position == 8);
        }
        assert!(
            !MultiRecipe {
                uuid: [0; 16],
                id: 1
            }
            .is_repair()
        );
    }
}
