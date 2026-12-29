//! Temporary look previews share the wardrobe model and never edit its selections.

use super::{DressingRoomSection, DressingRoomView};
use std::{borrow::Cow, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerLookKey {
    pub session: u64,
    pub actor: u64,
    pub spawn: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerLook {
    pub key: PlayerLookKey,
    pub name: Arc<str>,
    pub cosmetics: Arc<[cosmetics::Item]>,
}

impl DressingRoomView {
    /// Looks up the current observation for the selected player lifetime.
    pub fn inspected_look(&self) -> Option<&PlayerLook> {
        let key = self.inspected_player?;
        self.nearby_looks.iter().find(|look| look.key == key)
    }

    /// Projects a temporary look onto the player's own skin.
    pub fn preview_cosmetics<'a>(
        &'a self,
        worn: &'a [cosmetics::Item],
    ) -> Cow<'a, [cosmetics::Item]> {
        match self.section {
            DressingRoomSection::Inspector => self
                .inspected_look()
                .map_or(Cow::Borrowed(worn), |look| Cow::Borrowed(&look.cosmetics)),
            DressingRoomSection::Cosmetics => {
                let Some(item) = self
                    .described_cosmetic()
                    .filter(|item| !worn.contains(item))
                else {
                    return Cow::Borrowed(worn);
                };
                let slot = item.descriptor().equipment_slot();
                Cow::Owned(
                    worn.iter()
                        .copied()
                        .filter(|other| other.descriptor().equipment_slot() != slot)
                        .chain([item])
                        .collect(),
                )
            }
            _ => Cow::Borrowed(worn),
        }
    }
}
