//! Portal surfaces, resting piston heads and default-coloured bed heads follow the primary block
//! palette, including chunks without NBT. `bed::settle` then removes or recolours bed heads
//! against their block entities.

use bevy::prelude::Vec3;
use render_model::{BlockEntityKind, BlockEntitySubmission};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};
use world::{BLOCKS_PER_SUB_CHUNK, ChunkKey, SUB_CHUNK_SIDE, SubChunk};

/// The portal surface `runtime_id` draws, if any.
pub(super) fn portal_kind(
    collisions: &super::PhysicsCollisionRegistries,
    mode: assets::NetworkIdMode,
    runtime_id: u32,
) -> Option<BlockEntityKind> {
    let backing = assets::facts::BlockEntityFacts::pinned().for_registry(
        runtime_id,
        mode,
        collisions.breg_sha256(),
    )?;
    match backing.entity.renderer {
        assets::facts::BlockEntityRenderer::EndPortal => Some(BlockEntityKind::EndPortal),
        assets::facts::BlockEntityRenderer::EndGateway => Some(BlockEntityKind::EndGateway),
        _ => None,
    }
}

/// One portal or gateway surface cell.
pub(super) type PortalCell = ([i32; 3], BlockEntityKind);

/// Palette results precede the NBT-dependent bed and piston filters.
pub(super) struct SectionScan {
    source: Weak<SubChunk>,
    defaults: Option<Vec<PortalCell>>,
    pub(super) cells: Vec<PortalCell>,
}

/// Updates only replaced sections and returns the highest changed section, including removals.
pub(super) fn refresh(
    key: ChunkKey,
    sections: &BTreeMap<i32, Arc<SubChunk>>,
    scans: &mut BTreeMap<i32, SectionScan>,
    mut classify: impl FnMut(u32) -> Option<BlockEntityKind>,
    mut settle: impl FnMut(&mut Vec<PortalCell>),
) -> Option<i32> {
    let mut highest = None;
    scans.retain(|&y, _| {
        if sections.contains_key(&y) {
            return true;
        }
        highest = Some(y);
        false
    });
    for (&y, section) in sections {
        if let Some(scan) = scans.get_mut(&y)
            && std::ptr::eq(scan.source.as_ptr(), Arc::as_ptr(section))
        {
            if let Some(defaults) = &scan.defaults {
                scan.cells.clone_from(defaults);
                settle(&mut scan.cells);
            }
            continue;
        }
        highest = highest.max(Some(y));
        let mut cells = sub_chunk_cells([key.x, y, key.z], section, &mut classify);
        let defaults = cells
            .iter()
            .any(|(_, kind)| {
                matches!(
                    kind,
                    BlockEntityKind::Bed(_) | BlockEntityKind::PistonArm(_)
                )
            })
            .then(|| cells.clone());
        if defaults.is_some() {
            settle(&mut cells);
        }
        scans.insert(
            y,
            SectionScan {
                source: Arc::downgrade(section),
                defaults,
                cells,
            },
        );
    }
    highest
}

/// The portal cells of the sub-chunk at `grid`, read from its primary palette.
fn sub_chunk_cells(
    grid: [i32; 3],
    sub_chunk: &SubChunk,
    classify: &mut impl FnMut(u32) -> Option<BlockEntityKind>,
) -> Vec<PortalCell> {
    let side = SUB_CHUNK_SIDE as i32;
    let [Some(bx), Some(by), Some(bz)] = grid.map(|value| value.checked_mul(side)) else {
        return Vec::new();
    };
    let Some(primary) = sub_chunk.storages().first() else {
        return Vec::new();
    };
    // Ordinary sub-chunks never need a per-block scan. Resolve just their small palette.
    let mut kinds = Vec::new();
    let mut slots = Vec::new();
    for (index, &id) in primary.palette().values().iter().enumerate() {
        if let Some(kind) = classify(id) {
            slots.resize(index + 1, None);
            slots[index] = Some(kinds.len());
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        return Vec::new();
    }
    let mut indices = [0; BLOCKS_PER_SUB_CHUNK];
    primary.palette_indices(&mut indices);
    let mut cells = Vec::new();
    for (linear, &index) in indices.iter().enumerate() {
        if let Some(&Some(slot)) = slots.get(index as usize) {
            let x = linear / (SUB_CHUNK_SIDE * SUB_CHUNK_SIDE);
            let z = linear / SUB_CHUNK_SIDE % SUB_CHUNK_SIDE;
            let y = linear % SUB_CHUNK_SIDE;
            cells.push((
                [bx + x as i32, by + y as i32, bz + z as i32],
                kinds[slot].clone(),
            ));
        }
    }
    cells
}

/// Submits the nearby cells `admit` accepts, with world lighting for beds and piston heads, up to
/// the submission limit.
pub(super) fn submit<'a>(
    submissions: &mut Vec<BlockEntitySubmission>,
    cells: impl IntoIterator<Item = &'a PortalCell>,
    eye: Vec3,
    mut admit: impl FnMut(&BlockEntityKind, [i32; 3]) -> bool,
    mut sample: impl FnMut([f32; 3]) -> (u8, u8),
) {
    for (block, kind) in cells {
        if submissions.len() >= super::MAX_SUBMISSIONS {
            return;
        }
        let center = Vec3::from_array(block.map(|value| value as f32 + 0.5));
        if center.distance_squared(eye) <= super::SCAN_RADIUS_BLOCKS * super::SCAN_RADIUS_BLOCKS
            && admit(kind, *block)
        {
            let light = match kind {
                BlockEntityKind::Bed(model) => super::bed::light(*model, *block, &mut sample),
                _ => {
                    super::piston_arms::light_sample(kind, *block).map_or(1.0.into(), |position| {
                        let (block, sky) = sample(position);
                        super::model_light(kind, block, sky)
                    })
                }
            };
            submissions.push(BlockEntitySubmission {
                block: *block,
                light,
                kind: kind.clone(),
            });
        }
    }
}

#[cfg(test)]
#[path = "portals_tests.rs"]
mod tests;
