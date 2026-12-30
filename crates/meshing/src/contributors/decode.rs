use super::*;

impl PaletteFacts<'_> {
    /// Decodes a mixed section's per-voxel answers once, for the section a mesher asks about
    /// every voxel and its neighbours; each distinct combination of layer palette indices is
    /// answered by the same lookups [`Self::at`] makes. Truncated storage stays undecoded.
    pub(crate) fn decode_voxels(&mut self) {
        let PaletteSource::Mixed(storages) = &self.source else {
            return;
        };
        self.decoded = false;
        let mut decoded = std::mem::take(&mut self.scratch.decoded);
        decoded.voxels.clear();
        decoded.voxels.resize(SIDE * SIDE * SIDE, 0);
        decoded.entries.clear();
        decoded.shelters.clear();
        decoded.model_candidates.clear();
        decoded.model_entries.clear();
        let mut combinations = 1;
        for storage in storages.iter() {
            if !unpack_indices(storage, &mut self.scratch.indices) {
                self.scratch.decoded = decoded;
                return;
            }
            combinations = combine_layer(
                &mut decoded.voxels,
                &self.scratch.indices,
                combinations,
                storage.palette().len(),
            );
        }
        self.scratch.answer_of.clear();
        self.scratch.answer_of.resize(combinations, u16::MAX);
        for (linear, voxel) in decoded.voxels.iter_mut().enumerate() {
            let key = usize::from(*voxel);
            if self.scratch.answer_of[key] == u16::MAX {
                let (x, y, z) = (linear >> 8, linear & 15, (linear >> 4) & 15);
                self.scratch.answer_of[key] = decoded.entries.len() as u16;
                decoded.entries.push(self.at(x, y, z));
                decoded.shelters.push(self.seasonal_shelters_at(x, y, z));
                let model_entries = self.model_entries_at(x, y, z);
                decoded
                    .model_candidates
                    .push(model_entries.into_iter().flatten().any(is_model_entry));
                decoded.model_entries.push(model_entries);
            }
            *voxel = self.scratch.answer_of[key];
        }
        self.scratch.decoded = decoded;
        self.decoded = true;
    }
}

/// Uses logical palette lengths as radices. Sparse products need slots only for observed pairs.
fn combine_layer(keys: &mut [u16], indices: &[u16], radix: usize, len: usize) -> usize {
    let product = radix.saturating_mul(len);
    if product <= MAX_DECODED_COMBINATIONS && indices.iter().all(|&i| usize::from(i) < len) {
        for (key, &index) in keys.iter_mut().zip(indices) {
            *key += index * radix as u16;
        }
        return product;
    }

    let mut slots = std::collections::HashMap::new();
    for (key, &index) in keys.iter_mut().zip(indices) {
        let next = slots.len() as u16;
        *key = *slots.entry((*key, index)).or_insert(next);
    }
    slots.len()
}

/// Writes every palette index in packed linear order; false when words do not cover the section.
fn unpack_indices(storage: &PalettedStorage, indices: &mut Vec<u16>) -> bool {
    indices.clear();
    let voxels = SIDE * SIDE * SIDE;
    let bits = usize::from(storage.bits_per_index());
    if bits == 0 {
        indices.resize(voxels, 0);
        return true;
    }
    if bits > 16 {
        return false;
    }
    let values_per_word = 32 / bits;
    let words = storage.packed_words();
    if words.len() * values_per_word < voxels {
        return false;
    }
    let mask = (1_u32 << bits) - 1;
    for &word in words {
        for slot in 0..values_per_word {
            if indices.len() == voxels {
                return true;
            }
            indices.push(((word >> (slot * bits)) & mask) as u16);
        }
    }
    true
}
