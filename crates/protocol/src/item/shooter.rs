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
    /// A positive finite `max_draw_duration` distinguishes a draw from an instant shot.
    pub draws: bool,
    /// `charge_on_draw` loads the item for a subsequent press.
    pub charge_on_draw: bool,
    /// Entries in declaration order. An empty list permits a draw without ammunition.
    pub ammunition: Arc<[ShooterAmmunition]>,
}

impl ItemShooter {
    /// Draw eligibility is checked against the selected stack and inventory at use time.
    pub const fn starts_held_draw(&self) -> bool {
        self.draws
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
        draws: component
            .field("max_draw_duration")
            .and_then(Nbt::number)
            .is_some_and(|seconds| seconds.is_finite() && seconds > 0.0),
        charge_on_draw: flag(component, "charge_on_draw"),
        ammunition,
    })
}
