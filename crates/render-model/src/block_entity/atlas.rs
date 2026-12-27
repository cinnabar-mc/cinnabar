//! Block-entity texture atlas: packed static pixels followed by append-only pages of
//! runtime-rasterized maps and sign text, retaining their pixel rects as either pool grows.

use std::{collections::BTreeMap, sync::Arc};

use foldhash::fast::FixedState;
use hashbrown::HashMap;

use assets::RuntimeBlockEntityAssets;

use super::artwork::{MAX_ATLAS_SIDE, StaticTexture, appended_layout};

/// Size of one text canvas cell in atlas pixels.
pub const TEXT_CELL: [u32; 2] = [96, 48];
const TEXT_COLUMNS: u32 = 10;
/// Rows of text cells added each time the text strip grows.
const TEXT_PAGE_ROWS: u32 = 10;
const TEXT_PAGE_HEIGHT: u32 = TEXT_CELL[1] * TEXT_PAGE_ROWS;
/// Text cells per page.
pub const TEXT_SLOT_COUNT: usize = (TEXT_COLUMNS * TEXT_PAGE_ROWS) as usize;
/// Memory safety cap on text pages (800 distinct texts, about 16 MB at a 1024-wide atlas).
pub(super) const MAX_TEXT_PAGES: usize = 8;
/// Size of one map image cell: a full 128x128 map.
pub const MAP_CELL: [u32; 2] = [128, 128];
const MAP_COLUMNS: u32 = 8;
const MAP_ROWS: u32 = 2;
const MAP_STRIP_HEIGHT: u32 = MAP_CELL[1] * MAP_ROWS;

/// Append-only canvas pages keep previously returned pixel rects stable as either pool grows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DynamicLayout {
    text: Vec<u32>,
    maps: Vec<u32>,
    height: u32,
}

impl Default for DynamicLayout {
    fn default() -> Self {
        Self {
            maps: vec![0],
            text: vec![MAP_STRIP_HEIGHT],
            height: dynamic_height(1),
        }
    }
}

impl DynamicLayout {
    /// Appends new pool pages without relocating any existing text or map cell.
    fn extend(&mut self, text_pages: usize, map_pages: usize) {
        while self.text.len() < text_pages {
            self.text.push(self.height);
            self.height += TEXT_PAGE_HEIGHT;
        }
        while self.maps.len() < map_pages {
            self.maps.push(self.height);
            self.height += MAP_STRIP_HEIGHT;
        }
    }
}
/// Minimum carrier width that fits every fixed map and text row in a prepared scene.
pub const MIN_DYNAMIC_ATLAS_WIDTH: u32 = {
    let maps = MAP_COLUMNS * MAP_CELL[0];
    let text = TEXT_COLUMNS * TEXT_CELL[0];
    if maps > text { maps } else { text }
};
/// Canvases each pool rasterizes per frame. A burst of new signs or maps, such as a lobby
/// streaming in, fills over the following frames instead of all in one.
pub(crate) const MAX_NEW_CELLS_PER_FRAME: usize = 16;

/// Height of the dynamic strips below the static atlas: maps, then `text_pages` text pages.
pub(super) const fn dynamic_height(text_pages: u32) -> u32 {
    MAP_STRIP_HEIGHT + text_pages * TEXT_PAGE_HEIGHT
}

/// A pixel rect in the full atlas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AtlasRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// A pack texture placed in the atlas, with the size its model UVs were authored against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureRef {
    pub rect: AtlasRect,
    pub logical: [f32; 2],
}

impl TextureRef {
    /// Converts a `[u, v, width, height]` texel rect of the logical texture to atlas-pixel
    /// `[u0, v0, u1, v1]`, so a higher-resolution replacement texture still maps.
    #[must_use]
    pub fn rect_uv(&self, texels: [f32; 4]) -> [f32; 4] {
        let scale_x = self.rect.width / self.logical[0];
        let scale_y = self.rect.height / self.logical[1];
        [
            self.rect.x + texels[0] * scale_x,
            self.rect.y + texels[1] * scale_y,
            self.rect.x + (texels[0] + texels[2]) * scale_x,
            self.rect.y + (texels[1] + texels[3]) * scale_y,
        ]
    }
}

#[derive(Clone, Debug)]
pub struct BlockEntityAtlas {
    size: [u32; 2],
    static_height: u32,
    static_rgba8: Arc<[u8]>,
    placements: BTreeMap<Box<str>, AtlasRect>,
    identity: [u8; 32],
    layout: DynamicLayout,
}

impl BlockEntityAtlas {
    #[must_use]
    pub fn from_assets(assets: &RuntimeBlockEntityAssets) -> Self {
        let [width, static_height] = assets.atlas_size();
        Self {
            size: [width, static_height + dynamic_height(1)],
            static_height,
            static_rgba8: Arc::clone(assets.atlas_rgba8()),
            placements: assets
                .placements()
                .iter()
                .map(|placement| {
                    (
                        placement.name.clone(),
                        AtlasRect {
                            x: placement.x as f32,
                            y: placement.y as f32,
                            width: placement.width as f32,
                            height: placement.height as f32,
                        },
                    )
                })
                .collect(),
            identity: assets.identity(),
            layout: DynamicLayout::default(),
        }
    }

    /// Text pages the atlas height currently covers.
    #[must_use]
    pub fn text_pages(&self) -> u32 {
        self.layout.text.len() as u32
    }

    /// Extends the atlas to cover `pages` text pages; existing cells keep their pixel rects.
    pub fn set_text_pages(&mut self, pages: u32) {
        self.layout.extend(pages as usize, self.layout.maps.len());
        self.size[1] = self.static_height + self.layout.height;
    }

    /// Publishes append-only canvas placement and the texture height covering it.
    pub(super) fn set_layout(&mut self, layout: &DynamicLayout) {
        self.layout.clone_from(layout);
        self.size[1] = self.static_height + self.layout.height;
    }

    /// Stable pixel placement of the installed canvas pages.
    pub(super) fn layout(&self) -> &DynamicLayout {
        &self.layout
    }

    /// Full atlas size including the dynamic strip.
    #[must_use]
    pub const fn size(&self) -> [u32; 2] {
        self.size
    }

    #[must_use]
    pub const fn static_height(&self) -> u32 {
        self.static_height
    }

    #[must_use]
    pub fn static_rgba8(&self) -> &Arc<[u8]> {
        &self.static_rgba8
    }

    #[must_use]
    pub const fn identity(&self) -> [u8; 32] {
        self.identity
    }

    /// A packed pack texture by pack-relative path without extension.
    #[must_use]
    pub fn texture(&self, name: &str, logical: [f32; 2]) -> Option<TextureRef> {
        self.placements.get(name).map(|rect| TextureRef {
            rect: *rect,
            logical,
        })
    }

    /// Finds the static texture containing a point in atlas pixels.
    pub(super) fn static_texture_at(&self, [x, y]: [f32; 2]) -> Option<AtlasRect> {
        self.placements
            .values()
            .find(|rect| {
                (rect.x..rect.x + rect.width).contains(&x)
                    && (rect.y..rect.y + rect.height).contains(&y)
            })
            .copied()
    }

    /// The rect of dynamic map cell `slot`.
    #[must_use]
    pub fn map_cell(&self, slot: usize) -> Option<AtlasRect> {
        let page_slots = (MAP_COLUMNS * MAP_ROWS) as usize;
        let offset = *self.layout.maps.get(slot / page_slots)?;
        let slot = (slot % page_slots) as u32;
        Some(AtlasRect {
            x: ((slot % MAP_COLUMNS) * MAP_CELL[0]) as f32,
            y: (self.static_height + offset + (slot / MAP_COLUMNS) * MAP_CELL[1]) as f32,
            width: MAP_CELL[0] as f32,
            height: MAP_CELL[1] as f32,
        })
    }

    /// Prepares the world atlas once per pack, leaving the shared source pixels untouched.
    pub(super) fn prepare(assets: &RuntimeBlockEntityAssets, textures: &[StaticTexture]) -> Self {
        let mut atlas = Self::from_assets(assets);
        atlas.append_textures(textures);
        super::banner::prepare_masks(assets, &mut atlas.static_rgba8);
        if !Arc::ptr_eq(&atlas.static_rgba8, assets.atlas_rgba8()) {
            atlas.refresh_identity();
        }
        atlas
    }

    /// Shelf-packs `textures` into new static rows below the packed ones, moving the dynamic
    /// strips down; textures wider than the atlas or already present are skipped.
    fn append_textures(&mut self, textures: &[StaticTexture]) {
        let Some((added_height, placements)) = appended_layout(self.size[0], textures, |name| {
            self.placements.contains_key(name)
        }) else {
            return;
        };
        if placements.is_empty() {
            return;
        }
        let width = self.size[0];
        let height = self.static_height + added_height;
        let mut pixels = self.static_rgba8.to_vec();
        pixels.resize(height as usize * width as usize * 4, 0);
        for (texture, mut rect) in placements {
            rect.y += self.static_height as f32;
            for row in 0..texture.height {
                let target =
                    ((rect.y as u32 + row) as usize * width as usize + rect.x as usize) * 4;
                let source = row as usize * texture.width as usize * 4;
                let length = texture.width as usize * 4;
                pixels[target..target + length]
                    .copy_from_slice(&texture.rgba8[source..source + length]);
            }
            self.placements.insert(texture.name.as_str().into(), rect);
        }
        self.static_height = height;
        self.size[1] = height + self.layout.height;
        self.static_rgba8 = Arc::from(pixels);
    }

    /// Identifies the final pixels and placements independently of dynamic canvas growth.
    fn refresh_identity(&mut self) {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(self.identity);
        hash.update(self.size[0].to_le_bytes());
        hash.update(self.static_height.to_le_bytes());
        hash.update(&self.static_rgba8);
        for (name, rect) in &self.placements {
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            for value in [rect.x, rect.y, rect.width, rect.height] {
                hash.update(value.to_bits().to_le_bytes());
            }
        }
        self.identity = hash.finalize().into();
    }

    /// One RGBA8 texel of a packed texture, in the texture's own pixel coordinates.
    #[must_use]
    pub fn texel(&self, name: &str, x: u32, y: u32) -> Option<[u8; 4]> {
        let rect = self.placements.get(name)?;
        if x as f32 >= rect.width || y as f32 >= rect.height {
            return None;
        }
        let row = rect.y as u32 + y;
        let column = rect.x as u32 + x;
        let start = (row as usize * self.size[0] as usize + column as usize) * 4;
        self.static_rgba8.get(start..start + 4)?.try_into().ok()
    }

    /// The rect of dynamic text cell `slot`.
    #[must_use]
    pub fn text_cell(&self, slot: usize) -> Option<AtlasRect> {
        let offset = *self.layout.text.get(slot / TEXT_SLOT_COUNT)?;
        let slot = (slot % TEXT_SLOT_COUNT) as u32;
        Some(AtlasRect {
            x: ((slot % TEXT_COLUMNS) * TEXT_CELL[0]) as f32,
            y: (self.static_height + offset + (slot / TEXT_COLUMNS) * TEXT_CELL[1]) as f32,
            width: TEXT_CELL[0] as f32,
            height: TEXT_CELL[1] as f32,
        })
    }
}

/// Runtime-rasterized pixels of one occupied map or text cell. An unchanged cell keeps its
/// allocation from frame to frame, so comparing allocations finds the repainted ones.
#[derive(Clone, Debug, PartialEq)]
pub struct DynamicCanvas {
    /// Top-left atlas pixel, with rows counted from the end of the static ones.
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub rgba8: Arc<[u8]>,
}

/// Least-recently-used allocation of equally sized RGBA cells, growing by whole pages so
/// earlier slots never move.
#[derive(Debug)]
struct CellPool {
    cell: [u32; 2],
    columns: u32,
    rows_per_page: u32,
    max_pages: usize,
    keys: Vec<Option<u64>>,
    /// The pixels of each occupied slot, shared with every frame that shows them.
    canvases: Vec<Option<Arc<[u8]>>>,
    /// The slot holding each `Some` entry of `keys`, so a hit needs no scan of every slot.
    slots_by_key: HashMap<u64, usize, FixedState>,
    last_used: Vec<u64>,
    previous_start: u64,
    clock: u64,
    /// The first clock value of the current frame; slots used since then are never evicted.
    frame_start: u64,
    /// Canvases rasterized since the frame started, bounded by [`MAX_NEW_CELLS_PER_FRAME`].
    made_this_frame: usize,
    revision: u64,
    capped: bool,
}

impl CellPool {
    fn new(cell: [u32; 2], columns: u32, rows_per_page: u32, max_pages: usize) -> Self {
        let mut pool = Self {
            cell,
            columns,
            rows_per_page,
            max_pages,
            keys: Vec::new(),
            canvases: Vec::new(),
            slots_by_key: HashMap::with_hasher(FixedState::default()),
            last_used: Vec::new(),
            previous_start: 0,
            clock: 0,
            frame_start: 1,
            made_this_frame: 0,
            revision: 0,
            capped: false,
        };
        pool.add_page();
        pool.revision = 0;
        pool
    }

    fn page_slots(&self) -> usize {
        (self.columns * self.rows_per_page) as usize
    }

    fn pages(&self) -> usize {
        self.keys.len() / self.page_slots()
    }

    fn add_page(&mut self) {
        self.keys.resize(self.keys.len() + self.page_slots(), None);
        self.canvases.resize(self.keys.len(), None);
        self.last_used.resize(self.keys.len(), 0);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Returns the slot for key, rasterizing make on a miss with bounded per-frame work.
    /// Evicts only unused slots; returns None for invalid canvases or exhausted page/raster budgets.
    fn slot(&mut self, key: u64, make: impl FnOnce() -> Vec<u8>) -> Option<usize> {
        self.clock += 1;
        if let Some(&slot) = self.slots_by_key.get(&key) {
            self.last_used[slot] = self.clock;
            return Some(slot);
        }
        if self.made_this_frame >= MAX_NEW_CELLS_PER_FRAME {
            return None;
        }
        // Grow before evicting a late hit. At the cap a repaint needs the old cell now.
        let can_grow = self.pages() < self.max_pages;
        let free = self.keys.iter().position(Option::is_none).or_else(|| {
            let oldest = (0..self.keys.len()).min_by_key(|&slot| self.last_used[slot])?;
            let protected_since = if can_grow {
                self.previous_start
            } else {
                self.frame_start
            };
            (self.last_used[oldest] < protected_since).then_some(oldest)
        });
        let slot = match free {
            Some(slot) => slot,
            None if can_grow => {
                let slot = self.keys.len();
                self.add_page();
                slot
            }
            None => {
                if !self.capped {
                    self.capped = true;
                    tracing::warn!(
                        "block-entity canvas cap reached: {} cells of {:?} px are in use this frame; further canvases are not drawn",
                        self.keys.len(),
                        self.cell
                    );
                }
                return None;
            }
        };
        let canvas = make();
        self.made_this_frame += 1;
        if canvas.len() != (self.cell[0] * self.cell[1] * 4) as usize {
            return None;
        }
        self.canvases[slot] = Some(canvas.into());
        if let Some(evicted) = self.keys[slot].replace(key) {
            self.slots_by_key.remove(&evicted);
        }
        self.slots_by_key.insert(key, slot);
        self.last_used[slot] = self.clock;
        self.revision = self.revision.wrapping_add(1);
        Some(slot)
    }

    /// A retained submission can keep using a rect without requesting its key again.
    fn protect(&mut self, rect: AtlasRect, static_height: u32, pages: &[u32]) {
        let [width, height] = self.cell;
        let Some(y) = (rect.y as u32).checked_sub(static_height) else {
            return;
        };
        let Some(page) = pages.partition_point(|&start| start <= y).checked_sub(1) else {
            return;
        };
        let column = rect.x as u32 / width;
        let row = (y - pages[page]) / height;
        if column >= self.columns || row >= self.rows_per_page {
            return;
        }
        let slot = page * self.page_slots() + (row * self.columns + column) as usize;
        if self.last_used[slot] < self.frame_start && self.keys[slot].is_some() {
            self.clock += 1;
            self.last_used[slot] = self.clock;
        }
    }

    /// Occupied cells with their places in the dynamic rows, given each page's first row.
    fn placed<'a>(&'a self, page_rows: &'a [u32]) -> impl Iterator<Item = DynamicCanvas> + 'a {
        let [width, height] = self.cell;
        self.canvases
            .chunks(self.page_slots())
            .zip(page_rows)
            .flat_map(move |(page, first_row)| {
                (0..).zip(page).filter_map(move |(slot, canvas)| {
                    Some(DynamicCanvas {
                        origin: [
                            slot % self.columns * width,
                            first_row + slot / self.columns * height,
                        ],
                        size: self.cell,
                        rgba8: Arc::clone(canvas.as_ref()?),
                    })
                })
            })
    }
}

/// Runtime-rasterized map and text pages below the static atlas.
#[derive(Debug)]
pub struct DynamicCells {
    text: CellPool,
    maps: CellPool,
    layout: DynamicLayout,
    height_limit: u32,
}

impl DynamicCells {
    /// Protects visible cells for the current scan. At the page cap, cells last used in the
    /// previous scan may be reclaimed in place.
    pub(super) fn protect_visible(
        &mut self,
        static_height: u32,
        submissions: &[super::scene::BlockEntitySubmission],
    ) {
        use super::scene::BlockEntityKind;
        for submission in submissions {
            match &submission.kind {
                BlockEntityKind::Sign(sign) => {
                    for face in [sign.front, sign.back].into_iter().flatten() {
                        self.text
                            .protect(face.rect, static_height, &self.layout.text);
                    }
                }
                BlockEntityKind::ItemFrame(frame) => {
                    if let Some(map) = frame.map {
                        self.maps
                            .protect(map.image, static_height, &self.layout.maps);
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether the atlas stride fits every dynamic row within the texture-side limit.
    pub(super) const fn accepts_width(atlas_width: u32) -> bool {
        atlas_width >= MIN_DYNAMIC_ATLAS_WIDTH && atlas_width <= MAX_ATLAS_SIDE
    }

    /// Allocates the initial map/text pages only when every fixed row fits the atlas stride.
    #[must_use]
    pub fn new(atlas_width: u32) -> Option<Self> {
        if !Self::accepts_width(atlas_width) {
            return None;
        }
        Some(Self {
            text: CellPool::new(TEXT_CELL, TEXT_COLUMNS, TEXT_PAGE_ROWS, MAX_TEXT_PAGES),
            maps: CellPool::new(MAP_CELL, MAP_COLUMNS, MAP_ROWS, 1),
            layout: DynamicLayout::default(),
            height_limit: MAX_ATLAS_SIDE,
        })
    }

    /// Clears valid-width canvases and advances revision; invalid widths leave the cache intact.
    pub fn reset(&mut self, atlas_width: u32) -> Option<()> {
        let revision = self.revision().wrapping_add(1);
        *self = Self::new(atlas_width)?;
        self.text.revision = revision;
        Some(())
    }

    /// Resets the raster budget and records the last scan's demand for pools that can grow.
    pub fn begin_frame(&mut self) {
        for pool in [&mut self.text, &mut self.maps] {
            pool.previous_start = pool.frame_start;
            pool.frame_start = pool.clock + 1;
            pool.made_this_frame = 0;
        }
    }

    /// Text pages allocated so far; the atlas must cover them before their cells are drawn.
    #[cfg(test)]
    #[must_use]
    fn text_pages(&self) -> u32 {
        self.text.pages() as u32
    }

    /// Stable pixel placement of the allocated canvas pages.
    pub(super) fn layout(&self) -> &DynamicLayout {
        &self.layout
    }

    /// Allocated rows plus room for every text page admitted with the artwork.
    fn reserved_height(&self) -> u32 {
        self.layout.height + (MAX_TEXT_PAGES - self.text.pages()) as u32 * TEXT_PAGE_HEIGHT
    }

    /// Reserves static rows without losing cached pages or future text capacity.
    pub(super) fn set_height_limit(&mut self, height: u32) -> Option<()> {
        if height < self.reserved_height() {
            return None;
        }
        self.height_limit = height;
        Some(())
    }

    /// Changes whenever any canvas changes.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.text.revision.wrapping_add(self.maps.revision)
    }

    /// Every occupied cell, placed where its previously returned pixel rect lies.
    #[must_use]
    pub fn canvases(&self) -> Arc<[DynamicCanvas]> {
        self.maps
            .placed(&self.layout.maps)
            .chain(self.text.placed(&self.layout.text))
            .collect()
    }

    /// The text slot holding `key`; see [`CellPool::slot`].
    pub fn text_slot(&mut self, key: u64, make: impl FnOnce() -> Vec<u8>) -> Option<usize> {
        let can_grow = self.layout.height + TEXT_PAGE_HEIGHT <= self.height_limit;
        self.text.max_pages = (self.text.pages() + usize::from(can_grow)).min(MAX_TEXT_PAGES);
        let slot = self.text.slot(key, make);
        self.layout.extend(self.text.pages(), self.maps.pages());
        slot
    }

    /// The map slot holding `key`; see [`CellPool::slot`].
    /// Growth leaves room for every text page admitted with the artwork.
    pub fn map_slot(&mut self, key: u64, make: impl FnOnce() -> Vec<u8>) -> Option<usize> {
        let can_grow = self.reserved_height() + MAP_STRIP_HEIGHT <= self.height_limit;
        self.maps.max_pages = self.maps.pages() + usize::from(can_grow);
        let slot = self.maps.slot(key, make);
        self.layout.extend(self.text.pages(), self.maps.pages());
        slot
    }
}

/// Composes `canvases` into one tightly packed RGBA8 image of the dynamic rows, `size` pixels
/// large and transparent black where no canvas lies.
#[cfg(test)]
pub(super) fn compose_canvases(canvases: &[DynamicCanvas], [width, height]: [u32; 2]) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    for canvas in canvases {
        let [x, y] = canvas.origin.map(|value| value as usize);
        let line = canvas.size[0] as usize * 4;
        for (row, source) in canvas.rgba8.chunks_exact(line).enumerate() {
            let target = (y + row) * stride + x * 4;
            pixels[target..target + line].copy_from_slice(source);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_width_admission_preserves_cached_pixels_and_slots_on_refusal() {
        for width in [0, 1, MIN_DYNAMIC_ATLAS_WIDTH - 1, MAX_ATLAS_SIDE + 1] {
            assert!(DynamicCells::new(width).is_none());
        }
        let width = MIN_DYNAMIC_ATLAS_WIDTH;
        let mut cells = DynamicCells::new(width).unwrap();
        let map = || vec![17; (MAP_CELL[0] * MAP_CELL[1] * 4) as usize];
        assert_eq!(cells.map_slot(1, map), Some(0));
        assert_eq!(
            cells.map_slot(2, || vec![29; (MAP_CELL[0] * MAP_CELL[1] * 4) as usize]),
            Some(1)
        );
        assert_eq!(cells.text_slot(3, || canvas(41)), Some(0));
        let before = pixels(&cells);
        let revision = cells.revision();
        for invalid in [0, 1, width - 1, MAX_ATLAS_SIDE + 1] {
            assert!(cells.reset(invalid).is_none());
            assert_eq!(pixels(&cells), before);
            assert_eq!(cells.revision(), revision);
            assert_eq!(
                cells.map_slot(1, || panic!("retained map must not rasterize")),
                Some(0)
            );
            assert_eq!(
                cells.map_slot(2, || panic!("retained map must not rasterize")),
                Some(1)
            );
            assert_eq!(
                cells.text_slot(3, || panic!("retained text must not rasterize")),
                Some(0)
            );
        }
        assert_eq!(&before[..4], &[17; 4]);
        assert_eq!(&before[(MAP_CELL[0] * 4) as usize..][..4], &[29; 4]);
        assert_eq!(
            &before[(width * MAP_STRIP_HEIGHT * 4) as usize..][..4],
            &[41; 4]
        );
    }

    /// The dynamic rows as the atlas texture shows them.
    fn pixels(cells: &DynamicCells) -> Vec<u8> {
        compose_canvases(
            &cells.canvases(),
            [MIN_DYNAMIC_ATLAS_WIDTH, cells.layout.height],
        )
    }

    fn canvas(value: u8) -> Vec<u8> {
        vec![value; (TEXT_CELL[0] * TEXT_CELL[1] * 4) as usize]
    }

    /// Requests `keys` in order every frame, as a scene drawing all of them does, until each has
    /// a slot. The last frame stays open; returns the slots.
    fn settle(cells: &mut DynamicCells, keys: &[u64], value: u8) -> Vec<usize> {
        loop {
            let slots: Option<Vec<_>> = keys
                .iter()
                .map(|&key| cells.text_slot(key, || canvas(value)))
                .collect();
            if let Some(slots) = slots {
                return slots;
            }
            cells.begin_frame();
        }
    }

    /// A burst of new texts rasterizes a bounded number of canvases per frame; the rest fill on
    /// later frames, into the slots one unbounded frame would have given them.
    #[test]
    fn a_burst_of_new_texts_rasterizes_within_the_frame_budget() {
        const TEXTS: usize = 300;
        let mut text = DynamicCells::new(MIN_DYNAMIC_ATLAS_WIDTH).unwrap();
        let mut most = 0;
        for frame in 1.. {
            let mut made = 0;
            let resolved = (0..TEXTS as u64)
                .filter(|&key| {
                    text.text_slot(key, || {
                        made += 1;
                        canvas(key as u8)
                    })
                    .is_some()
                })
                .count();
            most = usize::max(most, made);
            if resolved == TEXTS {
                assert_eq!(frame, TEXTS.div_ceil(MAX_NEW_CELLS_PER_FRAME));
                break;
            }
            text.begin_frame();
        }
        assert!(
            most <= MAX_NEW_CELLS_PER_FRAME,
            "{most} canvases in one frame"
        );
        for key in 0..TEXTS as u64 {
            assert_eq!(
                text.text_slot(key, || panic!("a hit must not rasterize")),
                Some(key as usize)
            );
        }
        assert_eq!(text.text_pages() as usize, TEXTS.div_ceil(TEXT_SLOT_COUNT));
    }

    #[test]
    fn rect_uv_scales_with_texture_resolution() {
        let texture = TextureRef {
            rect: AtlasRect {
                x: 100.0,
                y: 200.0,
                width: 128.0,
                height: 128.0,
            },
            logical: [64.0, 64.0],
        };
        assert_eq!(
            texture.rect_uv([8.0, 4.0, 8.0, 8.0]),
            [116.0, 208.0, 132.0, 224.0]
        );
    }

    #[test]
    fn text_slots_reuse_hits_and_evict_least_recently_used() {
        let mut text = DynamicCells::new(MIN_DYNAMIC_ATLAS_WIDTH).unwrap();
        let first = text.text_slot(1, || canvas(1)).unwrap();
        assert_eq!(
            text.text_slot(1, || panic!("a hit must not rasterize")),
            Some(first)
        );
        assert_eq!(text.revision(), 1);
        text.begin_frame();
        let rest: Vec<u64> = (2..=TEXT_SLOT_COUNT as u64).collect();
        settle(&mut text, &rest, 2);
        // Key 1 was touched first and is now the oldest; next frame a new key takes its slot.
        text.begin_frame();
        let replaced = text.text_slot(1_000, || canvas(9)).unwrap();
        assert_eq!(replaced, first);
        assert_eq!(
            pixels(&text)[(MIN_DYNAMIC_ATLAS_WIDTH * MAP_STRIP_HEIGHT * 4) as usize],
            9
        );
        assert!(text.text_slot(2_000, || vec![0; 3]).is_none());
    }

    /// More distinct texts than a page in one frame grow the strip instead of repainting
    /// rects already handed out; the page cap only bounds memory.
    #[test]
    fn a_full_frame_grows_a_page_instead_of_evicting_its_own_slots() {
        let mut text = DynamicCells::new(MIN_DYNAMIC_ATLAS_WIDTH).unwrap();
        let page: Vec<u64> = (0..TEXT_SLOT_COUNT as u64).collect();
        let slots = settle(&mut text, &page, 1);
        assert_eq!(slots, (0..TEXT_SLOT_COUNT).collect::<Vec<_>>());
        assert_eq!(text.text_pages(), 1);
        text.begin_frame();
        assert_eq!(settle(&mut text, &page, 1), slots, "hits only");
        let grown = text.text_slot(1_000, || canvas(2)).unwrap();
        assert_eq!(grown, TEXT_SLOT_COUNT);
        assert_eq!(text.text_pages(), 2);
        for key in 0..TEXT_SLOT_COUNT as u64 {
            assert_eq!(
                text.text_slot(key, || panic!("a hit must not rasterize")),
                Some(key as usize)
            );
        }
        let total = MAX_TEXT_PAGES * TEXT_SLOT_COUNT;
        let mut all = vec![1_000];
        all.extend(&page);
        all.extend(2_000..2_000 + (total - TEXT_SLOT_COUNT - 1) as u64);
        text.begin_frame();
        settle(&mut text, &all, 3);
        assert_eq!(text.text_pages() as usize, MAX_TEXT_PAGES);
        text.begin_frame();
        settle(&mut text, &all, 3);
        assert!(text.text_slot(9_999, || canvas(4)).is_none());
        // At the cap the first miss can immediately replace the oldest key, 1000.
        text.begin_frame();
        assert_eq!(text.text_slot(9_999, || canvas(4)), Some(TEXT_SLOT_COUNT));
        for key in &all[1..] {
            assert!(
                text.text_slot(*key, || panic!("live text evicted"))
                    .is_some()
            );
        }
        assert!(
            text.text_slot(1_000, || panic!("all slots in use"))
                .is_none()
        );
        assert_eq!(text.text_pages() as usize, MAX_TEXT_PAGES);
    }

    #[test]
    fn an_animated_map_repaints_in_place_every_frame_at_the_page_cap() {
        let mut cells = DynamicCells::new(MIN_DYNAMIC_ATLAS_WIDTH).unwrap();
        cells.set_height_limit(cells.reserved_height()).unwrap();
        let slots = cells.maps.page_slots();
        let canvas = |value| vec![value; (MAP_CELL[0] * MAP_CELL[1] * 4) as usize];
        for key in 0..slots {
            assert_eq!(cells.map_slot(key as u64, || canvas(0)), Some(key));
        }
        for frame in 1..=4 {
            cells.begin_frame();
            for key in 1..slots {
                assert_eq!(
                    cells.map_slot(key as u64, || panic!("unchanged map evicted")),
                    Some(key)
                );
            }
            let key = slots as u64 + u64::from(frame);
            assert_eq!(
                cells.map_slot(key, || canvas(frame)),
                Some(0),
                "frame {frame}"
            );
            assert_eq!(cells.canvases()[0].rgba8[0], frame);
        }
    }

    #[test]
    fn map_growth_respects_reserved_static_rows_without_moving_existing_cells() {
        let mut cells = DynamicCells::new(MIN_DYNAMIC_ATLAS_WIDTH).unwrap();
        let initial_height = cells.layout.height;
        let reserved_height = dynamic_height(MAX_TEXT_PAGES as u32);
        cells.set_height_limit(reserved_height).unwrap();
        let page_slots = u64::from(MAP_COLUMNS * MAP_ROWS);
        let canvas = || vec![7; (MAP_CELL[0] * MAP_CELL[1] * 4) as usize];
        for key in 0..page_slots {
            assert!(cells.map_slot(key, canvas).is_some());
        }
        cells.begin_frame();
        for key in 0..page_slots {
            assert!(cells.map_slot(key, || panic!("retained map")).is_some());
        }
        let layout = cells.layout.clone();
        assert!(cells.map_slot(page_slots, canvas).is_none());
        assert_eq!(cells.layout, layout);
        cells
            .set_height_limit(reserved_height + MAP_STRIP_HEIGHT)
            .unwrap();
        assert!(cells.map_slot(page_slots, canvas).is_some());
        assert_eq!(cells.layout.text, layout.text);
        assert_eq!(cells.layout.maps[0], layout.maps[0]);
        assert!(cells.set_height_limit(reserved_height).is_none());
        assert!(cells.set_height_limit(initial_height).is_none());
    }

    #[test]
    fn map_growth_preserves_capacity_for_every_admitted_text_page() {
        let mut cells = DynamicCells::new(MIN_DYNAMIC_ATLAS_WIDTH).unwrap();
        cells.set_height_limit(MAX_ATLAS_SIDE - 4096).unwrap();
        for _ in 0..224usize.div_ceil(MAX_NEW_CELLS_PER_FRAME) {
            for key in 0..224 {
                cells.map_slot(key, || vec![7; (MAP_CELL[0] * MAP_CELL[1] * 4) as usize]);
            }
            cells.begin_frame();
        }
        let count = MAX_TEXT_PAGES * TEXT_SLOT_COUNT;
        for _ in 0..count.div_ceil(MAX_NEW_CELLS_PER_FRAME) {
            for key in 0..count as u64 {
                cells.text_slot(key, || canvas(23));
            }
            cells.begin_frame();
        }
        for key in 0..count as u64 {
            assert!(
                cells.text_slot(key, || panic!("cached text")).is_some(),
                "text {key} must fit after leaving the map wall"
            );
        }
    }

    #[test]
    fn map_cells_lead_the_text_pages_and_share_the_revision() {
        let mut cells = DynamicCells::new(MIN_DYNAMIC_ATLAS_WIDTH).unwrap();
        let before = cells.revision();
        let slot = cells
            .map_slot(7, || vec![5; (MAP_CELL[0] * MAP_CELL[1] * 4) as usize])
            .unwrap();
        assert_eq!(slot, 0);
        assert_ne!(cells.revision(), before);
        // The map strip opens the upload block so growing text pages never move it.
        assert_eq!(pixels(&cells)[0], 5);
        assert_eq!(
            pixels(&cells).len(),
            (MIN_DYNAMIC_ATLAS_WIDTH * dynamic_height(1) * 4) as usize
        );
    }

    #[test]
    fn appended_textures_extend_the_static_rows_and_shift_the_strips() {
        let bytes =
            assets::encode_block_entity_catalog(b"{}", 8, 2, &[0u8; 8 * 2 * 4], &[]).unwrap();
        let mut atlas = BlockEntityAtlas::from_assets(
            &assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap(),
        );
        let texture = StaticTexture {
            name: "mob/test".into(),
            width: 4,
            height: 3,
            rgba8: Arc::from(vec![9u8; 4 * 3 * 4]),
        };
        atlas.append_textures(&[texture.clone(), texture]);
        let rect = atlas.texture("mob/test", [4.0, 3.0]).unwrap().rect;
        assert_eq!((rect.x, rect.y), (0.0, 2.0));
        assert_eq!(atlas.static_height(), 5);
        assert_eq!(atlas.size()[1], 5 + dynamic_height(1));
        assert_eq!(atlas.texel("mob/test", 1, 1), Some([9, 9, 9, 9]));
        assert_eq!(atlas.map_cell(0).unwrap().y, 5.0);
        assert_eq!(atlas.text_cell(0).unwrap().y, (5 + MAP_STRIP_HEIGHT) as f32);
        assert!(atlas.text_cell(TEXT_SLOT_COUNT).is_none());
        atlas.set_text_pages(2);
        assert_eq!(atlas.size()[1], 5 + dynamic_height(2));
        assert_eq!(atlas.text_cell(0).unwrap().y, (5 + MAP_STRIP_HEIGHT) as f32);
        assert!(atlas.text_cell(TEXT_SLOT_COUNT).is_some());
    }
}
