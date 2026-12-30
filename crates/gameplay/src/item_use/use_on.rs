//! The held use an item's successful use on a block starts, as vanilla's brush does.

use super::*;

/// Ticks a brush waits between the dust its uses on a block draw.
const BRUSH_EFFECTS_COOLDOWN_TICKS: u64 = 8;

impl ItemUseRuntime {
    /// Starts a held use on the build tick for up to `max_ticks`, released on button-up.
    /// Returns false and keeps the original timer if the same selection is already in use.
    pub fn start_use_on(
        &mut self,
        hand: protocol::ItemUseHand,
        selection: FrozenMiningSelection,
        max_ticks: u32,
        slowdown: f64,
        tick: u64,
    ) -> bool {
        if self.active.as_ref().is_some_and(|active| {
            active.hand == hand
                && active.selection.slot == selection.slot
                && active.selection.item.network_id() == selection.item.network_id()
        }) {
            return false;
        }
        // A replaced use ends without a release, taking its captured release state along.
        if self.active.is_some() {
            self.stop_without_release();
        }
        self.active = Some(ActiveUse {
            hand,
            selection,
            started_tick: tick,
            max_ticks,
            slowdown,
            draw: None,
            release_cooldown: None,
            riptide: false,
            last_progress_tick: None,
            button_owned: true,
        });
        self.reported_using_item = Some(true);
        // A local start writes the item-use flag after any server write, as a step's does.
        self.server_using = ServerUseState::Idle;
        self.waiting.button = false;
        self.local_using = Some(true);
        true
    }

    /// Returns true after the brush's dust cooldown expires and restarts it for that stroke.
    pub fn brush_effects_due(&mut self, tick: u64) -> bool {
        if self.brush_effects_until >= tick {
            return false;
        }
        self.brush_effects_until = tick.saturating_add(BRUSH_EFFECTS_COOLDOWN_TICKS);
        true
    }
}
