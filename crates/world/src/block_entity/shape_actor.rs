//! Actor inputs decoded once, before collision and interaction queries.

use std::sync::Arc;

use super::{PistonMotion, ShulkerLid};
use crate::block_state_identity::{StateValue, state_identity};
use crate::{BlockEntityNbt, NbtValue};

#[cfg(test)]
mod tests;

/// Typed state needed to resolve piston-driven clipping geometry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ShapeActor {
    #[default]
    None,
    /// A piston's arm actor: the client motion its reported `State` drives, and the positions
    /// its `AttachedBlocks` held before the motion.
    Piston {
        motion: PistonMotion,
        attached: Arc<[[i32; 3]]>,
    },
    Moving {
        state_identity: [u8; 32],
        piston: [i32; 3],
        expanding: bool,
    },
    ShulkerBox(ShulkerLid),
}

impl ShapeActor {
    /// Projects admitted actor NBT into finite geometry inputs without retaining a parsed tree.
    pub(super) fn from_nbt(nbt: &BlockEntityNbt) -> Self {
        if !matches!(nbt.id(), Some("PistonArm" | "MovingBlock" | "ShulkerBox")) {
            return Self::None;
        }
        let Some(root) = nbt.parse() else {
            return Self::None;
        };
        if nbt.id() == Some("PistonArm") {
            // Only `State` sets the arm's motion. Missing or mistyped values mean retracted.
            let state = match root.get("State") {
                Some(NbtValue::Byte(value)) => value.to_le_bytes()[0],
                _ => 0,
            };
            return Self::Piston {
                motion: PistonMotion::reported_state(state),
                attached: attached_blocks(root.list("AttachedBlocks").unwrap_or(&[])),
            };
        }
        if nbt.id() == Some("ShulkerBox") {
            let facing = match root.get("facing") {
                Some(NbtValue::Byte(value)) => value.to_le_bytes()[0],
                _ => 0,
            };
            return Self::ShulkerBox(ShulkerLid::shut(facing));
        }
        let Some(block) = root.compound("movingBlock") else {
            return Self::None;
        };
        let Some(name) = block.string("name") else {
            return Self::None;
        };
        let Some(states) = block.compound("states") else {
            return Self::None;
        };
        let Some(values) = states
            .iter()
            .map(|(key, value)| match value {
                NbtValue::Byte(value) => Some((key, StateValue::Byte(*value))),
                NbtValue::Int(value) => Some((key, StateValue::Int(*value))),
                NbtValue::String(value) => Some((key, StateValue::String(value))),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Self::None;
        };
        let piston = ["pistonPosX", "pistonPosY", "pistonPosZ"].map(|key| match root.get(key) {
            Some(NbtValue::Int(value)) => *value,
            _ => 0,
        });
        Self::Moving {
            state_identity: state_identity(name, values),
            piston,
            expanding: matches!(root.get("expanding"), Some(NbtValue::Byte(value)) if *value != 0),
        }
    }
}

/// Reads consecutive X, Y and Z integers, dropping an incomplete last position.
fn attached_blocks(coordinates: &[NbtValue]) -> Arc<[[i32; 3]]> {
    let coordinate = |value: &NbtValue| match value {
        NbtValue::Int(value) => *value,
        _ => 0,
    };
    coordinates
        .as_chunks::<3>()
        .0
        .iter()
        .map(|position| position.each_ref().map(coordinate))
        .collect()
}
