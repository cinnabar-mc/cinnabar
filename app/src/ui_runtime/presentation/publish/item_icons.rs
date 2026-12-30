//! App item-use integration for the shared stack icon renderer.
use super::*;
use bevy::ecs::change_detection::Tick;
#[cfg(test)]
use client_ui::test_support::stack_icon;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct IconFrames {
    registry: Option<Arc<()>>,
    tick: u64,
    animated: bool,
    inventory: consumed::ConsumedTicks<1>,
    item_use: consumed::ConsumedTicks<1>,
    frames: ItemIconFrames,
}

impl IconFrames {
    /// Only crossbow cells read use predictions. An idle hotbar can ignore unrelated use writes.
    pub(super) fn read(
        &mut self,
        registry: Option<&Arc<()>>,
        tick: u64,
        [inventory, item_use]: [Tick; 2],
        now: Tick,
        mut frame: impl FnMut(u8) -> Option<u32>,
    ) -> ItemIconFrames {
        let Some(registry) = registry else {
            *self = Self::default();
            return self.frames;
        };
        if !self.inventory.unchanged([inventory])
            || !self
                .registry
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, registry))
            || (self.animated && (self.tick != tick || !self.item_use.unchanged([item_use])))
        {
            self.frames = ItemIconFrames(std::array::from_fn(|slot| frame(slot as u8)));
            self.animated = self.frames.0.iter().any(Option::is_some);
            self.registry = Some(Arc::clone(registry));
            self.tick = tick;
            self.inventory.record([inventory], now);
            self.item_use.record([item_use], now);
        }
        self.frames
    }
}
