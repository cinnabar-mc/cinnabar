//! Tick-bound progress for an accepted eating or drinking use.
use super::*;
use assets::facts::ItemUseAnimationFact;

impl ItemUseRuntime {
    /// Whether an admitted eating or drinking tick has left an unplayed cue.
    pub const fn consume_step_pending(&self) -> bool {
        self.consume_step.is_some()
    }

    /// Takes the latest due eating or drinking step; a catch-up frame keeps only its last one.
    pub fn take_consume_step(&mut self) -> Option<client_world::ConsumeStep> {
        self.consume_step.take()
    }

    /// Sends due progress before its input, retaining successful admission across input retries.
    /// Each due tick also leaves a step for [`Self::take_consume_step`].
    pub fn send_progress_tick<E>(
        &mut self,
        tick: u64,
        local_runtime_id: u64,
        selection: Option<&FrozenMiningSelection>,
        animation: Option<ItemUseAnimationFact>,
        send: impl FnOnce(protocol::Packet) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.has_pending_release()
            || !matches!(
                animation,
                Some(ItemUseAnimationFact::Eat | ItemUseAnimationFact::Drink)
            )
        {
            return Ok(());
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        let Some(selection) = selection else {
            return Ok(());
        };
        if active.selection_changed(Some(selection)) || selection.item.is_empty() {
            self.stop_without_release();
            return Ok(());
        }
        if active.last_progress_tick.is_some_and(|last| tick <= last) {
            return Ok(());
        }
        let Some(elapsed) = tick
            .checked_sub(active.started_tick)
            .and_then(|ticks| ticks.checked_add(1))
        else {
            return Ok(());
        };
        let Some(remaining) = u64::from(active.max_ticks).checked_sub(elapsed) else {
            return Ok(());
        };
        if remaining >= 26 || remaining % 4 != 0 {
            return Ok(());
        }
        let item = &selection.item;
        // Block items send no report yet, but their steps still sound.
        if item.block_runtime_id() == 0
            && let Ok(item_id) = i16::try_from(item.network_id())
        {
            let auxiliary = (item.metadata() as i16).max(0);
            send(protocol::item_use_progress_packet(
                local_runtime_id,
                item_id,
                auxiliary,
            ))?;
        }
        active.last_progress_tick = Some(tick);
        self.consume_step = Some(client_world::ConsumeStep {
            network_id: item.network_id(),
            metadata: item.metadata(),
            finishes: remaining == 0,
        });
        Ok(())
    }
}
