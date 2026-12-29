//! An outfit records the selections in a local wardrobe by their stable IDs.

use super::{Action, DressingRoomView};
use serde::{Deserialize, Serialize};

pub const MAX_OUTFITS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outfit {
    pub name: String,
    pub skin: String,
    pub cape: Option<String>,
    pub cosmetics: cosmetics::Slots,
}

impl DressingRoomView {
    /// The enabled outfit controls, in their display order.
    pub fn outfit_focus(&self) -> impl Iterator<Item = Action> + '_ {
        (self.selected.is_some() && self.outfits.len() < MAX_OUTFITS)
            .then_some(Action::SaveOutfit)
            .into_iter()
            .chain((0..self.outfits.len()).flat_map(|index| {
                [
                    Action::ApplyOutfit(index),
                    Action::RenameOutfit(index),
                    Action::DeleteOutfit(index),
                ]
            }))
    }
}
