//! Consumption presentation selected from effective item-use admissions.

use assets::item_use::ItemConsumption;

/// How a consumable is used: eaten food scatters crumbs, drinks do not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsumeAnimation {
    Eat,
    Drink,
}

/// Selects the use animation from the item's admitted consumption behavior.
#[must_use]
pub fn consume_animation(consumption: ItemConsumption) -> Option<ConsumeAnimation> {
    match consumption {
        ItemConsumption::Eat => Some(ConsumeAnimation::Eat),
        ItemConsumption::Drink | ItemConsumption::Honey => Some(ConsumeAnimation::Drink),
        ItemConsumption::Unresolved | ItemConsumption::None => None,
    }
}

/// Remaining use ticks above which the arm is still rising to the mouth.
const USE_ITEM_STARTUP_REMAINING: u32 = 25;
/// Remaining-tick period of one eat or drink bob.
const USE_ITEM_INTERVAL_TICKS: u32 = 4;

/// The `variable.use_item_startup_progress` and `variable.use_item_interval_progress` an eat or
/// drink use publishes on its `use_ticks`-th (one-based) tick of a `max_ticks` use; both are zero
/// while nothing is in use. An undeclared duration uses the default consumable duration.
pub(crate) fn use_item_progress(use_ticks: u32, max_ticks: u32) -> (f32, f32) {
    if use_ticks == 0 {
        return (0.0, 0.0);
    }
    let max_ticks = if max_ticks == 0 {
        assets::item_use::DEFAULT_CONSUME_USE_TICKS
    } else {
        max_ticks
    };
    let remaining = max_ticks.saturating_sub(use_ticks - 1);
    if remaining >= USE_ITEM_STARTUP_REMAINING {
        let span = max_ticks.saturating_sub(USE_ITEM_STARTUP_REMAINING).max(1) as f32;
        let startup = 1.0 - (remaining - USE_ITEM_STARTUP_REMAINING) as f32 / span;
        return (startup, 0.0);
    }
    let interval = (remaining % USE_ITEM_INTERVAL_TICKS) as f32 / USE_ITEM_INTERVAL_TICKS as f32;
    (1.0, interval)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn honey_is_drunk_without_food_crumbs() {
        assert_eq!(
            consume_animation(ItemConsumption::Honey),
            Some(ConsumeAnimation::Drink)
        );
    }
}
