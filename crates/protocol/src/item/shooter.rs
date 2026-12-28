//! Draw and ammunition rules declared by a server item's `minecraft:shooter`.

use crate::nbt_tree::Nbt;
use std::sync::Arc;

/// One projectile and the places the shooter may obtain it from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShooterAmmunition {
    /// An unresolved descriptor cannot supply ammunition.
    pub item: Option<Arc<str>>,
    pub use_offhand: bool,
    pub search_inventory: bool,
    pub use_in_creative: bool,
}

/// The client predicts the draw and loaded state. The server owns projectile creation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemShooter {
    /// Full draw threshold, independent of use depletion. Zero fires on press.
    pub max_draw_ticks: u32,
    /// `charge_on_draw` loads the item for a subsequent press.
    pub charge_on_draw: bool,
    /// Entries in declaration order. An empty list permits a draw without ammunition.
    pub ammunition: Arc<[ShooterAmmunition]>,
}

impl ItemShooter {
    /// Draw eligibility is checked against the selected stack and inventory at use time.
    pub const fn starts_held_draw(&self) -> bool {
        self.max_draw_ticks > 0
    }

    /// Includes unresolved entries so a malformed list cannot escape registry accounting.
    pub(super) fn retained_bytes(&self) -> usize {
        self.ammunition
            .iter()
            .fold(std::mem::size_of_val(&*self.ammunition), |bytes, entry| {
                bytes.saturating_add(entry.item.as_ref().map_or(0, |name| name.len() + 32))
            })
    }
}

/// Reads a shooter compound, treating missing fields as their declared defaults.
pub(super) fn parse_shooter(component: Option<Nbt<'_>>) -> Option<ItemShooter> {
    let component = component.filter(|component| matches!(component, Nbt::Compound(_)))?;
    let flag = |owner: Nbt<'_>, name| {
        owner
            .field(name)
            .and_then(Nbt::number)
            .is_some_and(|value| value.is_finite() && value != 0.0)
    };
    let ammunition = component
        .list("ammunition")
        .iter()
        .map(|entry| {
            let item = entry
                .field("item")
                .and_then(|value| value.as_str().or_else(|| value.field("name")?.as_str()))
                .filter(|name| !name.is_empty() && name.len() <= super::components::MAX_TEXT_BYTES)
                .map(|name| {
                    if name.contains(':') {
                        Arc::from(name)
                    } else {
                        Arc::from(format!("minecraft:{name}"))
                    }
                });
            ShooterAmmunition {
                item,
                use_offhand: flag(entry, "use_offhand"),
                search_inventory: flag(entry, "search_inventory"),
                use_in_creative: flag(entry, "use_in_creative"),
            }
        })
        .collect();
    Some(ItemShooter {
        max_draw_ticks: component
            .field("max_draw_duration")
            .and_then(Nbt::number)
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
            .map(|seconds| {
                // A positive sub-tick duration still starts a draw.
                let ticks = seconds as f32 * simulation_clock::TICKS_PER_SECOND as f32;
                (ticks as u32).clamp(1, 1200)
            })
            .unwrap_or_default(),
        charge_on_draw: flag(component, "charge_on_draw"),
        ammunition,
    })
}
