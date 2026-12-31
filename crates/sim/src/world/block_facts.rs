//! Movement-relevant facts one block contributes to a physics sample.

use serde::{Deserialize, Serialize};

use super::WorldCollisionIdentity;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BlockPhysicsFlags(u8);

impl BlockPhysicsFlags {
    pub const CLIMBABLE: Self = Self(1 << 0);
    pub const WATER: Self = Self(1 << 1);
    pub const LAVA: Self = Self(1 << 2);
    pub const COBWEB: Self = Self(1 << 3);
    pub const POWDER_SNOW: Self = Self(1 << 4);
    pub const SCAFFOLDING: Self = Self(1 << 5);
    pub const PASSABLE: Self = Self(1 << 6);
    /// Qualifies [`Self::CLIMBABLE`]: sneaking slides down the block instead of holding on.
    pub const NO_CLIMB_HOLD: Self = Self(1 << 7);
    /// Bits permitted in the vanilla physics registry. NO_CLIMB_HOLD is session-only.
    pub const KNOWN_BITS: u8 = (1 << 7) - 1;

    /// A ladder supplied by the session may let sneaking players slide down.
    #[must_use]
    pub const fn climbable(hold: bool) -> Self {
        if hold {
            Self::CLIMBABLE
        } else {
            Self(Self::CLIMBABLE.0 | Self::NO_CLIMB_HOLD.0)
        }
    }

    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !Self::KNOWN_BITS == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Powder snow also counts as climbable for an actor that can stand on it.
    #[must_use]
    pub const fn climbable_for(self, can_stand_on_snow: bool) -> bool {
        self.contains(Self::CLIMBABLE) || (can_stand_on_snow && self.contains(Self::POWDER_SNOW))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum SurfaceResponse {
    #[default]
    None,
    Slime,
    Bed,
    Honey,
    SoulSand,
    BubbleUp,
    BubbleDown,
    Geyser,
    Carpet,
    /// Slows boats that touch it.
    LilyPad,
    /// Slime that a piston is moving, which throws a landing body back but slows no one on it.
    MovedSlime,
}

impl SurfaceResponse {
    #[must_use]
    pub const fn from_primitive(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::None),
            1 => Some(Self::Slime),
            2 => Some(Self::Bed),
            3 => Some(Self::Honey),
            4 => Some(Self::SoulSand),
            5 => Some(Self::BubbleUp),
            6 => Some(Self::BubbleDown),
            7 => Some(Self::Geyser),
            8 => Some(Self::Carpet),
            9 => Some(Self::LilyPad),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockPhysicsFacts {
    pub friction: f64,
    pub horizontal_speed_factor: f64,
    pub vertical_speed_factor: f64,
    pub fluid_height_blocks: f64,
    pub flags: BlockPhysicsFlags,
    pub surface_response: SurfaceResponse,
}

impl BlockPhysicsFacts {
    /// Whether the block's material is water or lava.
    #[must_use]
    pub const fn is_liquid(&self) -> bool {
        self.flags.contains(BlockPhysicsFlags::WATER)
            || self.flags.contains(BlockPhysicsFlags::LAVA)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlockPhysicsSample {
    pub layers: Box<[BlockPhysicsFacts]>,
    pub identity: WorldCollisionIdentity,
}

/// The two wire layers fit inline. Edited and synthetic worlds can supply more.
pub enum PhysicsLayers {
    Single(BlockPhysicsFacts),
    Pair([BlockPhysicsFacts; 2]),
    Owned(Box<[BlockPhysicsFacts]>),
}

impl AsRef<[BlockPhysicsFacts]> for PhysicsLayers {
    fn as_ref(&self) -> &[BlockPhysicsFacts] {
        match self {
            Self::Single(layer) => std::slice::from_ref(layer),
            Self::Pair(layers) => layers,
            Self::Owned(layers) => layers,
        }
    }
}

impl BlockPhysicsSample {
    #[must_use]
    pub fn primary(&self) -> &BlockPhysicsFacts {
        self.layers
            .first()
            .expect("every block physics sample contains an explicit primary layer")
    }

    /// The layer vanilla's liquid lookup reads: the second when it holds a liquid, as in
    /// seagrass, kelp and other waterlogged blocks, else the primary.
    #[must_use]
    pub fn liquid(&self) -> &BlockPhysicsFacts {
        self.layers
            .get(1)
            .filter(|facts| facts.is_liquid())
            .unwrap_or_else(|| self.primary())
    }
}
