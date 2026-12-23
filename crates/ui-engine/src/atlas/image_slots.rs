//! Dedicated texture slots for the server images the shared pages cannot hold. A slot holds one
//! image, so a visible image never keeps an idle one resident.

use render_model::{
    UI_SERVER_IMAGE_GROUPS, UI_SERVER_IMAGE_PAGE_OFFSET, UI_SERVER_IMAGE_PAGES,
    UI_SERVER_IMAGE_SIDE, UiServerImageGroup, UiTexturePage, ui_server_image_group,
};

use super::{ServerAtlas, ServerTexture, Source, fitted};

/// The first slot's page, relative to the first server page.
const FIRST_PAGE: usize = UI_SERVER_IMAGE_PAGE_OFFSET - crate::pages::SERVER_UI_PAGE;
const _: () = assert!(FIRST_PAGE >= crate::pages::SERVER_UI_PAGES);
const GROUPS: &[UiServerImageGroup] = &UI_SERVER_IMAGE_GROUPS;

#[derive(Default)]
struct Slot {
    /// The image the slot is for, whether or not its pixels have landed.
    key: Option<String>,
    /// The image's size in the slot.
    size: [u32; 2],
    /// The request that last drew it.
    used: u64,
    /// The last pixels to land; `None` until the slot's group opens.
    page: Option<UiTexturePage>,
}

/// The slots, empty until a server image first needs one.
#[derive(Default)]
pub(super) struct ImageSlots {
    slots: Vec<Slot>,
    /// Draws of images that neither a slot nor a page had room for.
    pub(super) unplaced: u64,
}

impl ImageSlots {
    /// Whether `key` has a slot, even while its pixels are still decoding.
    pub(super) fn claimed(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.key.as_deref() == Some(key))
    }

    /// Records that request `now` draws the image resident at `page`.
    pub(super) fn draw(&mut self, page: usize, now: u64) {
        if let Some(slot) = page
            .checked_sub(FIRST_PAGE)
            .and_then(|slot| self.slots.get_mut(slot))
        {
            slot.used = now;
        }
    }

    /// Reserves a slot for `key`, an image of `size`: the one it has, else a free one, else the
    /// least recently drawn one last used before `protected`. An image too large for the smallest
    /// slots shrinks into one when its own size has none. Returns the slot and the key it lost.
    fn claim(
        &mut self,
        key: &str,
        size: [u32; 2],
        now: u64,
        protected: u64,
    ) -> Option<(usize, Option<String>)> {
        self.slots.resize_with(UI_SERVER_IMAGE_PAGES, Slot::default);
        if let Some(index) = self.find(key) {
            self.slots[index].used = now;
            return Some((index, None));
        }
        let side = GROUPS
            .iter()
            .map(|group| group.image_side)
            .find(|side| size[0].max(size[1]) <= *side)
            .unwrap_or(UI_SERVER_IMAGE_SIDE);
        let index = self
            .vacate(side, protected)
            .or_else(|| self.vacate(GROUPS[0].image_side, protected))?;
        let side = ui_server_image_group(index)?.image_side;
        let slot = &mut self.slots[index];
        slot.size = fitted::fitted(size, side);
        slot.used = now;
        Some((index, slot.key.replace(key.to_owned())))
    }

    /// A slot for images up to `side` that is free, or idle since before `protected`.
    fn vacate(&self, side: u32, protected: u64) -> Option<usize> {
        let groups = || GROUPS.iter().filter(move |group| group.image_side == side);
        // Groups fill in order, so another one opens only when it must.
        groups()
            .find_map(|group| {
                group
                    .slots()
                    .rev()
                    .find(|&slot| self.slots[slot].key.is_none())
            })
            .or_else(|| {
                groups()
                    .flat_map(UiServerImageGroup::slots)
                    .filter(|&slot| self.slots[slot].used < protected)
                    .min_by_key(|&slot| self.slots[slot].used)
            })
    }

    /// Stores the finished `page` of `key`, unless its slot has gone to another image.
    fn fill(&mut self, key: &str, page: UiTexturePage) -> Option<ServerTexture> {
        let mut index = self.find(key)?;
        let group = ui_server_image_group(index)?;
        if page.dimensions() != [group.page_side; 2] {
            return None;
        }
        if self.slots[index].page.is_none() {
            let blank = UiTexturePage::blank_server_image(group);
            for slot in &mut self.slots[group.slots()] {
                slot.page = Some(blank.clone());
            }
            // The renderer allocates a group up to its last filled slot, so filling that one
            // first keeps later images from growing, and so uploading, the group again.
            let last = group.slots().end - 1;
            self.slots.swap(index, last);
            index = last;
        }
        let slot = &mut self.slots[index];
        slot.page = Some(page);
        let [width, height] = slot.size.map(|side| side as u16);
        Some(ServerTexture {
            page: (FIRST_PAGE + index) as u16,
            rect: [0, 0, width, height],
        })
    }

    /// Frees the slot of an image that cannot be decoded.
    fn release(&mut self, key: &str) {
        if let Some(index) = self.find(key) {
            self.slots[index].key = None;
        }
    }

    /// Every slot's page in order, or none while no image has needed one.
    fn pages(&self) -> Vec<UiTexturePage> {
        self.slots
            .iter()
            .map(|slot| {
                slot.page
                    .clone()
                    .unwrap_or_else(UiTexturePage::empty_server_image)
            })
            .collect()
    }
}

/// Where a slot image's decode lands: its size, and the side of the page it fills.
#[derive(Clone, Copy)]
pub(super) struct SlotImage {
    pub(super) size: [u32; 2],
    pub(super) page_side: u32,
}

impl SlotImage {
    /// A slot page holding `texels`, with the image's far edges repeated once so bilinear
    /// sampling there never reads the empty rest of the page.
    pub(super) fn page(self, texels: &[u8]) -> Option<UiTexturePage> {
        let [width, height] = self.size.map(|side| side as usize);
        let page_side = self.page_side as usize;
        if width == 0 || height == 0 || width >= page_side || height >= page_side {
            return None;
        }
        let (row_bytes, page_row) = (width * 4, page_side * 4);
        let mut pixels = vec![0; page_row * page_side];
        for (y, target) in pixels
            .chunks_exact_mut(page_row)
            .take(height + 1)
            .enumerate()
        {
            let start = y.min(height - 1) * row_bytes;
            let source = texels.get(start..start + row_bytes)?;
            target[..row_bytes].copy_from_slice(source);
            target[row_bytes..row_bytes + 4].copy_from_slice(&source[row_bytes - 4..]);
        }
        UiTexturePage::owned([self.page_side; 2], pixels.into()).ok()
    }
}

impl ServerAtlas {
    /// Draws `source` from a slot of its own, starting its decode when the slot is new; `false`
    /// when every slot holds an image this frame draws.
    pub(super) fn place_in_slot(
        &mut self,
        key: &str,
        source: &Source,
        within_budget: bool,
    ) -> bool {
        let protected = self.protected();
        let Some((slot, lost)) = self.slots.claim(key, source.size, self.clock, protected) else {
            return false;
        };
        if lost.is_some_and(|lost| self.resident.remove(&lost).is_some()) {
            self.revision.bump();
        }
        let Some(group) = ui_server_image_group(slot) else {
            return false;
        };
        let image = SlotImage {
            size: self.slots.slots[slot].size,
            page_side: group.page_side,
        };
        if self.work.workers {
            self.decodes.jobs.request_page(key, source, image);
        } else if within_budget {
            let page = super::decode(&source.bytes, image.size).and_then(|rgba| image.page(&rgba));
            self.finish_slot(key.to_owned(), page);
        } else {
            self.decodes.deferred = true;
        }
        true
    }

    /// Publishes a finished slot decode, or frees the slot of an image that has none.
    pub(super) fn finish_slot(&mut self, key: String, page: Option<UiTexturePage>) {
        let Some(page) = page else {
            self.slots.release(&key);
            self.decodes.store(key, None);
            return;
        };
        if let Some(texture) = self.slots.fill(&key, page) {
            self.resident.insert(key, texture);
            self.dirty = true;
            self.revision.bump();
        }
    }

    /// Counts a drawn image nothing had room for, logging whenever the count doubles.
    pub(super) fn count_unplaced(&mut self, key: &str) {
        self.slots.unplaced += 1;
        let draws = self.slots.unplaced;
        if draws.is_power_of_two() {
            tracing::warn!(
                texture = key,
                draws,
                "server UI images left undrawn: every texture slot and page is in use"
            );
        }
    }

    /// The slot images' pages, in slot order; empty while no image has needed a slot.
    pub fn slot_pages(&self) -> Vec<UiTexturePage> {
        self.slots.pages()
    }

    /// Whether `key` draws from a slot of its own rather than a small shared-page copy.
    pub(crate) fn in_slot(&self, key: &str) -> bool {
        self.slots.claimed(key) && self.resident.contains_key(key)
    }

    /// Drops every slot image and its memory, as when the session that drew them ends.
    pub fn release_slots(&mut self) {
        for slot in std::mem::take(&mut self.slots).slots {
            if let Some(key) = slot.key {
                self.resident.remove(&key);
            }
            self.dirty |= slot.page.is_some();
        }
        self.revision.bump();
    }
}

#[cfg(test)]
mod tests;
