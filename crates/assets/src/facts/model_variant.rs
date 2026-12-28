//! Typed artwork variants assigned by registry rules before model admission.

use serde::{Deserialize, Serialize};

/// Shared oxidation domain for copper block models.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum CopperAge {
    Unaffected,
    Exposed,
    Weathered,
    Oxidized,
}

/// Ordinary chest models; ender chests have their own block-entity renderer.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum ChestKind {
    Normal,
    Trapped,
    Copper(CopperAge),
}

/// Model-specific facts retained at block admission.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum BlockModelVariant {
    Skull(u8),
    Chest(ChestKind),
    Statue(CopperAge),
}

macro_rules! legacy_block_aliases {
    ($($alias:ident => $name:literal),+ $(,)?) => {
        /// Legacy pack schema keys shared by block textures and sound materials.
        #[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
        pub enum LegacyBlockAlias {
            $($alias),+
        }

        impl LegacyBlockAlias {
            /// Returns the pack schema key after registry membership has been resolved.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$alias => $name),+
                }
            }

            /// Whether a key is a known vanilla legacy alias.
            pub fn is_pack_key(key: &str) -> bool {
                matches!(key, $($name)|+)
            }
        }
    };
}

legacy_block_aliases! {
    Grass => "grass",
    Chain => "chain",
    SeaLantern => "seaLantern",
    TripWire => "tripWire",
    YellowFlower => "yellow_flower",
    RedFlower => "red_flower",
    Sapling => "sapling",
}
