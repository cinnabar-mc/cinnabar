//! Dedicated texture slots for the server images the shared pages cannot hold. A slot holds one
//! image, so a visible image never keeps an idle one resident.

use render_model::{
    UI_SERVER_IMAGE_GROUPS, UI_SERVER_IMAGE_PAGE_OFFSET, UI_SERVER_IMAGE_PAGES,
    UI_SERVER_IMAGE_SIDE, UiServerImageGroup, UiTexturePage, ui_server_image_group,
};

use super::{PAGE_SIDE, ServerAtlas, ServerTexture, Source, fitted};

/// The first slot's page, relative to the first server page.
const FIRST_PAGE: usize = UI_SERVER_IMAGE_PAGE_OFFSET - crate::pages::SERVER_UI_PAGE;
const _: () = assert!(FIRST_PAGE >= crate::pages::SERVER_UI_PAGES);
const GROUPS: &[UiServerImageGroup] = &UI_SERVER_IMAGE_GROUPS;

#[derive(Default)]
struct Slot {
    /// The image the slot is for, whether or not its pixels have landed.
    key: Option<String>,
    /// Whether the pixels of `key` have landed.
    landed: bool,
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
    /// Slot sizes a shrunk image drawn this frame wanted while every such slot was in use.
    wanted: Vec<u32>,
    /// Draws of images that neither a slot nor a page had room for.
    pub(super) unplaced: u64,
}

/// A reserved slot and the image that lost it.
type Claim = (usize, Option<String>);

/// The smallest slot size that holds an image of `size` unshrunk, else the largest.
fn full_side(size: [u32; 2]) -> u32 {
    GROUPS
        .iter()
        .map(|group| group.image_side)
        .find(|side| size[0].max(size[1]) <= *side)
        .unwrap_or(UI_SERVER_IMAGE_SIDE)
}

impl ImageSlots {
    /// Forgets the slots the last frame's shrunk images wanted.
    pub(super) fn begin_frame(&mut self) {
        self.wanted.clear();
    }

    /// Whether a slot a shrunk image wanted was last drawn before `protected`.
    pub(super) fn promotion_waiting(&self, protected: u64) -> bool {
        self.wanted
            .iter()
            .any(|&side| self.vacate(side, protected).is_some())
    }

    /// Whether `key` has a slot, even while its pixels are still decoding.
    pub(super) fn claimed(&self, key: &str) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.key.as_deref() == Some(key))
    }

    /// The slot waiting for `key`'s pixels; a promoted image also keeps the one it draws from.
    fn decoding(&self, key: &str) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| !slot.landed && slot.key.as_deref() == Some(key))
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

    /// Reserves a slot for `key`, an image of `size` drawn from nowhere yet: the one it waits
    /// for, else a free one, else the least recently drawn one last used before `protected`. An
    /// image too large for the smallest slots shrinks into one when its own size has none.
    fn claim(&mut self, key: &str, size: [u32; 2], now: u64, protected: u64) -> Option<Claim> {
        self.claim_among(
            key,
            size,
            now,
            protected,
            [full_side(size), GROUPS[0].image_side],
        )
    }

    /// Reserves a slot larger than `drawn`, the size `key`'s shrunk copy was fitted to, that was
    /// last used before `recent`; remembers the sizes it wanted when there is none.
    fn claim_larger(
        &mut self,
        key: &str,
        size: [u32; 2],
        drawn: u32,
        now: u64,
        recent: u64,
    ) -> Option<Claim> {
        let sides = GROUPS
            .iter()
            .rev()
            .map(|group| group.image_side)
            .filter(|side| (drawn + 1..=full_side(size)).contains(side));
        let claim = self.claim_among(key, size, now, recent, sides.clone());
        if claim.is_none() {
            for side in sides {
                if !self.wanted.contains(&side) {
                    self.wanted.push(side);
                }
            }
        }
        claim
    }

    /// Reserves the slot `key` waits for, else the first of `sides` with one last used before
    /// `before`.
    fn claim_among(
        &mut self,
        key: &str,
        size: [u32; 2],
        now: u64,
        before: u64,
        sides: impl IntoIterator<Item = u32>,
    ) -> Option<Claim> {
        self.slots.resize_with(UI_SERVER_IMAGE_PAGES, Slot::default);
        if let Some(index) = self.decoding(key) {
            self.slots[index].used = now;
            return Some((index, None));
        }
        let index = sides
            .into_iter()
            .find_map(|side| self.vacate(side, before))?;
        let side = ui_server_image_group(index)?.image_side;
        let slot = &mut self.slots[index];
        slot.size = fitted::fitted(size, side);
        slot.used = now;
        slot.landed = false;
        Some((index, slot.key.replace(key.to_owned())))
    }

    /// A slot for images up to `side` last drawn before `before`, a free one first. One a
    /// promotion freed waits too, since a paint this frame may still sample it.
    fn vacate(&self, side: u32, before: u64) -> Option<usize> {
        let idle = |slot: &usize| self.slots.get(*slot).is_some_and(|slot| slot.used < before);
        let groups = || GROUPS.iter().filter(move |group| group.image_side == side);
        // Groups fill in order, so another one opens only when it must.
        groups()
            .find_map(|group| {
                group
                    .slots()
                    .rev()
                    .find(|slot| idle(slot) && self.slots[*slot].key.is_none())
            })
            .or_else(|| {
                groups()
                    .flat_map(UiServerImageGroup::slots)
                    .filter(idle)
                    .min_by_key(|&slot| self.slots[slot].used)
            })
    }

    /// Stores the finished `page` of `key`, unless its slot has gone to another image, and frees
    /// the smaller slot a promoted image drew from.
    fn fill(&mut self, key: &str, page: UiTexturePage) -> Option<ServerTexture> {
        let mut index = self.decoding(key)?;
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
        for slot in &mut self.slots {
            if slot.landed && slot.key.as_deref() == Some(key) {
                slot.key = None;
            }
        }
        let slot = &mut self.slots[index];
        slot.page = Some(page);
        slot.landed = true;
        let [width, height] = slot.size.map(|side| side as u16);
        Some(ServerTexture {
            page: (FIRST_PAGE + index) as u16,
            rect: [0, 0, width, height],
        })
    }

    /// Frees the slot waiting for an image that cannot be decoded.
    fn release(&mut self, key: &str) {
        if let Some(index) = self.decoding(key) {
            self.slots[index].key = None;
            self.slots[index].used = 0;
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

/// The largest image side `texture`'s shared page or slot holds.
fn drawn_side(texture: ServerTexture) -> Option<u32> {
    match usize::from(texture.page).checked_sub(FIRST_PAGE) {
        Some(slot) => ui_server_image_group(slot).map(|group| group.image_side),
        None => Some(PAGE_SIDE),
    }
}

fn largest_side(texture: ServerTexture) -> u32 {
    u32::from(texture.rect[2].max(texture.rect[3]))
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
        let claim = self
            .slots
            .claim(key, source.size, self.residency.clock, protected);
        claim.is_some_and(|claim| self.decode_into(claim, key, source, within_budget))
    }

    /// Marks `key`'s resident `texture` drawn by the current request; whether it is a shrunk copy.
    pub(super) fn draw_resident(&mut self, key: &str, texture: ServerTexture) -> bool {
        let page = usize::from(texture.page);
        match self.residency.pages.get_mut(page) {
            Some(page) => page.used = self.residency.clock,
            None => self.slots.draw(page, self.residency.clock),
        }
        // Every shrunk copy fills its page or slot size, so most images need no source lookup.
        self.native_enabled
            && drawn_side(texture) == Some(largest_side(texture))
            && !self.client_rasters.contains_key(key)
            && self
                .native_source(key)
                .is_some_and(|source| source.size[0].max(source.size[1]) > largest_side(texture))
    }

    /// Starts moving `key`, whose resident copy is shrunk, to a larger slot idle since before the
    /// previous frame. The copy draws until the larger one lands.
    pub(super) fn promote(&mut self, key: &str, within_budget: bool) {
        if self.decodes.failed(key) {
            return;
        }
        let (Some(texture), Some(source)) = (self.placement(key), self.native_source(key)) else {
            return;
        };
        let (drawn, recent) = (largest_side(texture), self.recent());
        let claim = self
            .slots
            .claim_larger(key, source.size, drawn, self.residency.clock, recent);
        if let Some(claim) = claim {
            self.decode_into(claim, key, &source, within_budget);
        }
    }

    /// Stops the image that lost the claimed slot drawing from it, then decodes `key` for it.
    fn decode_into(
        &mut self,
        (slot, lost): Claim,
        key: &str,
        source: &Source,
        within_budget: bool,
    ) -> bool {
        if let Some(lost) = lost
            && self.vacated(slot, &lost)
        {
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

    /// Drops `key`'s placement if it draws from `slot`, not from a smaller copy it keeps while
    /// the slot decodes; whether it did.
    fn vacated(&mut self, slot: usize, key: &str) -> bool {
        let drawn = self
            .residency
            .resident
            .get(key)
            .is_some_and(|texture| usize::from(texture.page) == FIRST_PAGE + slot);
        drawn && self.residency.resident.remove(key).is_some()
    }

    /// Publishes a finished slot decode, or frees the slot of an image that has none.
    pub(super) fn finish_slot(&mut self, key: String, page: Option<UiTexturePage>) {
        let Some(page) = page else {
            self.slots.release(&key);
            self.decodes.store(key, None);
            return;
        };
        if let Some(texture) = self.slots.fill(&key, page) {
            self.residency.resident.insert(key, texture);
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

    /// The slot image at `page`, counted from the first server page.
    pub(super) fn slot_page(&self, page: usize) -> Option<UiTexturePage> {
        self.slot_pages()
            .into_iter()
            .nth(page.checked_sub(FIRST_PAGE)?)
    }

    /// Drops every slot image and its memory, as when the session that drew them ends.
    pub fn release_slots(&mut self) {
        let slots = std::mem::take(&mut self.slots).slots;
        for (index, slot) in slots.into_iter().enumerate() {
            if let Some(key) = slot.key {
                self.vacated(index, &key);
            }
            self.dirty |= slot.page.is_some();
        }
        self.revision.bump();
    }
}

#[cfg(test)]
mod tests;
