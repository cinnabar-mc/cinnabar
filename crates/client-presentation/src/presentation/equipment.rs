//! Worn armor and held items as extra rig layers that ride the owning actor's pose.

mod armor;
mod atlas;
mod display;
mod first_person;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod frame_raster;
#[cfg(test)]
mod frames;
mod input;
mod runtime;
pub(crate) use runtime::{HeldSelection, Undrawn};
#[cfg(feature = "test-support")]
pub mod test_support;
#[cfg(test)]
mod tests;

pub use display::FirstPersonHand;
pub(crate) use display::LAYER_OFF_HAND;
/// Rig layer identity used by the main-hand equipment submission.
pub(crate) const LAYER_MAIN_HAND: u8 = 1;
#[cfg(test)]
pub(crate) use input::REMOTE_RESOLUTIONS;
pub(crate) use input::RemoteEquipment;
pub use input::{
    LocalInputCache, local_held_map_ids, local_input, local_input_cached, remote_input,
};
pub use runtime::{
    ActorEquipmentInput, EquipmentAnimation, EquipmentLayers, EquipmentPresentation, HeldKind,
    JavaGrip, WornItem, java_draws_attachable,
};
pub use runtime::{
    BlockItemPreparer, EquipmentRuntime, FirstPersonArms, FirstPersonItem, PreparedBlockItems,
    StagedSessionIcons,
};

/// Chest equipment occupies the same layer for its pack image and cape replacement.
pub(crate) const ELYTRA_LAYER: u8 = display::LAYER_CHESTPLATE;
/// The separately replicated body equipment has an identity apart from humanoid armor.
const BODY_EQUIPMENT_LAYER: u8 = render_model::ACTOR_LAYER_SKIN_BASE - 1;
const _: () = assert!(BODY_EQUIPMENT_LAYER > super::cape::ACTOR_LAYER_CAPE);
/// Worn-wing material groups after the first, in the ids free below the cape.
const ELYTRA_GROUP_LAYERS: std::ops::Range<u8> =
    display::LAYER_BOOTS + 1..super::cape::ACTOR_LAYER_CAPE;

/// Layers per hand for what a held model's controllers after the first draw. Provisional: the
/// native limit is unknown, and controllers past this one are logged and left out.
pub(crate) const HELD_OVERLAY_LAYERS: u8 = 15;
const HELD_OVERLAY_BASE: u8 = render_model::hats::ACTOR_LAYER_HAT_END;
/// Exclusive end of both hands' controller layers; an actor's own extra controllers start here.
pub(crate) const HELD_OVERLAY_END: u8 = HELD_OVERLAY_BASE + 2 * HELD_OVERLAY_LAYERS;

/// The layer of controller `index` of the model held in one hand.
fn held_layer(off_hand: bool, index: u8) -> u8 {
    let first = HELD_OVERLAY_BASE + u8::from(off_hand) * HELD_OVERLAY_LAYERS;
    match index.checked_sub(1) {
        Some(overlay) => first + overlay,
        None if off_hand => LAYER_OFF_HAND,
        None => LAYER_MAIN_HAND,
    }
}

/// Whether an instance draws one of the worn wings' material groups.
pub(crate) fn is_elytra_layer(layer: u8) -> bool {
    layer == ELYTRA_LAYER || ELYTRA_GROUP_LAYERS.contains(&layer)
}

/// Whether a submission belongs to worn armor rather than a held item or cosmetic.
pub(crate) fn is_armor_layer(layer: u8) -> bool {
    (display::LAYER_HELMET..=display::LAYER_BOOTS).contains(&layer)
}

/// Converts an armor layer identity to the corresponding equipment-array index.
pub(crate) fn armor_slot_index(layer: u8) -> Option<usize> {
    is_armor_layer(layer).then(|| usize::from(layer - display::LAYER_HELMET))
}
