//! Bounded glyph-rectangle residency shared by GPU preparation and offline checks.

use foldhash::fast::FixedState;
use hashbrown::HashMap;

#[cfg(test)]
mod bench_tests;
mod frame;
#[cfg(test)]
mod sheet_tests;
pub use frame::{FontAtlasFrame, FontAtlasVertex};

/// A font page uses at most one MiB of R8 GPU storage.
pub const FONT_ATLAS_SIDE: u32 = assets::FONT_FALLBACK_ATLAS_SIDE;
/// Bounds residency metadata even for one-texel glyphs.
pub const MAX_FONT_ATLAS_GLYPHS: usize = 4096;
/// Glyph rectangles include one texel of their original sampling neighborhood.
pub const FONT_ATLAS_GUTTER: u16 = 1;

pub type FontRect = [u16; 4];

/// One row of glyphs, evicted as a whole.
#[derive(Clone, Copy, Debug)]
struct Shelf {
    /// Where the next glyph goes.
    x: u32,
    y: u32,
    height: u32,
    glyphs: usize,
    /// The last frame that drew one of its glyphs.
    last_used: u64,
    /// Emptied by the plan being built.
    evicted: bool,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    origin: [u16; 2],
    shelf: usize,
}

/// Shelves with one frame's missing glyphs placed, kept apart until the whole frame is decided.
#[derive(Debug, Default)]
struct Plan {
    shelves: Vec<Shelf>,
    glyphs: usize,
    placed: Vec<(FontRect, Slot)>,
}

impl Plan {
    fn restart(&mut self, shelves: &[Shelf], glyphs: usize) {
        self.shelves.clear();
        self.shelves.extend_from_slice(shelves);
        self.glyphs = glyphs;
        self.placed.clear();
    }

    /// Reserves a rectangle and its sampling gutter; `append` uses only the last shelf.
    fn place(&mut self, rect: FontRect, side: u32, frame: u64, append: bool) -> bool {
        let pad = u32::from(FONT_ATLAS_GUTTER);
        let [Some(width), Some(height)] = [0, 1].map(|axis| {
            rect[axis + 2]
                .checked_sub(rect[axis])
                .filter(|&size| size > 0)
        }) else {
            return false;
        };
        let [width, height] = [width, height].map(|size| u32::from(size) + 2 * pad);
        if width > side || height > side {
            return false;
        }
        let Some(index) = self.shelf_for([width, height], side, frame, append) else {
            return false;
        };
        let shelf = &mut self.shelves[index];
        let origin = [(shelf.x + pad) as u16, (shelf.y + pad) as u16];
        shelf.x += width;
        shelf.height = shelf.height.max(height);
        shelf.glyphs += 1;
        shelf.last_used = frame;
        self.glyphs += 1;
        let slot = Slot {
            origin,
            shelf: index,
        };
        self.placed.push((rect, slot));
        true
    }

    /// The closest-fitting shelf with room, a new shelf, or the least recently drawn one emptied.
    fn shelf_for(
        &mut self,
        [width, height]: [u32; 2],
        side: u32,
        frame: u64,
        append: bool,
    ) -> Option<usize> {
        let last = self.shelves.len().saturating_sub(1);
        // Nothing lies below the last shelf, so it can still grow.
        let holds = |index: usize, shelf: &Shelf| {
            height <= shelf.height || (index == last && shelf.y + height <= side)
        };
        if self.glyphs < MAX_FONT_ATLAS_GLYPHS {
            let room = self
                .shelves
                .iter()
                .enumerate()
                .skip(if append { last } else { 0 })
                .filter(|&(index, shelf)| shelf.x + width <= side && holds(index, shelf))
                .min_by_key(|(_, shelf)| shelf.height.max(height));
            if let Some((index, _)) = room {
                return Some(index);
            }
            let y = self
                .shelves
                .last()
                .map_or(0, |shelf| shelf.y + shelf.height);
            if y + height <= side {
                self.shelves.push(Shelf {
                    x: 0,
                    y,
                    height,
                    glyphs: 0,
                    last_used: frame,
                    evicted: false,
                });
                return Some(self.shelves.len() - 1);
            }
        }
        let (index, _) = self
            .shelves
            .iter()
            .enumerate()
            .filter(|&(index, shelf)| shelf.last_used != frame && holds(index, shelf))
            .min_by_key(|(_, shelf)| shelf.last_used)?;
        let shelf = &mut self.shelves[index];
        self.glyphs -= shelf.glyphs;
        shelf.x = 0;
        shelf.glyphs = 0;
        shelf.evicted = true;
        Some(index)
    }
}

/// Retains glyphs until the page fills, then evicts the shelves drawn least recently.
#[derive(Debug)]
pub struct FontAtlas {
    side: u32,
    /// Counts prepared frames, ordering shelf use.
    frame: u64,
    shelves: Vec<Shelf>,
    /// Looked up for every glyph triangle each prepared frame; its iteration order never
    /// affects placement.
    resident: HashMap<FontRect, Slot, FixedState>,
    uploads: Vec<FontRect>,
    plan: Plan,
    /// The current frame alone in an empty page, tried when fragmentation defeats `plan`.
    repack: Plan,
    /// `plan` replaces every resident glyph.
    repacked: bool,
}

impl Default for FontAtlas {
    fn default() -> Self {
        Self {
            side: FONT_ATLAS_SIDE,
            frame: 0,
            shelves: Vec::new(),
            resident: HashMap::default(),
            uploads: Vec::new(),
            plan: Plan::default(),
            repack: Plan::default(),
            repacked: false,
        }
    }
}

impl FontAtlas {
    /// Creates a cache with an admitted power-of-two texture side.
    pub fn new(side: u32) -> Self {
        assert!(side.is_power_of_two() && side <= FONT_ATLAS_SIDE);
        Self {
            side,
            ..Self::default()
        }
    }

    /// Resolves every sorted, unique request before any texture write or draw can occur.
    /// Placements stay unchanged when it returns false.
    pub fn prepare(&mut self, requested: &[FontRect]) -> bool {
        let fits = self.resolve(requested, false) == 0;
        if fits {
            self.commit();
        }
        fits
    }

    /// Places the unique requests that fit, in order, and returns how many did not. Resident
    /// glyphs win unless repacking the page draws more, so repeating an overfull frame leaves
    /// out the same ones.
    pub fn prepare_available(&mut self, requested: &[FontRect]) -> usize {
        let missed = self.resolve(requested, true);
        self.commit();
        missed
    }

    /// Plans the frame's missing glyphs, returning how many have no room. Only a `partial`
    /// frame may adopt a repack that still misses some.
    fn resolve(&mut self, requested: &[FontRect], partial: bool) -> usize {
        self.uploads.clear();
        self.plan.placed.clear();
        self.repacked = false;
        self.frame += 1;
        let mut missing = false;
        for rect in requested {
            match self.resident.get(rect) {
                Some(slot) => self.shelves[slot.shelf].last_used = self.frame,
                None => missing = true,
            }
        }
        if !missing {
            return 0;
        }
        self.plan.restart(&self.shelves, self.resident.len());
        let mut missed = 0;
        for &rect in requested {
            if !self.resident.contains_key(&rect)
                && !self.plan.place(rect, self.side, self.frame, false)
            {
                missed += 1;
            }
        }
        if missed == 0 {
            return 0;
        }
        // A tie keeps the placements, so a repeated frame neither moves nor uploads a glyph.
        let limit = if partial { missed } else { 1 };
        self.repack.restart(&[], 0);
        // Partial frames fill every shelf's gaps, or the next frame would find room in them.
        let repack_missed = requested
            .iter()
            .filter(|&&rect| !self.repack.place(rect, self.side, self.frame, !partial))
            .take(limit)
            .count();
        self.repacked = repack_missed < limit;
        if self.repacked {
            std::mem::swap(&mut self.plan, &mut self.repack);
            return repack_missed;
        }
        missed
    }

    /// Adopts the planned shelves and queues their new glyphs for upload.
    fn commit(&mut self) {
        if self.plan.placed.is_empty() {
            return;
        }
        if self.repacked {
            self.resident.clear();
        } else if self.plan.shelves.iter().any(|shelf| shelf.evicted) {
            // A shelf opened by this plan has no resident glyphs yet.
            self.resident
                .retain(|_, slot| !self.plan.shelves[slot.shelf].evicted);
            for shelf in &mut self.plan.shelves {
                shelf.evicted = false;
            }
        }
        std::mem::swap(&mut self.shelves, &mut self.plan.shelves);
        // One shelf's new glyphs are contiguous, so this order lets them upload as one strip.
        self.plan
            .placed
            .sort_unstable_by_key(|(_, slot)| (slot.origin[1], slot.origin[0]));
        for (rect, slot) in self.plan.placed.drain(..) {
            self.resident.insert(rect, slot);
            self.uploads.push(rect);
        }
    }

    /// Returns the resident origin corresponding to the requested rectangle's top-left texel.
    pub fn origin(&self, rect: FontRect) -> Option<[u16; 2]> {
        self.resident.get(&rect).map(|slot| slot.origin)
    }

    /// Rectangles whose texels must be issued before this frame is drawn, shelf by shelf.
    pub fn uploads(&self) -> &[FontRect] {
        &self.uploads
    }

    /// Forgets residency after a source-page or GPU-allocation replacement.
    pub fn clear(&mut self) {
        self.shelves.clear();
        self.resident.clear();
        self.uploads.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_glyphs_are_resident_in_the_first_frame_and_warm_frames_do_no_uploads() {
        let mut atlas = FontAtlas::default();
        let requested = [[0, 0, 18, 18], [20, 0, 38, 18]];
        assert!(atlas.prepare(&requested));
        assert_eq!(atlas.uploads(), requested);
        assert!(requested.iter().all(|rect| atlas.origin(*rect).is_some()));
        let positions = requested.map(|rect| atlas.origin(rect));
        assert!(atlas.prepare(&requested));
        assert!(atlas.uploads().is_empty());
        assert_eq!(positions, requested.map(|rect| atlas.origin(rect)));
    }

    #[test]
    fn churn_reclaims_old_glyphs_without_evicting_any_current_frame_request() {
        let mut atlas = FontAtlas {
            side: 64,
            ..Default::default()
        };
        for frame in 0..1000u16 {
            let requested = [[frame, 0, frame + 25, 25], [frame, 30, frame + 25, 55]];
            assert!(atlas.prepare(&requested));
            for rect in requested {
                let [x, y] = atlas.origin(rect).unwrap();
                assert!(u32::from(x + 25 + FONT_ATLAS_GUTTER) <= atlas.side);
                assert!(u32::from(y + 25 + FONT_ATLAS_GUTTER) <= atlas.side);
            }
            assert!(atlas.resident.len() <= 4);
        }
    }

    #[test]
    fn a_frame_exceeding_the_bound_is_rejected_before_changing_residency() {
        let mut atlas = FontAtlas {
            side: 32,
            ..Default::default()
        };
        let first = [0, 0, 20, 20];
        assert!(atlas.prepare(&[first]));
        let origin = atlas.origin(first);
        assert!(!atlas.prepare(&[first, [20, 0, 40, 20]]));
        assert_eq!(atlas.origin(first), origin);
        assert!(atlas.uploads().is_empty());
        assert!(!atlas.prepare(&[[0, 0, 33, 1]]));
        assert!(!atlas.prepare(&[[3, 0, 2, 1]]));
    }

    /// Four rectangles fill a 64-texel page as two shelves of two.
    fn quarter(index: u16) -> FontRect {
        [index * 30, 0, index * 30 + 25, 25]
    }

    fn page(side: u32) -> FontAtlas {
        FontAtlas {
            side,
            ..Default::default()
        }
    }

    #[test]
    fn the_least_recently_drawn_shelf_leaves_first() {
        let mut atlas = page(64);
        assert!(atlas.prepare(&[quarter(0), quarter(1)]));
        assert!(atlas.prepare(&[quarter(2), quarter(3)]));
        // Drawing one glyph keeps its whole shelf.
        assert!(atlas.prepare(&[quarter(0)]));
        assert!(atlas.prepare(&[quarter(4)]));
        assert_eq!(atlas.uploads(), [quarter(4)]);
        assert!(
            [0, 1, 4]
                .map(quarter)
                .iter()
                .all(|&rect| atlas.origin(rect).is_some())
        );
        assert!(
            [2, 3]
                .map(quarter)
                .iter()
                .all(|&rect| atlas.origin(rect).is_none())
        );
    }

    #[test]
    fn a_glyph_drawn_this_frame_is_never_evicted_for_another() {
        let mut atlas = page(64);
        assert!(atlas.prepare(&[quarter(0), quarter(1)]));
        assert!(atlas.prepare(&[quarter(2), quarter(3)]));
        let kept = [quarter(0), quarter(1)];
        let origins = kept.map(|rect| atlas.origin(rect));
        // The oldest shelf is drawn again, so the newer idle one makes room.
        assert!(atlas.prepare(&[quarter(0), quarter(1), quarter(4)]));
        assert_eq!(atlas.uploads(), [quarter(4)]);
        assert_eq!(kept.map(|rect| atlas.origin(rect)), origins);
    }

    #[test]
    fn fragmented_shelves_repack_only_the_current_frame() {
        let mut atlas = page(64);
        for row in 0..6 {
            let small: Vec<_> = (0..6)
                .map(|column| [column * 10, row * 10, column * 10 + 8, row * 10 + 8])
                .collect();
            assert!(atlas.prepare(&small));
        }
        let tall = [0, 100, 50, 150];
        assert!(atlas.prepare(&[[0, 0, 8, 8], tall]));
        assert_eq!(atlas.uploads().len(), 2);
        assert_eq!(atlas.resident.len(), 2);
    }

    #[test]
    fn the_glyph_count_bound_evicts_idle_shelves() {
        let texel = |index: u16| {
            [
                index % 64 * 2,
                index / 64 * 2,
                index % 64 * 2 + 1,
                index / 64 * 2 + 1,
            ]
        };
        let mut atlas = FontAtlas::default();
        let full: Vec<_> = (0..MAX_FONT_ATLAS_GLYPHS as u16).map(texel).collect();
        assert!(atlas.prepare(&full));
        assert!(atlas.prepare(&[texel(MAX_FONT_ATLAS_GLYPHS as u16)]));
        assert!(atlas.resident.len() <= MAX_FONT_ATLAS_GLYPHS);
        assert!(atlas.resident.len() > 1, "only one shelf had to leave");
    }

    #[test]
    fn an_overfull_page_keeps_a_stable_subset_without_uploading_it_again() {
        let mut atlas = page(64);
        let first = quarter(5);
        assert!(atlas.prepare(&[first]));
        let requested = [0, 1, 2, 3, 4, 5].map(quarter);
        assert_eq!(atlas.prepare_available(&requested), 2);
        assert_eq!(atlas.uploads().len(), 3);
        assert!(atlas.origin(first).is_some(), "resident glyphs win");
        let drawn = requested.map(|rect| atlas.origin(rect));
        for _ in 0..3 {
            assert_eq!(atlas.prepare_available(&requested), 2);
            assert!(atlas.uploads().is_empty());
            assert_eq!(requested.map(|rect| atlas.origin(rect)), drawn);
        }
        assert!(
            !atlas.prepare(&requested),
            "strict pages still refuse the frame"
        );
        assert_eq!(requested.map(|rect| atlas.origin(rect)), drawn);
    }

    /// `count` distinct squares, on a source row no other `row` shares.
    fn squares(side: u16, row: u16, count: u16) -> Vec<FontRect> {
        (0..count)
            .map(|index| {
                let [x, y] = [index * (side + 2), row * 300];
                [x, y, x + side, y + side]
            })
            .collect()
    }

    /// Prepares `frame`, expecting all but one glyph drawn and nothing to change on a repeat.
    fn assert_one_left_out_and_stable(atlas: &mut FontAtlas, frame: &[FontRect]) {
        let origins = |atlas: &FontAtlas| -> Vec<_> {
            frame.iter().map(|&rect| atlas.origin(rect)).collect()
        };
        assert_eq!(atlas.prepare_available(frame), 1);
        let drawn = origins(atlas);
        assert_eq!(drawn.iter().flatten().count(), frame.len() - 1);
        for _ in 0..3 {
            assert_eq!(atlas.prepare_available(frame), 1);
            assert!(atlas.uploads().is_empty());
            assert_eq!(origins(atlas), drawn);
        }
    }

    /// Idle shelves too short for the new icons must not keep the page from them.
    #[test]
    fn an_overfull_frame_replaces_idle_short_shelves() {
        let mut atlas = FontAtlas::default();
        let small: Vec<_> = (0..15).flat_map(|row| squares(64, row, 15)).collect();
        assert_eq!(atlas.prepare_available(&small), 0);
        let icons = squares(256, 20, 10);
        assert_one_left_out_and_stable(&mut atlas, &icons);
        assert!(small.iter().all(|&rect| atlas.origin(rect).is_none()));
    }

    /// Text still drawn beside old icons must not hold their whole shelf.
    #[test]
    fn an_overfull_frame_moves_text_off_a_tall_shelf() {
        let mut atlas = FontAtlas::default();
        let text = squares(16, 0, 60);
        let first = [squares(256, 1, 3), text.clone()].concat();
        assert_eq!(atlas.prepare_available(&first), 0);
        let second = [squares(256, 2, 10), text].concat();
        assert_one_left_out_and_stable(&mut atlas, &second);
    }

    /// Outline text may repack only when the whole frame then fits.
    #[test]
    fn a_strict_frame_never_adopts_a_partial_repack() {
        let mut atlas = FontAtlas::default();
        let small: Vec<_> = (0..15).flat_map(|row| squares(64, row, 15)).collect();
        assert!(atlas.prepare(&small));
        let icons = squares(256, 20, 10);
        assert!(!atlas.prepare(&icons));
        assert!(small.iter().all(|&rect| atlas.origin(rect).is_some()));
        assert!(atlas.prepare(&icons[..9]));
    }
}
