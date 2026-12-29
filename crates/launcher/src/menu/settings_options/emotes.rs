//! Equipped emote IDs are preferences; the client catalog validates availability.
use super::SettingsOptions;

const MAX_EMOTE_ID_BYTES: usize = 128;
/// Vanilla's emote wheel equips top/right/bottom/left slots.
pub(super) const VANILLA_EMOTE_SLOTS: usize = 4;
/// Cinnabar's wheel adds the four corners.
pub(super) const CORNER_EMOTE_SLOTS: usize = 4;
/// Vanilla's four slots, then the corners clockwise from the top right.
pub const EMOTE_SLOT_COUNT: usize = VANILLA_EMOTE_SLOTS + CORNER_EMOTE_SLOTS;

impl SettingsOptions {
    /// The equipped emote IDs, or `None` until the player first changes one.
    pub fn emote_slots(&self) -> Option<[Option<&str>; EMOTE_SLOT_COUNT]> {
        let vanilla = self.emote_slots.as_ref()?;
        let mut ids = vanilla.iter().chain(&self.corner_emote_slots);
        Some(std::array::from_fn(|_| ids.next()?.as_deref()))
    }

    /// Whether equipping `slots` changed what is stored.
    pub fn set_emote_slots(&mut self, slots: [Option<String>; EMOTE_SLOT_COUNT]) -> bool {
        let mut slots = slots
            .map(|id| {
                id.filter(|id| {
                    !id.is_empty()
                        && id.len() <= MAX_EMOTE_ID_BYTES
                        && !id.chars().any(char::is_control)
                })
            })
            .into_iter();
        let vanilla = Some(std::array::from_fn(|_| slots.next()?));
        let corners = std::array::from_fn(|_| slots.next()?);
        if self.emote_slots == vanilla && self.corner_emote_slots == corners {
            return false;
        }
        self.emote_slots = vanilla;
        self.corner_emote_slots = corners;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: [Option<String>; EMOTE_SLOT_COUNT] = [const { None }; EMOTE_SLOT_COUNT];

    #[test]
    fn absent_and_explicit_empty_slots_are_distinct_and_preferences_round_trip() {
        let mut settings = SettingsOptions::default();
        assert!(settings.emote_slots().is_none());
        assert!(settings.set_emote_slots(EMPTY));
        let bytes = serde_json::to_vec(&settings).unwrap();
        let loaded = SettingsOptions::decode(&bytes).unwrap();
        assert_eq!(loaded.emote_slots(), Some([None; EMOTE_SLOT_COUNT]));
        assert!(!settings.set_emote_slots(EMPTY));
    }

    #[test]
    fn stored_emote_ids_are_bounded_without_requiring_a_launcher_catalog() {
        let mut settings = SettingsOptions::default();
        let mut slots = EMPTY;
        slots[0] = Some("custom:fixture".into());
        slots[1] = Some("x".repeat(MAX_EMOTE_ID_BYTES + 1));
        slots[2] = Some("bad\nvalue".into());
        slots[7] = Some("custom:corner".into());
        settings.set_emote_slots(slots);
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut expected = [None; EMOTE_SLOT_COUNT];
        expected[0] = Some("custom:fixture");
        expected[7] = Some("custom:corner");
        assert_eq!(loaded.emote_slots(), Some(expected));
    }

    /// Clients with a four-slot wheel reject the whole file when `emote_slots` has another length.
    #[test]
    fn four_slot_clients_and_this_one_read_each_others_settings() {
        let mut settings = SettingsOptions::default();
        settings.set_emote_slots(std::array::from_fn(|slot| Some(format!("custom:{slot}"))));
        let mut saved = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            saved["emote_slots"],
            serde_json::json!(["custom:0", "custom:1", "custom:2", "custom:3"])
        );
        saved.as_object_mut().unwrap().remove("corner_emote_slots");
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(
            loaded.emote_slots(),
            Some([
                Some("custom:0"),
                Some("custom:1"),
                Some("custom:2"),
                Some("custom:3"),
                None,
                None,
                None,
                None,
            ])
        );
    }
}
