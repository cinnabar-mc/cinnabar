//! Which cached regions are read into memory around the player, and when again.

use super::*;

impl FarTerrainCache {
    /// Loads cached regions within `radius` chunks of `center` nearest first, once each, and
    /// those memory dropped columns of again when `center` enters another region.
    pub fn set_focus(&mut self, center: ColumnPos, radius: i32) {
        if self.focus == Some((center, radius)) {
            return;
        }
        self.store.set_centre(center);
        if self
            .focus
            .is_none_or(|(old, _)| RegionPos::of(old) != RegionPos::of(center))
        {
            let evicted = self.store.take_evicted();
            self.dropped
                .extend(evicted.iter().map(|(pos, _)| RegionPos::of(*pos)));
            for region in self.dropped.drain() {
                self.requested.remove(&region);
            }
            self.store.settle();
        }
        self.focus = Some((center, radius));
        self.reread.clear();
        self.request_focus();
    }

    /// Forgets every read, as when what memory holds no longer comes from them.
    pub(super) fn forget_reads(&mut self) {
        self.requested.clear();
        self.reread.clear();
        self.dropped.clear();
    }

    /// Reads regions again, once per focus, where a live write displaced a column nearer than
    /// itself. Anything else dropped waits, as memory has no room for it until the focus moves.
    pub(super) fn reread_evicted(&mut self) {
        let evicted = self.store.take_evicted();
        let Some((center, radius)) = self.focus else {
            return;
        };
        let reach = |pos: ColumnPos| (pos.x - center.x).abs().max((pos.z - center.z).abs());
        let mut forgot = false;
        for (pos, written) in evicted {
            let region = RegionPos::of(pos);
            if reach(pos) <= radius
                && written.is_some_and(|written| reach(pos) < reach(written))
                && self.reread.insert(region)
            {
                forgot |= self.requested.remove(&region);
            } else {
                self.dropped.insert(region);
            }
        }
        if forgot {
            self.store.settle();
            self.request_focus();
        }
    }

    /// Reads regions of the focus not read yet, nearest first, as far as IO admission allows.
    pub(super) fn request_focus(&mut self) {
        let (Some(disk), Some(namespace), Some((center, radius))) =
            (&self.disk, self.namespace, self.focus)
        else {
            return;
        };
        let low = RegionPos::of(ColumnPos::new(center.x - radius, center.z - radius));
        let high = RegionPos::of(ColumnPos::new(center.x + radius, center.z + radius));
        // Forget regions well outside the focus so returning reloads them.
        let keep = radius / REGION_SIDE + 2;
        let centre = RegionPos::of(center);
        self.requested.retain(|region| {
            (region.x - centre.x).abs() <= keep && (region.z - centre.z).abs() <= keep
        });
        let mut missing: Vec<RegionPos> = (low.x..=high.x)
            .flat_map(|x| (low.z..=high.z).map(move |z| RegionPos { x, z }))
            .filter(|region| !self.requested.contains(region))
            .collect();
        missing.sort_unstable_by_key(|region| (region.distance_squared(center), *region));
        for region in missing {
            if !disk.load(namespace, region) {
                return;
            }
            self.requested.insert(region);
        }
    }
}

#[cfg(test)]
mod tests;
