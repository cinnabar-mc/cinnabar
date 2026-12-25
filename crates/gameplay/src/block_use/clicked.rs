//! Clicked blocks whose shape vanilla changes on the client before the server answers.

use super::{LocalUse, UseSurroundings, toggle_bit};
use crate::{movement::PhysicsCollisionRegistries, placement_state};
use assets::{
    NetworkIdMode,
    facts::{BlockProperty as P, BlockStateIdentity, block::AIR_IDENTIFIER},
};
use serde_json::{Map, Value};

/// Facings in the order of the yaw quadrant a player looking that way has.
const QUADRANTS: [&str; 4] = ["south", "west", "north", "east"];

impl LocalUse {
    /// A cake takes the press before the held item does, whether or not the player can eat.
    pub fn or_cake(self, surroundings: &UseSurroundings, holding: bool) -> Self {
        let cake = surroundings
            .clicked_canonical_state
            .as_deref()
            .and_then(|state| serde_json::from_str(state).ok())
            .is_some_and(|states: Map<String, Value>| states.contains_key(P::BiteCounter.name()));
        if cake && !(surroundings.sneaking && holding) {
            Self::Interact
        } else {
            self
        }
    }
}

fn states(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    block: u32,
) -> Option<Map<String, Value>> {
    serde_json::from_str(collisions.block_canonical_state(mode, block)?).ok()
}

fn with_states(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    block: u32,
    states: &Map<String, Value>,
) -> Option<u32> {
    let identity = collisions.block_facts(mode, block).identity?;
    collisions.block_state_runtime_id(mode, BlockStateIdentity::Compiled(identity), states)
}

/// The gate a use leaves behind. One that opens toward the player turns to swing away.
/// `yaw` is the player's, in degrees clockwise from south.
pub(super) fn toggled_gate(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    clicked: u32,
    yaw: f32,
) -> Option<u32> {
    let fact = collisions.block_facts(mode, clicked);
    let mut states = states(collisions, mode, clicked)?;
    let open = toggle_bit(fact, &states, P::OpenBit)?;
    let facing = P::MinecraftCardinalDirection.name();
    let quadrant = placement_state::yaw_quadrant(yaw)?;
    let opposes_player =
        placement_state::value(&states, facing)?.as_str() == Some(QUADRANTS[(quadrant + 2) % 4]);
    if !open && opposes_player {
        placement_state::set_value(&mut states, facing, QUADRANTS[quadrant].into())?;
    }
    placement_state::set_bit(&mut states, P::OpenBit.name(), !open)?;
    with_states(collisions, mode, clicked, &states)
}

/// The candle cake a full cake becomes when `held` is a candle.
pub fn candle_cake(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    clicked: u32,
    held: u32,
) -> Option<u32> {
    let states = states(collisions, mode, clicked)?;
    if placement_state::value(&states, P::BiteCounter.name())?.as_u64()? != 0 {
        return None;
    }
    let candle = collisions.block_identifier(mode, held)?;
    collisions.block_default_runtime_id(mode, &format!("{candle}_cake"))
}

/// The cake one eaten slice leaves, which is air after the last. `None` for other blocks.
pub fn eaten_cake(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    clicked: u32,
) -> Option<u32> {
    let last = placement_state::maximum(collisions.block_facts(mode, clicked), P::BiteCounter)?;
    let mut states = states(collisions, mode, clicked)?;
    let bites = placement_state::value(&states, P::BiteCounter.name())?.as_u64()?;
    if bites >= last {
        return collisions.block_default_runtime_id(mode, AIR_IDENTIFIER);
    }
    placement_state::set_value(&mut states, P::BiteCounter.name(), (bites + 1).into())?;
    with_states(collisions, mode, clicked, &states)
}
