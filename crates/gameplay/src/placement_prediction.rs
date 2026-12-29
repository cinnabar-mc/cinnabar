//! Click-dependent block states and placement validation before local world mutation.

use assets::facts::BlockProperty as P;
use std::ops::Range;

use assets::{
    NetworkIdMode,
    facts::{BlockStateIdentity as I, PlacementRule as R},
    registry::BlockTraits as T,
};
use sim::PaletteWorld;

use crate::{
    block_use::{BoxBounds, UseSurroundings, overlaps, placement_cell},
    movement::PhysicsCollisionRegistries,
    placement_stacking::stacked_placement_canonical,
    placement_state::{PlacementInput, merge_slab_state, resolve_placement_state},
    placement_support::{
        SupportRequirement, attachment_states, support_acceptance, support_requirement,
    },
    placement_turned::turned_states,
};

/// Frozen click and collision facts used for one admitted placement.
pub struct PlacementContext<'a> {
    pub clicked: [i32; 3],
    pub input: PlacementInput,
    pub surroundings: &'a UseSurroundings,
    /// The session's inclusive minimum and exclusive maximum build heights.
    pub build_height: Range<i32>,
}

/// A validated cell and store identity to commit after transport admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PredictedPlacement {
    pub position: [i32; 3],
    pub block: u32,
    pub additional: Vec<([i32; 3], u32)>,
    /// The water source `position` held, which a block that can contain one keeps in its
    /// liquid layer.
    pub contained_liquid: Option<u32>,
}

/// The facing of the end rod in `cell`, if one stands there.
fn rod_facing(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    world: &PaletteWorld<'_>,
    cell: [i32; 3],
) -> Option<u8> {
    let block = world.primary_runtime_id(cell).ok()?;
    if collisions.block_facts(mode, block).placement != R::EndRod {
        return None;
    }
    let states = serde_json::from_str(collisions.block_canonical_state(mode, block)?).ok()?;
    let facing = crate::placement_state::value(&states, P::FacingDirection.name())?;
    u8::try_from(facing.as_u64()?).ok()
}

/// Resolves a verified placement state; missing world or survival facts defer to the server.
pub fn predicted_placement(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    held: u32,
    world: &PaletteWorld<'_>,
    context: &PlacementContext<'_>,
) -> Option<PredictedPlacement> {
    if let Some((definition, state)) = collisions.custom_placement_state(mode, held) {
        return crate::placement_custom::predict(
            collisions, mode, held, definition, state, world, context,
        );
    }
    let fact = collisions.block_facts(mode, held);
    let identity = fact.identity?;
    let canonical = collisions.block_canonical_state(mode, held)?;
    let original = serde_json::from_str(canonical).ok()?;
    if context.input.face > 5 {
        return None;
    }
    let clicked = world.primary_runtime_id(context.clicked).ok()?;
    if fact.placement == R::Candle
        && context.input.face == 1
        && collisions.block_facts(mode, clicked).identity == fact.identity
    {
        let states = serde_json::from_str(collisions.block_canonical_state(mode, clicked)?).ok()?;
        if crate::placement_state::value(&states, P::Candles.name())?.as_u64()?
            >= crate::placement_state::maximum(fact, P::Candles)?
        {
            return None;
        }
    }
    if collisions.block_facts(mode, clicked) != context.surroundings.clicked {
        return None;
    }
    let (destination, free) = context
        .surroundings
        .destination(context.clicked, context.input.face);
    let merged = [
        (context.clicked, Some(context.input.face)),
        (destination, None),
    ]
    .into_iter()
    .filter(|(position, face)| face.is_some() || *position != context.clicked)
    .find_map(|(position, face)| {
        let existing = world.primary_runtime_id(position).ok()?;
        let state = collisions.block_canonical_state(mode, existing)?;
        if let Some((name, state)) = merge_slab_state(
            fact,
            canonical,
            collisions.block_facts(mode, existing),
            state,
            face,
        ) {
            return Some((position, name, state, false));
        }
        let stack_face = face.or_else(|| {
            (fact.placement == R::Candle || fact.placement == R::SeaPickle)
                .then_some(context.input.face)
        });
        stack_face
            .and_then(|face| {
                stacked_placement_canonical(
                    fact,
                    collisions.block_facts(mode, existing),
                    state,
                    face,
                )
            })
            .map(|state| (position, identity, state, fact.placement == R::Snow))
    });
    let position = merged.as_ref().map_or(destination, |merged| merged.0);
    if (merged.is_none() && !free) || !context.build_height.contains(&position[1]) {
        return None;
    }
    // A retained click must still refer to readable world data when it is admitted.
    let existing = world.primary_runtime_id(position).ok()?;
    if fact.placement == R::Candle
        || fact.placement == R::SeaPickle
        || fact.placement == R::Vine
        || fact.placement == R::WeepingVines
        || fact.placement == R::TwistingVines
        || fact.traits.contains(T::MULTIFACE)
    {
        use sim::CollisionWorld;
        let sample = world.block_physics(position).ok()?;
        if sample.layers.iter().any(|layer| {
            layer.flags.contains(sim::BlockPhysicsFlags::WATER)
                || layer.flags.contains(sim::BlockPhysicsFlags::LAVA)
        }) {
            return None;
        }
    }
    let replaced = collisions.block_facts(mode, existing);
    let submerged = merged.is_none()
        && replaced.traits.intersects(T::WATER | T::LAVA)
        && collisions
            .block_facts(mode, world.extra_runtime_id(position).ok()?)
            .traits
            .contains(T::AIR);
    if merged.is_none() && !replaced.traits.contains(T::AIR) && !submerged {
        return None;
    }
    let support = std::array::from_fn(|face| {
        let block = world
            .primary_runtime_id(placement_cell(position, face as u8))
            .ok()?;
        support_acceptance(
            fact,
            collisions.block_facts(mode, block),
            collisions.block_is_full_cube(mode, block),
        )
    });
    let door_pair =
        crate::placement_doors::door_states(fact, canonical, position, context.input.yaw, |cell| {
            let block = world.primary_runtime_id(cell).ok()?;
            Some(collisions.block_facts(mode, block))
        });
    let (placed_identity, mut states, full_cell) =
        if let Some((_, name, states, full_cell)) = merged {
            (name, states, full_cell)
        } else if let Some((name, states)) =
            crate::placement_signs::sign_states(fact, canonical, context.input)
        {
            (name, states, false)
        } else {
            let states = attachment_states(fact, &original, context.input, support)
                .or_else(|| {
                    crate::placement_facing::facing_states(
                        fact,
                        canonical,
                        position,
                        context.surroundings.player_box,
                        context.input.yaw,
                    )
                })
                .or_else(|| door_pair.as_ref().map(|pair| pair.0.clone()))
                .or_else(|| resolve_placement_state(fact, canonical, context.input))
                .or_else(|| {
                    let behind = placement_cell(position, context.input.face ^ 1);
                    let rod = rod_facing(collisions, mode, world, behind);
                    turned_states(fact, canonical, context.input, rod)
                })?;
            (identity, states, false)
        };
    let placed_id =
        collisions.block_state_runtime_id(mode, I::Compiled(placed_identity), &states)?;
    let placed_fact = collisions.block_facts(mode, placed_id);
    // Stacking existing snow skips the first-placement support check.
    let requirement = if full_cell {
        SupportRequirement::Independent
    } else {
        support_requirement(placed_fact, &states)
    };
    match requirement {
        SupportRequirement::Independent => {}
        SupportRequirement::Face(face) if support[usize::from(face)] == Some(true) => {}
        SupportRequirement::Face(_) | SupportRequirement::Unsupported => return None,
    }
    crate::placement_connections::states_for_neighbours(
        collisions,
        mode,
        world,
        position,
        placed_identity,
        &mut states,
    )?;
    let read = |position| {
        let block = world.primary_runtime_id(position).ok()?;
        Some((
            collisions.block_facts(mode, block),
            serde_json::from_str(collisions.block_canonical_state(mode, block)?).ok()?,
        ))
    };
    crate::placement_stairs::corner_states(placed_fact, &mut states, position, read)?;
    let block = collisions.block_state_runtime_id(mode, I::Compiled(placed_identity), &states)?;
    let mut neighbors = Vec::new();
    let door = placed_fact.traits.contains(T::DOOR);
    if door {
        if context.input.face != 1 {
            return None;
        }
        let upper_position = placement_cell(position, 1);
        if !context.build_height.contains(&upper_position[1])
            || !collisions
                .block_facts(mode, world.primary_runtime_id(upper_position).ok()?)
                .traits
                .contains(T::AIR)
        {
            return None;
        }
        let (_, upper) = door_pair?;
        let upper_block =
            collisions.block_state_runtime_id(mode, I::Compiled(placed_identity), &upper)?;
        neighbors.push((upper_position, upper_block));
    }
    if placed_fact.placement == R::Stair {
        for face in 2..=5 {
            let neighbor_position = placement_cell(position, face);
            let (name, mut neighbor) = read(neighbor_position)?;
            if name.placement != R::Stair {
                continue;
            }
            crate::placement_stairs::corner_states(
                name,
                &mut neighbor,
                neighbor_position,
                |cell| {
                    if cell == position {
                        Some((placed_fact, states.clone()))
                    } else {
                        read(cell)
                    }
                },
            )?;
            let neighbor_block =
                collisions.block_state_runtime_id(mode, I::Compiled(name.identity?), &neighbor)?;
            if world.primary_runtime_id(neighbor_position).ok()? != neighbor_block {
                neighbors.push((neighbor_position, neighbor_block));
            }
        }
    }
    let actor_overlap = |cell, local| {
        std::iter::once(&context.surroundings.player_box)
            .chain(&context.surroundings.actor_boxes)
            .any(|actor| overlaps(cell, local, *actor))
    };
    if full_cell && actor_overlap(position, ([0.0; 3], [1.0; 3])) {
        return None;
    }
    neighbors.push((position, block));
    for &(cell, runtime_id) in &neighbors {
        if cell != position && !door {
            continue;
        }
        let shapes = world
            .collision_shapes_with_updates(cell, runtime_id, &neighbors)
            .ok()?;
        if shapes.iter().any(|shape| {
            let local: BoxBounds = (
                [shape.min.x, shape.min.y, shape.min.z],
                [shape.max.x, shape.max.y, shape.max.z],
            );
            actor_overlap(cell, local)
        }) {
            return None;
        }
    }
    neighbors.pop();
    let holds_liquid = placed_fact.traits.contains(T::CAN_CONTAIN_LIQUID_SOURCE);
    // A liquid washes other non-solid blocks away, so those wait for the server.
    if submerged && !holds_liquid && !collisions.registry(mode).material_is_solid(block)? {
        return None;
    }
    let contained_liquid = (submerged
        && holds_liquid
        && replaced.traits.contains(T::WATER)
        && collisions.registry(mode).liquid_depth(existing) == Some(0))
    .then_some(existing);
    Some(PredictedPlacement {
        position,
        block,
        additional: neighbors,
        contained_liquid,
    })
}
