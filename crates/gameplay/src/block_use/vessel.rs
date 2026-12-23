//! Pouring and filling buckets and bottles, which vanilla applies to the client's world at once.

use super::placement_cell;
use crate::movement::PhysicsCollisionRegistries;
use assets::{NetworkIdMode, facts::BlockFact, registry::BlockTraits as T};

const WATER: &str = "minecraft:water";
const LAVA: &str = "minecraft:lava";
const POWDER_SNOW: &str = "minecraft:powder_snow";
const BUBBLE_COLUMN: &str = "minecraft:bubble_column";
/// The blocks a water bottle turns into mud.
const MUDDIED: [&str; 3] = [
    "minecraft:dirt",
    "minecraft:coarse_dirt",
    "minecraft:dirt_with_roots",
];

/// What a bucket or bottle holds, as far as its use on a block is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vessel {
    Empty,
    Water,
    /// Water carrying a creature, which only the server spawns.
    Creature,
    Lava,
    PowderSnow,
    WaterBottle,
    EmptyBottle,
}

/// The cells a bucket use changes, as `(position, layer, runtime id)`, and the item left over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VesselUse {
    /// Empty when the use succeeds without changing a block.
    pub cells: Vec<([i32; 3], u32, u32)>,
    pub cell: [i32; 3],
    pub result: Vessel,
}

/// World reads a vessel's use depends on. An unreadable cell leaves the use to the server.
pub struct VesselWorld<'a, 'world> {
    pub collisions: &'a PhysicsCollisionRegistries,
    pub mode: NetworkIdMode,
    pub world: &'a sim::PaletteWorld<'world>,
    /// Whether poured water evaporates here, as it does in the Nether.
    pub evaporates: bool,
}

struct Cell {
    main: BlockFact,
    main_id: u32,
    extra: BlockFact,
    extra_id: u32,
}

impl Cell {
    /// Vanilla's liquid lookup: the extra layer unless it is air, then the main one.
    fn liquid(&self) -> (BlockFact, u32) {
        if self.extra.traits.contains(T::AIR) {
            (self.main, self.main_id)
        } else {
            (self.extra, self.extra_id)
        }
    }
}

impl Vessel {
    /// Classifies an item whose use on a block the client predicts.
    pub fn for_item(identifier: &str, metadata: u32) -> Option<Self> {
        match identifier {
            assets::facts::EMPTY_BUCKET_IDENTIFIER => (metadata == 0).then_some(Self::Empty),
            "minecraft:water_bucket" => Some(Self::Water),
            "minecraft:lava_bucket" => Some(Self::Lava),
            "minecraft:powder_snow_bucket" => Some(Self::PowderSnow),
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

    /// The item a use leaves in the hand.
    pub const fn item(self) -> Option<&'static str> {
        match self {
            Self::Empty => Some(assets::facts::EMPTY_BUCKET_IDENTIFIER),
            Self::Water => Some("minecraft:water_bucket"),
            Self::Lava => Some("minecraft:lava_bucket"),
            Self::PowderSnow => Some("minecraft:powder_snow_bucket"),
            Self::EmptyBottle => Some(assets::facts::GLASS_BOTTLE_IDENTIFIER),
            Self::Creature | Self::WaterBottle => None,
        }
    }

    /// Resolves a use on `clicked`'s `face`, or `None` when it fails or needs an unreadable cell.
    pub fn use_on(
        self,
        world: &VesselWorld<'_, '_>,
        clicked: [i32; 3],
        face: u8,
    ) -> Option<VesselUse> {
        match self {
            Self::Empty => world.fill(clicked),
            Self::WaterBottle => world.wet(clicked),
            Self::EmptyBottle => None,
            _ => world.pour(self, clicked, face),
        }
    }
}

impl VesselWorld<'_, '_> {
    fn cell(&self, position: [i32; 3]) -> Option<Cell> {
        let main_id = self.world.primary_runtime_id(position).ok()?;
        let extra_id = self.world.extra_runtime_id(position).ok()?;
        Some(Cell {
            main: self.collisions.block_facts(self.mode, main_id),
            main_id,
            extra: self.collisions.block_facts(self.mode, extra_id),
            extra_id,
        })
    }

    fn registry(&self) -> &sim::CollisionRegistry {
        self.collisions.registry(self.mode)
    }

    fn is(&self, runtime_id: u32, block: &str) -> bool {
        self.collisions.block_identifier(self.mode, runtime_id) == Some(block)
    }

    fn block(&self, block: &str) -> Option<u32> {
        self.collisions.block_default_runtime_id(self.mode, block)
    }

    fn is_source(&self, runtime_id: u32) -> bool {
        self.registry().liquid_depth(runtime_id) == Some(0)
    }

    fn pour(&self, vessel: Vessel, clicked: [i32; 3], face: u8) -> Option<VesselUse> {
        let target = self.cell(clicked)?.main;
        let into_clicked = match vessel {
            Vessel::Water => target.traits.contains(T::CAN_CONTAIN_LIQUID_SOURCE),
            Vessel::Creature => target.traits.contains(T::WATER),
            _ => false,
        };
        let mut position = if into_clicked {
            clicked
        } else {
            placement_cell(clicked, face)
        };
        let mut below = position;
        below[1] = below[1].checked_sub(1)?;
        // A pour onto a snow layer lands in the layer's own cell.
        if self.cell(below)?.main.traits.contains(T::SNOW_LAYER) {
            position = below;
        }
        let Cell {
            main,
            main_id,
            extra,
            ..
        } = self.cell(position)?;
        let air = main.traits.contains(T::AIR);
        let solid = !air && self.registry().material_is_solid(main_id)?;
        let water = matches!(vessel, Vessel::Water | Vessel::Creature);
        let holds_liquid = main.traits.contains(T::CAN_CONTAIN_LIQUID_SOURCE);
        if vessel == Vessel::PowderSnow {
            if !main.traits.contains(T::REPLACEABLE) {
                return None;
            }
        } else if !extra.traits.intersects(T::WATER | T::LAVA)
            && (solid && !(vessel == Vessel::Water && holds_liquid)
                || main.traits.contains(T::PORTAL)
                || !extra.traits.contains(T::AIR))
        {
            return None;
        }
        let poured = |cells| VesselUse {
            cells,
            cell: position,
            result: Vessel::Empty,
        };
        if water && self.evaporates {
            return Some(poured(Vec::new()));
        }
        let block = self.block(match vessel {
            Vessel::Lava => LAVA,
            Vessel::PowderSnow => POWDER_SNOW,
            _ => WATER,
        })?;
        let layer = if water && !air && holds_liquid {
            1
        } else if !solid {
            0
        } else {
            return None;
        };
        Some(poured(vec![(position, layer, block)]))
    }

    /// Turns dirt into mud, whose collision box is lower.
    fn wet(&self, position: [i32; 3]) -> Option<VesselUse> {
        let clicked = self.world.primary_runtime_id(position).ok()?;
        MUDDIED
            .iter()
            .any(|block| self.is(clicked, block))
            .then_some(VesselUse {
                cells: vec![(position, 0, self.block("minecraft:mud")?)],
                cell: position,
                result: Vessel::EmptyBottle,
            })
    }

    fn fill(&self, position: [i32; 3]) -> Option<VesselUse> {
        let cell = self.cell(position)?;
        let air = self.block(assets::facts::block::AIR_IDENTIFIER)?;
        let filled = |cells, result| {
            Some(VesselUse {
                cells,
                cell: position,
                result,
            })
        };
        let (liquid, liquid_id) = cell.liquid();
        if !liquid.traits.intersects(T::WATER | T::LAVA) || !self.is_source(liquid_id) {
            return self
                .is(cell.main_id, POWDER_SNOW)
                .then(|| filled(vec![(position, 0, air)], Vessel::PowderSnow))
                .flatten();
        }
        if liquid.traits.contains(T::LAVA) {
            return filled(vec![(position, 0, air)], Vessel::Lava);
        }
        // Water boxed in by sources and solid blocks refills itself, so vanilla never removes it.
        if self.refills(position)? {
            return filled(Vec::new(), Vessel::Water);
        }
        if cell.extra.traits.contains(T::AIR) {
            return filled(vec![(position, 0, air)], Vessel::Water);
        }
        let mut cells = vec![(position, 1, air)];
        if self.is(cell.main_id, BUBBLE_COLUMN) {
            cells.push((position, 0, air));
        }
        filled(cells, Vessel::Water)
    }

    fn refills(&self, position: [i32; 3]) -> Option<bool> {
        for face in 0..6 {
            let (neighbor, runtime_id) = self.cell(placement_cell(position, face))?.liquid();
            let source = neighbor.traits.contains(T::WATER) && self.is_source(runtime_id);
            if !source && !self.is_solid_cube(neighbor, runtime_id) {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Approximates vanilla's opaque full-block flag from shape, material and render layer.
    fn is_solid_cube(&self, fact: BlockFact, runtime_id: u32) -> bool {
        const UNIT: sim::Aabb = sim::Aabb {
            min: sim::Vec3::new(0.0, 0.0, 0.0),
            max: sim::Vec3::new(1.0, 1.0, 1.0),
        };
        !fact.traits.intersects(T::TRANSLUCENT | T::CUTOUT)
            && self.registry().material_is_solid(runtime_id) == Some(true)
            && self.registry().collision_shapes(runtime_id) == Some(&[UNIT])
    }
}
