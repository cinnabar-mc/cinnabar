//! Buckets and bottles whose use on a block the client predicts.

use super::{EMPTY_BUCKET_IDENTIFIER, GLASS_BOTTLE_IDENTIFIER, VanillaItem};

const LAVA_BUCKET_IDENTIFIER: &str = "minecraft:lava_bucket";
const POWDER_SNOW_BUCKET_IDENTIFIER: &str = "minecraft:powder_snow_bucket";

/// What a bucket or bottle holds, as far as its use on a block is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VesselKind {
    Empty,
    Water,
    /// Water carrying a creature, which only the server spawns.
    Creature,
    Lava,
    PowderSnow,
    WaterBottle,
    EmptyBottle,
}

impl VesselKind {
    /// Classifies an item whose use on a block the client predicts.
    pub fn from_identifier(identifier: &str, metadata: u32) -> Option<Self> {
        const WATER_BUCKET: &str = VanillaItem::WaterBucket.identifier();
        match identifier {
            EMPTY_BUCKET_IDENTIFIER => (metadata == 0).then_some(Self::Empty),
            WATER_BUCKET => Some(Self::Water),
            LAVA_BUCKET_IDENTIFIER => Some(Self::Lava),
            POWDER_SNOW_BUCKET_IDENTIFIER => Some(Self::PowderSnow),
            "minecraft:cod_bucket"
            | "minecraft:salmon_bucket"
            | "minecraft:tropical_fish_bucket"
            | "minecraft:pufferfish_bucket"
            | "minecraft:axolotl_bucket"
            | "minecraft:tadpole_bucket" => Some(Self::Creature),
            "minecraft:potion" => (metadata == 0).then_some(Self::WaterBottle),
            _ => None,
        }
    }

    /// The item a use leaves in the hand, or `None` for contents no use leaves behind.
    pub const fn identifier(self) -> Option<&'static str> {
        match self {
            Self::Empty => Some(EMPTY_BUCKET_IDENTIFIER),
            Self::Water => Some(VanillaItem::WaterBucket.identifier()),
            Self::Lava => Some(LAVA_BUCKET_IDENTIFIER),
            Self::PowderSnow => Some(POWDER_SNOW_BUCKET_IDENTIFIER),
            Self::EmptyBottle => Some(GLASS_BOTTLE_IDENTIFIER),
            Self::Creature | Self::WaterBottle => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Filled buckets name the item they classify from; an empty bottle has no predicted use.
    #[test]
    fn vessels_round_trip_through_their_items() {
        for kind in [
            VesselKind::Empty,
            VesselKind::Water,
            VesselKind::Lava,
            VesselKind::PowderSnow,
        ] {
            let identifier = kind.identifier().unwrap();
            assert_eq!(VesselKind::from_identifier(identifier, 0), Some(kind));
        }
        assert_eq!(
            VesselKind::from_identifier(GLASS_BOTTLE_IDENTIFIER, 0),
            None
        );
        assert_eq!(
            VesselKind::from_identifier(EMPTY_BUCKET_IDENTIFIER, 8),
            None
        );
        assert_eq!(VesselKind::from_identifier("minecraft:potion", 5), None);
    }
}
