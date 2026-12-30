//! Reuse and retention of producer-owned particle draw buffers.

use super::{DrawLists, DrawScratch, ParticleSystem};

impl ParticleSystem {
    /// Accounts for an empty frame without building instances. The publisher needs the same
    /// zero-use samples only until even a fresh peak has had time to expire.
    #[must_use]
    pub fn trim_idle_draw(&mut self) -> bool {
        let scratch = &mut self.draw_scratch;
        if scratch.idle_frames >= render_model::CapacityRetention::SHRINK_AFTER {
            return false;
        }
        scratch.idle_frames += 1;
        scratch.instances.clear();
        scratch.order.clear();
        scratch.cells.clear();
        for bucket in &mut scratch.custom {
            bucket.clear();
        }
        let mut lists = std::mem::take(&mut scratch.lists);
        lists.opaque.clear();
        lists.blend.clear();
        lists.add.clear();
        lists.custom_blends.clear();
        scratch.trim(&mut lists);
        scratch.lists = lists;
        true
    }
}

impl DrawScratch {
    /// A permutation remains valid for any new instances of the same count if their current
    /// depths are ordered, with emission index breaking ties even when particles cross.
    pub(super) fn sort_translucent(&mut self) {
        let compare = |a: &(f32, u32), b: &(f32, u32)| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1));
        if self.order.len() == self.instances.len() {
            for (depth, index) in &mut self.order {
                *depth = self.instances[*index as usize].2;
            }
            if self.order.is_sorted_by(|a, b| compare(a, b).is_le()) {
                return;
            }
        } else {
            self.order.clear();
            self.order.extend(
                self.instances
                    .iter()
                    .enumerate()
                    .map(|(index, instance)| (instance.2, index as u32)),
            );
        }
        self.order.sort_unstable_by(compare);
    }

    /// Advances every allocation's retention clock once per frame, including empty frames.
    pub(super) fn trim(&mut self, lists: &mut DrawLists) {
        trim(&mut self.instances, &mut self.retention[0]);
        let target = self.retention[1].target(self.cells.capacity(), self.cells.len(), 0);
        if target < self.cells.capacity() {
            self.cells.shrink_to(target);
        }
        trim(&mut self.order, &mut self.retention[5]);
        for (indices, retention) in self.custom.iter_mut().zip(&mut self.custom_retention) {
            trim(indices, retention);
        }
        for (list, retention) in [&mut lists.opaque, &mut lists.blend, &mut lists.add]
            .into_iter()
            .zip(&mut self.retention[2..])
        {
            trim(list, retention);
        }
    }
}

/// Releases an oversized draw allocation only after consecutive low-use frames.
fn trim<T>(values: &mut Vec<T>, retention: &mut render_model::CapacityRetention) {
    let target = retention.target(values.capacity(), values.len(), 0);
    if target < values.capacity() {
        values.shrink_to(target);
    }
}
