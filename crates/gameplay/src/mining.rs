//! Frozen interaction selection, targets and pick reach shared by mining and block use.

use inventory::inventory_ledger::PlayerInventorySlot;
use protocol::identity::FifoSequence;

use render_api::PoseGeneration;
use semantic_input::identity::{InputAuthorityGeneration, InputSequence};
use simulation_clock::PhysicsTick;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};

use protocol::{PlayerAuthInputInteractions, PlayerInputMode, VerifiedNetworkItemStack};
use semantic_input::InputMode;
use sim::WorldCollisionIdentity;

/// Creative pick ranges observed for the three input modes the app exposes.
pub const CREATIVE_MOUSE_REACH_BLOCKS: f64 = 5.7_f32 as f64;
/// Creative controller pick distance.
pub const CREATIVE_GAMEPAD_REACH_BLOCKS: f64 = 5.6_f32 as f64;
/// Creative touch pick distance.
pub const CREATIVE_TOUCH_REACH_BLOCKS: f64 = 12.0;
/// Survival keeps the mouse and gamepad ranges; touch is shorter.
pub const SURVIVAL_TOUCH_REACH_BLOCKS: f64 = 6.7_f32 as f64;

/// The identities of one frozen interaction frame. Different domains cannot be substituted.
///
/// ```compile_fail
/// use gameplay::mining::FrozenMiningFrame;
/// fn mix_identity(frame: FrozenMiningFrame) {
///     let _ = FrozenMiningFrame { session_generation: frame.fifo_sequence, ..frame };
/// }
/// ```
///
/// ```compile_fail
/// use gameplay::mining::FrozenMiningFrame;
/// fn mix_identity(frame: FrozenMiningFrame) {
///     let _ = FrozenMiningFrame { position_authority_generation: frame.session_generation, ..frame };
/// }
/// ```
///
/// ```compile_fail
/// use gameplay::mining::FrozenMiningFrame;
/// fn mix_identity(frame: FrozenMiningFrame) {
///     let _ = FrozenMiningFrame { input_authority_generation: frame.input_frame_sequence, ..frame };
/// }
/// ```
///
/// ```compile_fail
/// use gameplay::mining::FrozenMiningFrame;
/// fn mix_identity(frame: FrozenMiningFrame) {
///     let _ = FrozenMiningFrame { input_frame_sequence: frame.fifo_sequence, ..frame };
/// }
/// ```
///
/// ```compile_fail
/// use gameplay::mining::FrozenMiningFrame;
/// fn mix_identity(frame: FrozenMiningFrame) {
///     let _ = FrozenMiningFrame { fifo_sequence: frame.physics_tick, ..frame };
/// }
/// ```
///
/// ```compile_fail
/// use gameplay::mining::FrozenMiningFrame;
/// fn mix_identity(frame: FrozenMiningFrame) {
///     let _ = FrozenMiningFrame { physics_tick: frame.pose_generation, ..frame };
/// }
/// ```
///
/// ```compile_fail
/// use gameplay::mining::FrozenMiningFrame;
/// fn mix_identity(frame: FrozenMiningFrame) {
///     let _ = FrozenMiningFrame { pose_generation: frame.session_generation, ..frame };
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrozenMiningFrame {
    pub session_generation: SessionGeneration,
    pub position_authority_generation: PositionAuthorityGeneration,
    pub input_authority_generation: InputAuthorityGeneration,
    pub input_frame_sequence: InputSequence,
    pub fifo_sequence: FifoSequence,
    pub physics_tick: PhysicsTick,
    pub pose_generation: PoseGeneration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrozenMiningRay {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    /// A finger aims this ray instead of the crosshair.
    pub freeform: bool,
    pub movement_world_identity: WorldCollisionIdentity,
    pub world_identity: WorldCollisionIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenMiningSelection {
    pub slot: u8,
    pub item: VerifiedNetworkItemStack,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrozenMiningTarget {
    pub position: [i32; 3],
    pub face: u8,
    pub relative_hit: [f32; 3],
    /// Unclamped world-space intercept used for actor occlusion.
    pub hit_world: [f32; 3],
    pub runtime_id: u32,
    pub identity: WorldCollisionIdentity,
}

/// One tick's committed block actions, item interaction and mining request.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedMiningInteraction {
    /// Local actor whose mining swing could not enter the standalone packet queue.
    pub deferred_swing: Option<u64>,
    pub creative_destroy: Option<crate::survival_mining::CreativeDestroyBlock>,
    pub requested_breaks: bool,
    pub requested_destroys: Vec<protocol::BlockUseRequest>,
    pub requested_creative_destroys: Vec<crate::survival_mining::CreativeDestroyBlock>,
    pub interactions: PlayerAuthInputInteractions,
    pub mining_request: Option<protocol::MineBlockRequest>,
}

impl QueuedMiningInteraction {
    /// Moves a carried item interaction to the replayed position of the tick that carries it.
    pub(crate) fn replay_at(&mut self, player_position: [f32; 3]) {
        for request in &mut self.requested_destroys {
            request.player_position = player_position;
        }
        if let Some(
            protocol::BlockItemInteraction::Use(request)
            | protocol::BlockItemInteraction::Destroy(request, _),
        ) = self.interactions.block_interaction.as_mut()
        {
            request.player_position = player_position;
        }
    }
}

/// Reads the selected item's explicit permission before falling back to native tool traits.
pub(crate) fn can_destroy_in_creative(
    ledger: &inventory::PlayerInventoryLedger,
    network_id: i32,
) -> bool {
    ledger
        .negotiated_item_entry(network_id)
        .and_then(|entry| entry.components.as_ref())
        .and_then(|components| components.can_destroy_in_creative)
        .unwrap_or_else(|| {
            crate::survival_mining::destroys_in_creative(ledger.item_facts().get(network_id))
        })
}

/// A hit reuses a fully verified value. The retained slice stays alive in the cached item,
/// and exhaustive destructuring makes new stack fields require an explicit comparison.
fn verified_item(stack: &protocol::NetworkItemStack) -> Option<VerifiedNetworkItemStack> {
    thread_local! {
        static LAST: std::cell::RefCell<Option<VerifiedNetworkItemStack>> =
            const { std::cell::RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        let protocol::NetworkItemStack {
            network_id,
            metadata,
            stack_network_id,
            count,
            nbt_digest,
            block_runtime_id,
            extra_data,
        } = stack;
        if let Some(item) = last
            && item.network_id() == *network_id
            && item.metadata() == *metadata
            && item.stack_network_id() == *stack_network_id
            && item.count() == *count
            && item.nbt_digest() == *nbt_digest
            && item.block_runtime_id() == *block_runtime_id
            && std::ptr::eq(item.extra_data(), extra_data.as_ref())
        {
            return Some(item.clone());
        }
        let item = VerifiedNetworkItemStack::try_new(stack.clone(), *nbt_digest).ok()?;
        *last = Some(item.clone());
        Some(item)
    })
}

/// Bare hands share one validated empty value across inventory and hand actions.
fn empty_hand() -> Option<VerifiedNetworkItemStack> {
    static EMPTY: std::sync::LazyLock<Option<VerifiedNetworkItemStack>> =
        std::sync::LazyLock::new(|| {
            let stack = protocol::NetworkItemStack::empty();
            let digest = stack.nbt_digest;
            VerifiedNetworkItemStack::try_new(stack, digest).ok()
        });
    EMPTY.clone()
}

/// Freezes selected player backing when its inventory slot is known.
pub fn verified_selection(player: &player_state::PlayerState) -> Option<FrozenMiningSelection> {
    let selected = player
        .inventory
        .selected_backing_stack_snapshot(player.facts.player_game_mode())?;
    let item = match selected.state {
        PlayerInventorySlot::Unknown => return None,
        PlayerInventorySlot::Empty => empty_hand()?,
        PlayerInventorySlot::Present(stack) => verified_item(stack)?,
    };
    Some(FrozenMiningSelection {
        slot: selected.slot,
        item,
    })
}

/// Selection for bare-hand interactions (mining, melee): an unknown or empty
/// selected slot resolves to an empty hand, matching vanilla (assume empty
/// until restated), so hand actions work before the inventory arrives. Block
/// placement must not use this — it stays fail-closed via `verified_selection`.
/// Unsent backing mutations and hotbar announcements defer hand actions.
pub fn hand_interaction_selection(
    player: &player_state::PlayerState,
) -> Option<FrozenMiningSelection> {
    let selected = player
        .inventory
        .selected_backing_stack_snapshot(player.facts.player_game_mode())?;
    if player.inventory.pending_hotbar_selection().is_some()
        || player
            .inventory
            .ledger()
            .slot_backing_transport_pending(selected.slot)
    {
        return None;
    }
    let item = match selected.state {
        PlayerInventorySlot::Unknown | PlayerInventorySlot::Empty => empty_hand()?,
        PlayerInventorySlot::Present(stack) => verified_item(stack)?,
    };
    Some(FrozenMiningSelection {
        slot: selected.slot,
        item,
    })
}

pub const fn protocol_input_mode(input_mode: InputMode) -> PlayerInputMode {
    match input_mode {
        InputMode::KeyboardMouse => PlayerInputMode::Mouse,
        InputMode::GamePad => PlayerInputMode::GamePad,
        InputMode::Touch => PlayerInputMode::Touch,
    }
}

pub const fn survival_reach(input_mode: PlayerInputMode) -> f64 {
    match input_mode {
        PlayerInputMode::Touch => SURVIVAL_TOUCH_REACH_BLOCKS,
        PlayerInputMode::Mouse | PlayerInputMode::GamePad => creative_reach(input_mode),
    }
}

pub const fn creative_reach(input_mode: PlayerInputMode) -> f64 {
    match input_mode {
        PlayerInputMode::Mouse => CREATIVE_MOUSE_REACH_BLOCKS,
        PlayerInputMode::GamePad => CREATIVE_GAMEPAD_REACH_BLOCKS,
        PlayerInputMode::Touch => CREATIVE_TOUCH_REACH_BLOCKS,
    }
}

#[cfg(test)]
mod selection_tests;

#[cfg(test)]
mod reach_tests {
    use super::*;

    #[test]
    fn pick_ranges_preserve_single_precision_limits() {
        for (input, creative, survival) in [
            (PlayerInputMode::Mouse, 5.7_f32, 5.7_f32),
            (PlayerInputMode::GamePad, 5.6_f32, 5.6_f32),
            (PlayerInputMode::Touch, 12.0_f32, 6.7_f32),
        ] {
            assert_eq!(creative_reach(input), f64::from(creative));
            assert_eq!(survival_reach(input), f64::from(survival));
        }
    }
}
