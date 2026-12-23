//! Equipment replayed from a recording.

use super::*;
use crate::{RecordedEquipment, RecordedItem};

impl ItemStateStore {
    /// Dresses a recorded player from the drawable facts its recording kept.
    pub(crate) fn dress_recorded(
        &mut self,
        lifetime: ActorLifetimeId,
        sequence: u64,
        equipment: &RecordedEquipment,
    ) {
        let event = event_identity(
            lifetime,
            sequence,
            ActorSourceTick::IngressSequence(sequence),
        );
        let [main, off, helmet, chestplate, leggings, boots] = equipment
            .each_ref()
            .map(|item| self.recorded_piece(item.as_ref()));
        for (hand, piece) in [(ActorHandedness::Right, main), (ActorHandedness::Left, off)] {
            self.equipment.insert(
                (lifetime, hand),
                ActorEquipmentSnapshot {
                    actor: lifetime,
                    event,
                    item: piece.item,
                    inventory_slot: 0,
                    selected_slot: 0,
                    window_id: 0,
                    hand,
                    hand_defaulted: false,
                },
            );
        }
        self.armor.insert(
            lifetime.runtime_id,
            ActorArmorSnapshot {
                actor: lifetime,
                event,
                helmet,
                chestplate,
                leggings,
                boots,
                body: self.recorded_piece(None),
            },
        );
    }

    fn recorded_piece(&self, recorded: Option<&RecordedItem>) -> ActorArmorPiece {
        let known = recorded.and_then(|recorded| {
            let network_id = self
                .registry
                .values()
                .find(|record| record.identifier == recorded.identifier)?
                .network_id;
            Some((recorded, network_id))
        });
        let Some((recorded, network_id)) = known else {
            return ActorArmorPiece {
                item: self.resolve_identity(ItemStackIdentity::empty()),
                dye_rgb: None,
            };
        };
        let mut item = self.resolve_identity(ItemStackIdentity {
            network_id,
            metadata: recorded.metadata,
            count: 1,
            block_runtime_id: recorded.block_runtime_id,
            ..ItemStackIdentity::empty()
        });
        item.enchanted = recorded.enchanted;
        item.trim = recorded.trim.clone();
        ActorArmorPiece {
            item,
            dye_rgb: recorded.dye_rgb,
        }
    }
}
