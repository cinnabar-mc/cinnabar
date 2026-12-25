//! Pouring and filling buckets and bottles, which vanilla applies to the client's world at once.

use super::placement_cell;
use crate::movement::PhysicsCollisionRegistries;
use assets::{
    NetworkIdMode,
    facts::{BlockFact, VesselKind, block},
    registry::BlockTraits as T,
};

/// The cells a bucket use changes, as `(position, layer, runtime id)`, and the item left over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VesselUse {
    /// Empty when the use succeeds without changing a block.
    pub cells: Vec<([i32; 3], u32, u32)>,
    pub cell: [i32; 3],
    pub result: VesselKind,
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

impl VesselWorld<'_, '_> {
    /// Resolves `vessel`'s use on `clicked`'s `face`, or `None` when it fails or needs an
    /// unreadable cell.
    pub fn use_on(&self, vessel: VesselKind, clicked: [i32; 3], face: u8) -> Option<VesselUse> {
        match vessel {
            VesselKind::Empty => self.fill(clicked),
            VesselKind::WaterBottle => self.wet(clicked),
            VesselKind::EmptyBottle => None,
            _ => self.pour(vessel, clicked, face),
        }
    }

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

    fn pour(&self, vessel: VesselKind, clicked: [i32; 3], face: u8) -> Option<VesselUse> {
        let target = self.cell(clicked)?.main;
        let into_clicked = match vessel {
            VesselKind::Water => target.traits.contains(T::CAN_CONTAIN_LIQUID_SOURCE),
            VesselKind::Creature => target.traits.contains(T::WATER),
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
        let water = matches!(vessel, VesselKind::Water | VesselKind::Creature);
        let holds_liquid = main.traits.contains(T::CAN_CONTAIN_LIQUID_SOURCE);
        if vessel == VesselKind::PowderSnow {
            if !main.traits.contains(T::REPLACEABLE) {
                return None;
            }
        } else if !extra.traits.intersects(T::WATER | T::LAVA)
            && (solid && !(vessel == VesselKind::Water && holds_liquid)
                || main.traits.contains(T::PORTAL)
                || !extra.traits.contains(T::AIR))
        {
            return None;
        }
        let poured = |cells| VesselUse {
            cells,
            cell: position,
            result: VesselKind::Empty,
        };
        if water && self.evaporates {
            return Some(poured(Vec::new()));
        }
        let block = self.block(match vessel {
            VesselKind::Lava => block::LAVA_IDENTIFIER,
            VesselKind::PowderSnow => block::POWDER_SNOW_IDENTIFIER,
            _ => block::WATER_IDENTIFIER,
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
        block::becomes_mud(self.collisions.block_identifier(self.mode, clicked)?).then_some(
            VesselUse {
                cells: vec![(position, 0, self.block(block::MUD_IDENTIFIER)?)],
                cell: position,
                result: VesselKind::EmptyBottle,
            },
        )
    }

    fn fill(&self, position: [i32; 3]) -> Option<VesselUse> {
        let cell = self.cell(position)?;
        let air = self.block(block::AIR_IDENTIFIER)?;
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
                .is(cell.main_id, block::POWDER_SNOW_IDENTIFIER)
                .then(|| filled(vec![(position, 0, air)], VesselKind::PowderSnow))
                .flatten();
        }
        if liquid.traits.contains(T::LAVA) {
            return filled(vec![(position, 0, air)], VesselKind::Lava);
        }
        // Water boxed in by sources and solid blocks refills itself, so vanilla never removes it.
        if self.refills(position)? {
            return filled(Vec::new(), VesselKind::Water);
        }
        if cell.extra.traits.contains(T::AIR) {
            return filled(vec![(position, 0, air)], VesselKind::Water);
        }
        let mut cells = vec![(position, 1, air)];
        if self.is(cell.main_id, block::BUBBLE_COLUMN_IDENTIFIER) {
            cells.push((position, 0, air));
        }
        filled(cells, VesselKind::Water)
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
