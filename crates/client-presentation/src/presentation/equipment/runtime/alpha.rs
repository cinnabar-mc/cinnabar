//! Held alpha modes follow the admitted model materials, independently of their grips.

use super::*;
use render_model::HandItemAlphaMode;

impl EquipmentRuntime {
    /// Uses session cube materials, then cutout block-entity models or startup block materials.
    pub(super) fn first_person_alpha_mode(
        &self,
        item: &WornItem,
        block: bool,
    ) -> HandItemAlphaMode {
        if !block {
            return HandItemAlphaMode::Cutout;
        }
        self.session_block_alpha(&item.identifier, item.metadata)
            .or_else(|| {
                let (identifier, _) =
                    super::session::session_visual_identity(&item.identifier, item.metadata);
                HeldBlockEntity::from_item(identifier)
                    .filter(|kind| self.block_entities.held.models.contains_key(kind))
                    .map(|_| HandItemAlphaMode::Cutout)
            })
            .or_else(|| self.block_alpha_mode(self.held_block_visual(item.kind)?))
            .unwrap_or_default()
    }
}
