use std::sync::Arc;

use pack_entity_compiler::BlockMolang;
use protocol::{CustomBlock, CustomBlockPhysics, CustomBlocks, CustomPhysicalComponents};

type Condition<'a> = (BlockMolang, &'a CustomPhysicalComponents);

/// Parses only conditions that can change physical components.
fn conditions(block: &CustomBlock) -> (Vec<Condition<'_>>, usize) {
    let mut skipped = 0;
    let conditions = block
        .visual
        .permutations
        .iter()
        .filter_map(|permutation| {
            let physical = &permutation.physical;
            if !physical.affects_physics() {
                return None;
            }
            match BlockMolang::parse(&permutation.condition) {
                Some(expression) => Some((expression, physical)),
                None => {
                    skipped += 1;
                    None
                }
            }
        })
        .collect();
    (conditions, skipped)
}

/// Resolves one physical state and records conditions whose values are unknown.
fn evaluate(
    block: &CustomBlock,
    values: &[protocol::CustomStateValue],
    conditions: &[Condition<'_>],
    complete: &mut bool,
) -> CustomBlockPhysics {
    let mut physics = block.base_physics();
    for (condition, physical) in conditions {
        let Some(value) = crate::block_condition::evaluate(condition, block, values) else {
            *complete = false;
            continue;
        };
        if !BlockMolang::holds(value) {
            continue;
        }
        if let Some(collision) = &physical.collision {
            physics.collides = collision.enabled;
            physics.collision_boxes.clone_from(&collision.boxes);
        }
        if let Some(offset) = physical.random_offset {
            physics.random_offset = Some(offset);
        }
        if let Some(transform) = physical.transformation {
            physics.transformation = Some(transform);
        }
        if let Some(selection) = physical.selection {
            physics.selection = selection;
        }
        if let Some(friction) = physical.friction {
            physics.friction = Some(friction);
        }
        if let Some(masks) = physical.liquid_masks {
            physics.liquid_masks = Some(masks);
        }
        if let Some(climbable) = physical.climbable {
            physics.climbable = Some(climbable);
        }
    }
    physics
}

/// Materializes state components once; registries never evaluate conditions while moving.
pub(crate) fn resolve(blocks: &mut CustomBlocks) {
    for block in Arc::make_mut(&mut blocks.blocks) {
        block.state_physics_complete = false;
        if block.visual.materialization_disabled {
            continue;
        }
        let (conditions, skipped) = conditions(block);
        blocks.skipped += skipped;
        if conditions.is_empty() {
            block.state_physics_complete = !block.visual.components_incomplete && skipped == 0;
            continue;
        }
        // Use the same admitted palette as rendering. A second session-wide cutoff would
        // silently give later blocks their base boxes even when their states are known.
        let states = block.hashed_states();
        if states.len() != block.state_count as usize {
            blocks.skipped += 1;
            continue;
        }
        let mut evaluated = true;
        block.state_physics = states
            .iter()
            .map(|state| evaluate(block, &state.values, &conditions, &mut evaluated))
            .collect();
        if !evaluated {
            blocks.skipped += 1;
        }
        block.state_physics_complete =
            !block.visual.components_incomplete && skipped == 0 && evaluated;
    }
}

#[cfg(test)]
fn state_physics(
    block: &CustomBlock,
    state: u32,
) -> (
    bool,
    Option<Arc<[protocol::CustomBox]>>,
    protocol::CustomSelection,
) {
    let (conditions, _) = conditions(block);
    let mut complete = true;
    let physics = block.state_values(state).map_or_else(
        || block.base_physics(),
        |values| evaluate(block, &values, &conditions, &mut complete),
    );
    (physics.collides, physics.collision_boxes, physics.selection)
}

#[cfg(test)]
mod tests;
