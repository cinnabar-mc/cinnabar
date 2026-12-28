//! Selection and compressed-byte budget for common sound effects.

use super::*;

impl SoundBank {
    /// Prepares finite combat alternatives before common UI, footstep and block sounds.
    pub fn prewarm_common(&mut self) {
        self.prewarm_common_with_memory(false);
    }

    /// Queue the common prefix in either mode, extending it only when memory permits.
    pub(super) fn prewarm_common_with_memory(&mut self, low_memory: bool) {
        let Some(catalog) = &self.catalog else { return };
        let mut combat: HashSet<_> = self
            .tables()
            .individual_events()
            .filter(|(event, _)| event.starts_with("attack."))
            .map(|(_, route)| route.sound.clone())
            .collect();
        combat.extend(
            self.tables()
                .entity_events(assets::facts::VanillaEntity::Player.identifier())
                .filter(|(event, _)| event.starts_with("attack.") || *event == "hurt")
                .map(|(_, route)| route.sound),
        );
        let mut definitions: Vec<_> = catalog
            .definitions()
            .iter()
            .filter_map(|def| {
                let definition = self.inherited.get(&def.identifier).unwrap_or(def);
                let group = if combat.contains(&definition.identifier) {
                    None
                } else if definition.category.as_deref() == Some("ui") {
                    Some(0)
                } else if definition.identifier.starts_with("step.") {
                    Some(1)
                } else if definition.identifier.starts_with("dig.")
                    || definition.identifier.starts_with("hit.")
                {
                    Some(2)
                } else {
                    return None;
                };
                Some((definition, group))
            })
            .collect();
        definitions.sort_by_key(|(_, group)| group.is_some());
        let mut counts = [0; 3];
        let mut remaining = PREWARM_BYTES;
        let mut paths = Vec::new();
        // Keep the same prefix in both modes so a setting change cannot spend the budget twice.
        for normal_only in [false, true] {
            if low_memory && normal_only {
                break;
            }
            for &(definition, group) in &definitions {
                for alternative in &definition.alternatives {
                    if group.is_some_and(|group| counts[group] == PREWARM_SOUNDS_PER_GROUP) {
                        break;
                    }
                    if alternative.weight == 0
                        || alternative.stream == Some(true)
                        || (alternative.load_on_low_memory == Some(false)) != normal_only
                        || paths.contains(&alternative.name)
                    {
                        continue;
                    }
                    let Some(size) = self
                        .common_encoded_size(&alternative.name)
                        .filter(|&size| size <= remaining)
                    else {
                        continue;
                    };
                    paths.push(alternative.name.clone());
                    remaining -= size;
                    if let Some(group) = group {
                        counts[group] += 1;
                    }
                }
            }
        }
        for path in paths {
            if matches!(self.lookup(&path, false), PcmLookup::Busy) {
                break;
            }
        }
    }

    /// Charge the active waveform for a bank path, including any server replacement.
    fn common_encoded_size(&self, path: &str) -> Option<usize> {
        let entry = self.index.as_ref()?.entry(path)?;
        match &self.server {
            Some(pack) if pack.contains(path) => pack.encoded_size(path),
            _ => Some(entry.len as usize),
        }
    }
}
