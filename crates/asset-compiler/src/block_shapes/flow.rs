//! Vanilla material/flow facts per block; geometry flags do not establish them.

use assets::block_shapes::CompiledFlow;
use assets::{
    ModelFamily, ModelStateField, RegistryRecord,
    facts::{BlockProperty, block::RESERVED_BLOCK_NAME, shape::ShapeTraits},
    registry::BlockTraits,
};

const ALL_FACES: u8 = 0x3f;

/// Compiles the material, liquid depth and open faces of a state.
///
/// Blocks are solid and block motion unless the policy lists them. The movement
/// census rejects unreviewed identifiers, so a new block cannot take that default
/// unnoticed.
pub(super) fn facts(record: &RegistryRecord, shapes: ShapeTraits) -> Option<CompiledFlow> {
    if record.name.as_ref() == RESERVED_BLOCK_NAME {
        return None;
    }
    // The water of a bubble column is the block in its extra layer.
    let bubbles = shapes.contains(ShapeTraits::BUBBLE_COLUMN);
    let liquid = record
        .traits
        .intersects(BlockTraits::WATER | BlockTraits::LAVA)
        && !bubbles;
    let liquid_depth = if liquid {
        let depth = record
            .model_state
            .get(ModelStateField::LiquidDepth)
            .and_then(|depth| u8::try_from(depth).ok())
            .filter(|depth| *depth < 16)?;
        Some(depth)
    } else {
        None
    };
    let open = liquid
        || bubbles
        || record.traits.contains(BlockTraits::AIR)
        || shapes.contains(ShapeTraits::FLOW_OPEN);
    let closed = closed_face(record, shapes)?;
    Some(CompiledFlow {
        blocks_motion: !open && !shapes.contains(ShapeTraits::FLOW_SOLID_ONLY),
        is_solid: !open && !shapes.contains(ShapeTraits::FLOW_MOTION_ONLY),
        blocked_faces: 0,
        allowed_faces: ALL_FACES & !closed,
        stairs: record.model_family == ModelFamily::Stair,
        liquid_depth,
    })
}

/// Returns the mask of faces a state closes to liquid by its own shape.
///
/// Sculk sensors and heavy cores also close their bottom, which no flow query reads.
fn closed_face(record: &RegistryRecord, shapes: ShapeTraits) -> Option<u8> {
    const DOWN: u8 = 1 << 0;
    const UP: u8 = 1 << 1;
    const NORTH: u8 = 1 << 2;
    const SOUTH: u8 = 1 << 3;
    const WEST: u8 = 1 << 4;
    const EAST: u8 = 1 << 5;

    let slab = record.model_family == ModelFamily::Slab && !super::state::is_double_slab(record);
    if record.model_family == ModelFamily::Stair {
        let state = super::state::State::read(record)?;
        let back = [EAST, WEST, SOUTH, NORTH]
            .get(usize::try_from(state.number(BlockProperty::WeirdoDirection)?).ok()?)
            .copied()?;
        let flat = if state.bit(BlockProperty::UpsideDownBit)? {
            UP
        } else {
            DOWN
        };
        Some(back | flat)
    } else if slab {
        let state = super::state::State::read(record)?;
        let half = state.text(BlockProperty::MinecraftVerticalHalf)?;
        Some(if half == "top" { UP } else { DOWN })
    } else if shapes.contains(ShapeTraits::SHELF) {
        // Vanilla reads the cardinal index (south, west, north, east) as a face
        // and closes the opposite one.
        [UP, DOWN, SOUTH, NORTH]
            .get(usize::try_from(super::state::State::read(record)?.direction()?).ok()?)
            .copied()
    } else {
        Some(0)
    }
}
