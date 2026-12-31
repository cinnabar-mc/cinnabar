//! Retained held-stack identity and its lowering and raising transition.
use super::*;
use render_api::CombatVisuals;

// Vanilla held-item tick: ±0.4 clamp and cached
// stack replacement at height <= 0.1.
const ARM_HEIGHT_STEP: f32 = 0.4;
const ARM_SWAP_HEIGHT: f32 = 0.1;

/// One worn armor stack as the armor queries read it.
#[derive(Clone, Debug, PartialEq)]
pub struct WornArmor {
    pub item: Arc<str>,
    pub fact: assets::facts::ItemFact,
    pub dye_rgb: Option<u32>,
}

/// Items in the slots only their owner's client knows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotItems {
    /// Helmet, chestplate, leggings, boots, body.
    pub armor: [Option<Arc<str>>; 5],
    pub hotbar: [Option<Arc<str>>; 9],
    pub inventory: [Option<Arc<str>>; 27],
}

impl ActorTickContext {
    /// Local inventory slots take precedence over replicated equipment, including empty slots.
    pub(crate) fn worn_item(&self, slot: usize) -> Option<&str> {
        match &self.slot_items {
            Some(items) => items.armor[slot].as_deref(),
            None => self.armor[slot].as_ref().map(|armor| armor.item.as_ref()),
        }
        .filter(|item| !item.is_empty() && *item != assets::facts::block::AIR_IDENTIFIER)
    }
}

/// Items whose tag changes still dip in latest Bedrock. Maps and firework stars there compare only
/// their map id and colours, a narrower check than the whole tag digest used here.
const TAG_COMPARED_ITEMS: [&str; 3] = [
    assets::gui_item::SHIELD_IDENTIFIER,
    assets::facts::FILLED_MAP_IDENTIFIER,
    assets::facts::FIREWORK_STAR_IDENTIFIER,
];

/// A held stack's data value, block and tags. Its count and network instance never re-equip it.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct StackVariant {
    pub metadata: u32,
    pub block_runtime_id: i32,
    pub nbt_digest: [u8; 32],
}

impl From<&assets::ItemStackIdentity> for StackVariant {
    fn from(identity: &assets::ItemStackIdentity) -> Self {
        Self {
            metadata: identity.metadata,
            block_runtime_id: identity.block_runtime_id,
            nbt_digest: identity.nbt_digest,
        }
    }
}

/// The identifier, stack facts and hotbar slot a hand has finished equipping.
pub(crate) type EquippedStack = (Option<Arc<str>>, StackVariant, u8);

/// Moves the arm one tick toward `requested`, swapping `equipped` at the bottom of a dip, or at
/// once when [`dips`] says the change needs none.
pub(super) fn advance_height(
    equipped: &mut EquippedStack,
    requested: (&Option<Arc<str>>, StackVariant, u8),
    previous_height: f32,
    visuals: CombatVisuals,
) -> f32 {
    let dipping = dips(equipped, requested, visuals);
    let target = if dipping { 0.0 } else { 1.0 };
    let height =
        previous_height + (target - previous_height).clamp(-ARM_HEIGHT_STEP, ARM_HEIGHT_STEP);
    let (identifier, variant, slot) = requested;
    if !dipping {
        (equipped.1, equipped.2) = (variant, slot);
    } else if height <= ARM_SWAP_HEIGHT {
        *equipped = (identifier.clone(), variant, slot);
    }
    height
}

/// Whether the change lowers the arm. Bedrock 1.12 dips on any data, block or tag change, so
/// durability loss dips; latest Bedrock dips on a new item, data value or hotbar slot instead.
fn dips(
    (equipped, variant, slot): &EquippedStack,
    (requested, next, next_slot): (&Option<Arc<str>>, StackVariant, u8),
    visuals: CombatVisuals,
) -> bool {
    if equipped != requested {
        return true;
    }
    let Some(identifier) = requested.as_deref() else {
        return false;
    };
    match visuals {
        CombatVisuals::Legacy112 => *variant != next,
        CombatVisuals::Modern => {
            *slot != next_slot
                || variant.metadata != next.metadata
                || (TAG_COMPARED_ITEMS.contains(&identifier)
                    && variant.nbt_digest != next.nbt_digest)
        }
    }
}
