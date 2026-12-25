//! Bedrock `font/glyph_XX.png` sheets: a 16x16 grid of cells per high byte. Each cell is
//! trimmed to its opaque box and packed into atlas pages. Cells are whole pixels, so the
//! remainder of an uneven sheet's right and bottom edges is unused. Private-use sheets
//! (E0-F8) draw at one GUI px per texel; every other sheet is normalised so a cell is 8 GUI
//! px wide. Cells are centred vertically on the text line.

use std::{cmp::Reverse, collections::HashMap, sync::Arc};

use crate::GlyphMetrics;

pub const SHEET_GRID: u32 = 16;
/// Font atlas texels per GUI pixel; glyph metrics are in atlas texels, like the base font's.
const DESIGN_PIXEL_TEXELS: u32 = 2;
/// Width in texels of a normalised (non-private-use) cell: 8 GUI px.
const NORMALISED_CELL: u32 = 8 * DESIGN_PIXEL_TEXELS;
/// Texels from the line's baseline up to the top of the text line, and the line's height.
const ASCENT: i64 = 14;
const LINE: i64 = 16;
const GUTTER: u32 = 1;
/// Side limits of a page packed for on-demand upload, which is trimmed to its used rows.
const MIN_FACE_PAGE_SIDE: u32 = 256;
const MAX_FACE_PAGE_SIDE: u32 = crate::texture::policy::MAX_TEXTURE_SIDE;
const PRIVATE_USE_SHEETS: std::ops::RangeInclusive<u8> = 0xe0..=0xf8;

/// One decoded sheet in straight-alpha RGBA8.
#[derive(Debug)]
pub struct GlyphSheet {
    pub high_byte: u8,
    pub width: u32,
    pub height: u32,
    pub rgba8: Box<[u8]>,
}

/// One cell cropped to its opaque box, with the metrics it draws with; `size` is `[0, 0]`
/// for a blank cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellGlyph {
    /// The font declares this character even when its raster is empty.
    pub authored: bool,
    pub codepoint: char,
    pub size: [u32; 2],
    /// Shared by every face that draws this raster.
    pub rgba8: Arc<[u8]>,
    pub bearing: [i16; 2],
    pub advance_64: i16,
    /// Drawn size in 1/64 unscaled px.
    pub draw_size_64: [u32; 2],
}

/// A packed glyph plus the size it is drawn at, in 1/64 unscaled px.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SheetGlyph {
    pub metrics: GlyphMetrics,
    pub draw_size_64: [u32; 2],
}

#[derive(Debug, Default)]
pub struct GlyphAtlas {
    pub pages: Vec<Box<[u8]>>,
    pub glyphs: Vec<SheetGlyph>,
}

/// 1/64 atlas texels drawn per sheet texel for a sheet whose cells are `cell_width` texels wide.
pub fn texel_size_64(high_byte: u8, cell_width: u32) -> u32 {
    if PRIVATE_USE_SHEETS.contains(&high_byte) {
        DESIGN_PIXEL_TEXELS * 64
    } else {
        NORMALISED_CELL * 64 / cell_width
    }
}

fn valid(sheet: &GlyphSheet) -> bool {
    let bytes = (sheet.width as usize)
        .checked_mul(sheet.height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    sheet.width >= SHEET_GRID
        && sheet.height >= SHEET_GRID
        && sheet.width / SHEET_GRID <= 512
        && bytes == Some(sheet.rgba8.len())
}

/// Every cell of `sheet` cropped to its opaque box; empty for a malformed sheet.
pub fn extract_cells(sheet: &GlyphSheet) -> Vec<CellGlyph> {
    if !valid(sheet) {
        return Vec::new();
    }
    let (cell_w, cell_h) = (sheet.width / SHEET_GRID, sheet.height / SHEET_GRID);
    let texel_64 = i64::from(texel_size_64(sheet.high_byte, cell_w));
    let bearing_x =
        i16::from(PRIVATE_USE_SHEETS.contains(&sheet.high_byte)) * DESIGN_PIXEL_TEXELS as i16;
    let pixel = |x: u32, y: u32| ((y * sheet.width + x) * 4) as usize;
    let mut cells = Vec::new();
    for index in 0..SHEET_GRID * SHEET_GRID {
        let Some(codepoint) = char::from_u32(u32::from(sheet.high_byte) << 8 | index) else {
            continue;
        };
        let (origin_x, origin_y) = (index % SHEET_GRID * cell_w, index / SHEET_GRID * cell_h);
        let (mut left, mut right, mut top, mut bottom) = (cell_w, 0, cell_h, 0);
        for y in 0..cell_h {
            for x in 0..cell_w {
                if sheet.rgba8[pixel(origin_x + x, origin_y + y) + 3] != 0 {
                    left = left.min(x);
                    right = right.max(x + 1);
                    top = top.min(y);
                    bottom = bottom.max(y + 1);
                }
            }
        }
        if right == 0 {
            cells.push(CellGlyph {
                authored: false,
                codepoint,
                size: [0, 0],
                rgba8: Arc::default(),
                bearing: [0, 0],
                advance_64: 0,
                draw_size_64: [0, 0],
            });
            continue;
        }
        let (width, height) = (right - left, bottom - top);
        let mut rgba8 = Vec::with_capacity((width * height * 4) as usize);
        for y in top..bottom {
            let start = pixel(origin_x + left, origin_y + y);
            rgba8.extend_from_slice(&sheet.rgba8[start..start + (width * 4) as usize]);
        }
        // Cell centre on the text line's centre, then down to the cropped top row.
        let offset_64 = (LINE * 64 - i64::from(cell_h) * texel_64) / 2 + i64::from(top) * texel_64;
        let bearing_y = ((-ASCENT * 64 + offset_64 + 32).div_euclid(64)) as i16;
        cells.push(CellGlyph {
            authored: false,
            codepoint,
            size: [width, height],
            rgba8: rgba8.into(),
            bearing: [bearing_x, bearing_y],
            advance_64: (i64::from(width) * texel_64 + i64::from(DESIGN_PIXEL_TEXELS) * 64)
                .min(i64::from(i16::MAX)) as i16,
            draw_size_64: [
                (i64::from(width) * texel_64) as u32,
                (i64::from(height) * texel_64) as u32,
            ],
        });
    }
    cells
}

/// One packed page, trimmed to its used rows.
#[derive(Debug)]
pub struct FacePage {
    pub dimensions: [u32; 2],
    pub rgba8: Arc<[u8]>,
}

/// Several faces packed together, so a raster they share is stored once.
#[derive(Debug, Default)]
pub struct FaceAtlas {
    pub pages: Vec<FacePage>,
    /// Each face's glyphs, in the order the faces were given.
    pub faces: Vec<Vec<SheetGlyph>>,
    /// Cells left out because no page had room for them.
    pub dropped: usize,
}

/// Packs `cells` into bounded square pages, reusing identical rasters with independent metrics.
/// Private-use cells take priority; cells that do not fit are dropped.
pub fn pack_cells(cells: &[CellGlyph], first_page: u16, side: u32, max_pages: usize) -> GlyphAtlas {
    let packing = Packing::new(&[cells]);
    let placed = packing.place(side, max_pages, false);
    let mut pages: Vec<Box<[u8]>> = placed
        .rows
        .iter()
        .map(|_| vec![0; (side * side * 4) as usize].into())
        .collect();
    let mut targets: Vec<&mut [u8]> = pages.iter_mut().map(|page| &mut page[..]).collect();
    packing.draw(&placed, side, &mut targets);
    GlyphAtlas {
        pages,
        glyphs: packing.glyphs(0, cells, &placed, first_page),
    }
}

/// Packs every face together at the smallest page side that holds them all, and counts glyph
/// pages from zero. Faces too big for one demand atlas are shared evenly over `max_pages`, so a
/// frame can fill every page's atlas. A cell larger than a demand atlas is dropped.
pub fn pack_faces(faces: &[&[CellGlyph]], max_pages: usize) -> FaceAtlas {
    let packing = Packing::new(faces);
    let mut side = MIN_FACE_PAGE_SIDE;
    let mut page_count = max_pages.min(1);
    let placed = loop {
        let placed = packing.place(side, page_count, true);
        if side >= MAX_FACE_PAGE_SIDE || packing.holds_all(&placed) {
            break placed;
        }
        if side == crate::FONT_FALLBACK_ATLAS_SIDE && page_count < max_pages {
            page_count = max_pages;
        } else {
            side *= 2;
        }
    };
    let mut pages: Vec<FacePage> = placed
        .rows
        .iter()
        .map(|&rows| FacePage {
            dimensions: [side, rows],
            rgba8: std::iter::repeat_n(0, (side * rows * 4) as usize).collect(),
        })
        .collect();
    let mut targets: Vec<&mut [u8]> = pages
        .iter_mut()
        .map(|page| Arc::get_mut(&mut page.rgba8).expect("a new page has one owner"))
        .collect();
    packing.draw(&placed, side, &mut targets);
    let glyphs: Vec<_> = faces
        .iter()
        .enumerate()
        .map(|(face, cells)| packing.glyphs(face, cells, &placed, 0))
        .collect();
    let cells = faces.iter().map(|cells| cells.len()).sum::<usize>();
    FaceAtlas {
        pages,
        dropped: cells - glyphs.iter().map(Vec::len).sum::<usize>(),
        faces: glyphs,
    }
}

/// The distinct rasters of some faces, in the order they are packed.
struct Packing<'a> {
    rasters: Vec<&'a CellGlyph>,
    order: Vec<usize>,
    /// Each face's cells as indices into `rasters`; `None` for a blank cell.
    faces: Vec<Vec<Option<usize>>>,
}

/// Where each raster landed, and the used rows of each page.
struct Placed {
    slots: Vec<Option<(usize, [u32; 2])>>,
    rows: Vec<u32>,
}

/// One page being filled with rows from the top.
#[derive(Default)]
struct PageRows {
    /// Where the next raster of the open row goes.
    next: [u32; 2],
    row_height: u32,
    /// Rows used so far.
    used: u32,
    /// Texels its rasters cover, gutters included.
    texels: u32,
}

impl PageRows {
    /// Where a raster fits on the open row or, past its end, on a new one.
    fn fit(&self, [width, height]: [u32; 2], side: u32) -> Option<[u32; 2]> {
        let [x, y] = self.next;
        let origin = if x + width > side {
            [0, y + self.row_height]
        } else {
            [x, y]
        };
        (origin[1] + height <= side).then_some(origin)
    }

    /// Takes the space `fit` found.
    fn take(&mut self, origin: [u32; 2], [width, height]: [u32; 2]) {
        if origin[1] != self.next[1] {
            self.row_height = 0;
        }
        self.next = [origin[0] + width, origin[1]];
        self.row_height = self.row_height.max(height);
        self.used = self.used.max(origin[1] + height);
        self.texels += width * height;
    }
}

/// Private-use cells first, then the tallest, so rows waste little height.
fn packing_order(cell: &CellGlyph) -> (bool, Reverse<u32>, Reverse<u32>, char) {
    (
        !is_private_use_glyph(cell.codepoint),
        Reverse(cell.size[1]),
        Reverse(cell.size[0]),
        cell.codepoint,
    )
}

/// Whether the GPU atlas that glyph pages fill on demand could hold this raster.
fn fits_demand_atlas(cell: &CellGlyph) -> bool {
    cell.size
        .iter()
        .all(|size| size + GUTTER * 2 <= crate::FONT_FALLBACK_ATLAS_SIDE)
}

impl<'a> Packing<'a> {
    fn new(faces: &[&'a [CellGlyph]]) -> Self {
        let mut rasters: Vec<&'a CellGlyph> = Vec::new();
        // Faces cut from one decoded sheet share storage, so most repeats skip the byte hash.
        let mut shared: HashMap<(*const u8, [u32; 2]), usize> = HashMap::new();
        let mut equal: HashMap<([u32; 2], &'a [u8]), usize> = HashMap::new();
        let mut index_of = |cell: &'a CellGlyph| {
            if cell.size.contains(&0) {
                return None;
            }
            let index = *shared
                .entry((cell.rgba8.as_ptr(), cell.size))
                .or_insert_with(|| {
                    *equal
                        .entry((cell.size, &cell.rgba8[..]))
                        .or_insert_with(|| {
                            rasters.push(cell);
                            rasters.len() - 1
                        })
                });
            if packing_order(cell) < packing_order(rasters[index]) {
                rasters[index] = cell;
            }
            Some(index)
        };
        let faces = faces
            .iter()
            .map(|cells| cells.iter().map(&mut index_of).collect())
            .collect();
        let mut order: Vec<usize> = (0..rasters.len()).collect();
        order.sort_by_key(|&index| packing_order(rasters[index]));
        Self {
            rasters,
            order,
            faces,
        }
    }

    /// Fills rows left to right on pages of `side`, skipping rasters that do not fit. `spread`
    /// puts each raster on the emptiest page; otherwise a page opens once the last one is full.
    fn place(&self, side: u32, max_pages: usize, spread: bool) -> Placed {
        let mut slots = vec![None; self.rasters.len()];
        let mut pages: Vec<PageRows> = Vec::new();
        for &index in &self.order {
            let raster = self.rasters[index];
            let size = raster.size.map(|size| size + GUTTER * 2);
            if size.iter().any(|&size| size > side) || !fits_demand_atlas(raster) {
                continue;
            }
            let can_open = pages.len() < max_pages;
            let candidates = match (spread, can_open) {
                (true, true) => pages.len()..pages.len(),
                (true, false) => 0..pages.len(),
                (false, _) => pages.len().saturating_sub(1)..pages.len(),
            };
            let room = candidates
                .filter_map(|page| Some((page, pages[page].fit(size, side)?)))
                .min_by_key(|&(page, _)| pages[page].texels);
            let (page, origin) = match room {
                Some(room) => room,
                None if can_open => {
                    pages.push(PageRows::default());
                    (pages.len() - 1, [0, 0])
                }
                None => continue,
            };
            pages[page].take(origin, size);
            slots[index] = Some((page, origin));
        }
        Placed {
            slots,
            rows: pages.iter().map(|page| page.used).collect(),
        }
    }

    /// Whether no raster a demand atlas could draw is missing.
    fn holds_all(&self, placed: &Placed) -> bool {
        placed
            .slots
            .iter()
            .zip(&self.rasters)
            .all(|(slot, raster)| slot.is_some() || !fits_demand_atlas(raster))
    }

    /// Copies each placed raster with its edge texels repeated into the gutter.
    fn draw(&self, placed: &Placed, side: u32, pages: &mut [&mut [u8]]) {
        let gutter = GUTTER as usize;
        for (slot, cell) in placed.slots.iter().zip(&self.rasters) {
            let Some((page, origin)) = slot else {
                continue;
            };
            let [width, height] = cell.size.map(|size| size as usize);
            for y in 0..height + gutter * 2 {
                let from = y.saturating_sub(gutter).min(height - 1) * width * 4;
                let row = &cell.rgba8[from..from + width * 4];
                let to = ((origin[1] as usize + y) * side as usize + origin[0] as usize) * 4;
                let target = &mut pages[*page][to..to + (width + gutter * 2) * 4];
                let (left, rest) = target.split_at_mut(gutter * 4);
                let (middle, right) = rest.split_at_mut(width * 4);
                middle.copy_from_slice(row);
                let texels = row.as_chunks::<4>().0;
                left.as_chunks_mut::<4>().0.fill(texels[0]);
                right.as_chunks_mut::<4>().0.fill(texels[width - 1]);
            }
        }
    }

    /// The drawable and blank glyphs of one face, private-use first and then by code point.
    fn glyphs(
        &self,
        face: usize,
        cells: &[CellGlyph],
        placed: &Placed,
        first_page: u16,
    ) -> Vec<SheetGlyph> {
        let mut glyphs: Vec<_> = cells
            .iter()
            .zip(&self.faces[face])
            .filter_map(|(cell, raster)| {
                let (page, uv) = match raster {
                    None => (0, [0; 4]),
                    Some(index) => {
                        let (page, origin) = placed.slots[*index]?;
                        let [left, top] = origin.map(|edge| edge + GUTTER);
                        let [width, height] = cell.size;
                        let uv = [left, top, left + width, top + height];
                        (page as u16, uv.map(|edge| edge as u16))
                    }
                };
                Some(SheetGlyph {
                    metrics: GlyphMetrics {
                        codepoint: cell.codepoint,
                        page: first_page + page,
                        uv,
                        bearing: cell.bearing,
                        advance_64: cell.advance_64,
                    },
                    draw_size_64: cell.draw_size_64,
                })
            })
            .collect();
        glyphs.sort_by_key(|glyph| {
            (
                !is_private_use_glyph(glyph.metrics.codepoint),
                glyph.metrics.codepoint,
            )
        });
        glyphs
    }
}

/// Reports whether a bitmap glyph uses a private-use page with intrinsic colors.
pub fn is_private_use_glyph(codepoint: char) -> bool {
    u8::try_from(codepoint as u32 >> 8)
        .is_ok_and(|high_byte| PRIVATE_USE_SHEETS.contains(&high_byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sheet of `cell`-px cells with each `(index, [left, right), [top, bottom))` filled solid.
    fn sheet(high_byte: u8, cell: u32, filled: &[(u32, [u32; 2], [u32; 2])]) -> GlyphSheet {
        let side = cell * SHEET_GRID;
        let mut rgba8 = vec![0u8; (side * side * 4) as usize];
        for &(index, [left, right], [top, bottom]) in filled {
            let (cell_x, cell_y) = (index % SHEET_GRID, index / SHEET_GRID);
            for y in top..bottom {
                for x in left..right {
                    let at = (((cell_y * cell + y) * side + cell_x * cell + x) * 4) as usize;
                    rgba8[at..at + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        GlyphSheet {
            high_byte,
            width: side,
            height: side,
            rgba8: rgba8.into(),
        }
    }

    fn cell(cells: &[CellGlyph], c: char) -> &CellGlyph {
        cells.iter().find(|cell| cell.codepoint == c).unwrap()
    }

    #[test]
    fn cells_crop_to_their_opaque_box() {
        let cells = extract_cells(&sheet(
            0xe0,
            16,
            &[(0, [2, 10], [3, 12]), (17, [0, 16], [0, 16])],
        ));
        assert_eq!(cells.len(), 256);
        assert_eq!(cell(&cells, '\u{e000}').size, [8, 9]);
        assert_eq!(cell(&cells, '\u{e011}').size, [16, 16]);
        assert_eq!(cell(&cells, '\u{e005}').size, [0, 0]);
    }

    #[test]
    fn private_use_cells_draw_one_gui_px_per_texel_centred_on_the_line() {
        let cells = extract_cells(&sheet(
            0xe1,
            8,
            &[(3, [0, 8], [0, 8]), (0xff, [2, 4], [3, 4])],
        ));
        let full = cell(&cells, '\u{e103}');
        assert_eq!(full.draw_size_64, [16 * 64, 16 * 64]);
        assert_eq!(full.advance_64, 18 * 64);
        assert_eq!(full.bearing, [2, -14]);
        let narrow = cell(&cells, '\u{e1ff}');
        assert_eq!(narrow.draw_size_64, [4 * 64, 2 * 64]);
        assert_eq!(narrow.advance_64, 6 * 64);
        // Row 3 of an 8 px cell drawn 2 texels per px sits 6 texels below the line top.
        assert_eq!(narrow.bearing[1], -14 + 6);
        assert_eq!(cell(&cells, '\u{e100}').advance_64, 0);
    }

    #[test]
    fn tall_cells_centre_their_content_on_the_line() {
        // A 64 px cell whose art is rows 28..35 lands on the 8 px line's centre.
        let cells = extract_cells(&sheet(0xe0, 64, &[(1, [0, 33], [28, 35])]));
        let glyph = cell(&cells, '\u{e001}');
        assert_eq!(glyph.size, [33, 7]);
        assert_eq!(glyph.draw_size_64, [66 * 64, 14 * 64]);
        assert_eq!(glyph.bearing[1], -14 + (16 - 128) / 2 + 56);
    }

    #[test]
    fn other_sheets_normalise_cells_to_eight_px() {
        let cells = extract_cells(&sheet(0x4e, 16, &[(1, [0, 16], [0, 16])]));
        let glyph = cell(&cells, '\u{4e01}');
        assert_eq!(glyph.draw_size_64, [16 * 64, 16 * 64]);
        assert_eq!(glyph.advance_64, 18 * 64);
    }

    #[test]
    fn packing_places_cropped_cells_and_orders_private_use_first() {
        let mut cells = extract_cells(&sheet(0x00, 16, &[(1, [0, 16], [0, 16])]));
        cells.extend(extract_cells(&sheet(0xe0, 16, &[(1, [0, 16], [0, 16])])));
        let atlas = pack_cells(&cells, 7, 256, 1);
        assert_eq!(atlas.glyphs[0].metrics.codepoint, '\u{e000}');
        let glyph = atlas
            .glyphs
            .iter()
            .find(|g| g.metrics.codepoint == '\u{e001}')
            .unwrap();
        assert_eq!(glyph.metrics.page, 7);
        assert_eq!(glyph.metrics.uv[2] - glyph.metrics.uv[0], 16);
        assert_eq!(atlas.pages.len(), 1);
    }

    fn raster(codepoint: char, size: [u32; 2], color: u8) -> CellGlyph {
        CellGlyph {
            authored: false,
            codepoint,
            size,
            rgba8: [color, 40, 80, 255]
                .repeat((size[0] * size[1]) as usize)
                .into(),
            bearing: [2, -14],
            advance_64: 10 * 64,
            draw_size_64: size.map(|value| value * 64),
        }
    }

    #[test]
    fn identical_rasters_share_space_with_independent_glyph_metrics() {
        let first = raster('\u{e001}', [4, 4], 120);
        let mut second = first.clone();
        second.codepoint = '\u{e002}';
        second.bearing = [-2, -9];
        second.advance_64 = 13 * 64;
        second.draw_size_64 = [8 * 64, 9 * 64];
        let mut ordinary = first.clone();
        ordinary.codepoint = 'A';
        let cells = [ordinary, first, second];
        let atlas = pack_cells(&cells, 3, 6, 1);
        assert_eq!(atlas.pages.len(), 1);
        assert_eq!(atlas.glyphs.len(), cells.len());
        assert_eq!(atlas.glyphs.last().unwrap().metrics.codepoint, 'A');
        for cell in &cells {
            let glyph = atlas
                .glyphs
                .iter()
                .find(|glyph| glyph.metrics.codepoint == cell.codepoint)
                .unwrap();
            assert_eq!(glyph.metrics.bearing, cell.bearing);
            assert_eq!(glyph.metrics.advance_64, cell.advance_64);
            assert_eq!(glyph.draw_size_64, cell.draw_size_64);
            assert_eq!(glyph.metrics.uv, atlas.glyphs[0].metrics.uv);
        }
    }

    #[test]
    fn distinct_colors_and_raster_dimensions_keep_separate_allocations() {
        let cells = [
            raster('\u{e001}', [4, 4], 120),
            raster('\u{e002}', [4, 4], 180),
            raster('\u{e003}', [2, 8], 120),
        ];
        let atlas = pack_cells(&cells, 0, 16, 1);
        assert_eq!(atlas.glyphs.len(), cells.len());
        for (index, cell) in cells.iter().enumerate() {
            let glyph = &atlas.glyphs[index];
            let [left, top, right, bottom] = glyph.metrics.uv;
            assert_eq!(
                [u32::from(right - left), u32::from(bottom - top)],
                cell.size
            );
            let pixel = ((u32::from(top) * 16 + u32::from(left)) * 4) as usize;
            assert_eq!(
                &atlas.pages[glyph.metrics.page as usize][pixel..pixel + 4],
                &cell.rgba8[..4]
            );
        }
        assert_ne!(atlas.glyphs[0].metrics.uv, atlas.glyphs[1].metrics.uv);
        assert_ne!(atlas.glyphs[0].metrics.uv, atlas.glyphs[2].metrics.uv);
    }

    #[test]
    fn packing_groups_tall_cells_before_short_cells() {
        let cells = [
            raster('\u{e001}', [6, 2], 120),
            raster('\u{e002}', [6, 10], 180),
            raster('\u{e003}', [6, 10], 240),
        ];
        let atlas = pack_cells(&cells, 0, 16, 1);
        assert_eq!(atlas.pages.len(), 1);
        assert_eq!(atlas.glyphs.len(), cells.len());
    }

    #[test]
    fn repeated_large_rasters_leave_room_for_a_later_small_icon() {
        let mut cells: Vec<_> = (0..4)
            .map(|index| raster(char::from_u32(0xe100 + index).unwrap(), [6, 6], 120))
            .collect();
        let icon = raster('\u{e200}', [2, 2], 180);
        cells.push(icon.clone());
        let atlas = pack_cells(&cells, 0, 16, 1);
        assert_eq!(atlas.pages.len(), 1);
        assert_eq!(atlas.glyphs.len(), cells.len());
        let glyph = atlas.glyphs.last().unwrap();
        assert_eq!(glyph.metrics.codepoint, icon.codepoint);
        assert_eq!(glyph.draw_size_64, icon.draw_size_64);
        let [left, top, right, bottom] = glyph.metrics.uv;
        assert_eq!([right - left, bottom - top], [2, 2]);
        let pixel = ((u32::from(top) * 16 + u32::from(left)) * 4) as usize;
        assert_eq!(&atlas.pages[0][pixel..pixel + 4], &icon.rgba8[..4]);
    }

    #[test]
    fn oversized_cells_are_dropped_and_page_overflow_is_capped() {
        let huge = extract_cells(&sheet(0xe0, 64, &[(0, [0, 64], [0, 64])]));
        let none = pack_cells(&huge, 0, 32, 1);
        assert!(
            none.glyphs
                .iter()
                .all(|g| g.metrics.codepoint != '\u{e000}')
        );
        let full: Vec<_> = (0..256).map(|i| (i, [0, 16], [0, 16])).collect();
        let many: Vec<CellGlyph> = (0xe0..0xf0)
            .flat_map(|b| extract_cells(&sheet(b, 16, &full)))
            .map(|mut cell| {
                let scalar = (cell.codepoint as u32).to_le_bytes();
                Arc::make_mut(&mut cell.rgba8)[..2].copy_from_slice(&scalar[..2]);
                cell
            })
            .collect();
        let capped = pack_cells(&many, 0, 256, 2);
        assert_eq!(capped.pages.len(), 2);
        assert!(capped.glyphs.len() < many.len());
    }

    /// A raster whose first texels name it, so no two are deduplicated.
    fn numbered(index: u32, side: u32) -> CellGlyph {
        let mut cell = raster(char::from_u32(0xe000 + index).unwrap(), [side; 2], 40);
        Arc::make_mut(&mut cell.rgba8)[..4].copy_from_slice(&index.to_le_bytes());
        cell
    }

    /// The first texel a glyph draws.
    fn first_texel(atlas: &FaceAtlas, glyph: &SheetGlyph) -> [u8; 4] {
        let page = &atlas.pages[usize::from(glyph.metrics.page)];
        let [left, top, ..] = glyph.metrics.uv.map(usize::from);
        let at = (top * page.dimensions[0] as usize + left) * 4;
        page.rgba8[at..at + 4].try_into().unwrap()
    }

    /// A full sheet of the largest cells keeps every glyph.
    #[test]
    fn a_sheet_of_256_distinct_256_pixel_cells_keeps_them_all() {
        let cells: Vec<_> = (0..256).map(|index| numbered(index, 256)).collect();
        let atlas = pack_faces(&[&cells], 2);
        assert_eq!(atlas.dropped, 0);
        assert_eq!(atlas.faces[0].len(), 256);
        assert_eq!(atlas.pages.len(), 2);
        for (index, glyph) in (0u32..).zip(&atlas.faces[0]) {
            assert_eq!(glyph.metrics.codepoint, cells[index as usize].codepoint);
            assert_eq!(first_texel(&atlas, glyph), index.to_le_bytes());
        }
    }

    /// Glyphs one atlas cannot hold together use the second page before the pages grow.
    #[test]
    fn faces_past_one_atlas_use_both_pages() {
        let cells: Vec<_> = (0..10).map(|index| numbered(index, 256)).collect();
        let atlas = pack_faces(&[&cells], 2);
        let dimensions: Vec<_> = atlas.pages.iter().map(|page| page.dimensions).collect();
        assert_eq!(dimensions, [[1024, 2 * 258]; 2]);
        assert_eq!(atlas.dropped, 0);
    }

    /// Packs too big for two atlas-sized pages still give each page's atlas half the icons.
    #[test]
    fn medium_packs_share_their_glyphs_between_both_pages() {
        for count in [19u32, 20, 49] {
            let cells: Vec<_> = (0..count).map(|index| numbered(index, 256)).collect();
            let atlas = pack_faces(&[&cells], 2);
            assert_eq!(atlas.dropped, 0);
            assert_eq!(atlas.pages.len(), 2);
            let mut glyphs = [0u32; 2];
            for (index, glyph) in (0u32..).zip(&atlas.faces[0]) {
                glyphs[usize::from(glyph.metrics.page)] += 1;
                assert_eq!(first_texel(&atlas, glyph), index.to_le_bytes());
            }
            assert_eq!(glyphs, [count.div_ceil(2), count / 2]);
        }
    }

    /// Nine 256-pixel cells fill one atlas, so they need no second page.
    #[test]
    fn faces_that_fit_one_atlas_use_one_page() {
        let cells: Vec<_> = (0..9).map(|index| numbered(index, 256)).collect();
        let atlas = pack_faces(&[&cells], 2);
        assert_eq!(atlas.pages.len(), 1);
        assert_eq!(atlas.pages[0].dimensions, [1024, 3 * 258]);
    }

    /// Faces share a page and one copy of equal rasters, whether or not they share storage.
    #[test]
    fn faces_share_one_page_and_one_copy_of_equal_rasters() {
        let default: Vec<_> = (0..4).map(|index| numbered(index, 16)).collect();
        let shared = default.clone();
        let mut copied = vec![default[2].clone(), numbered(9, 16)];
        copied[0].rgba8 = copied[0].rgba8.to_vec().into();
        copied[0].advance_64 += 64;
        let atlas = pack_faces(&[&default, &shared, &copied], 2);
        assert_eq!(atlas.dropped, 0);
        assert_eq!(atlas.pages.len(), 1);
        // Five distinct 16-texel cells with gutters fill one row of the smallest page.
        assert_eq!(atlas.pages[0].dimensions, [256, 18]);
        assert_eq!(atlas.faces[0], atlas.faces[1]);
        let glyph = atlas.faces[2][0];
        assert_eq!(glyph.metrics.uv, atlas.faces[0][2].metrics.uv);
        assert_eq!(glyph.metrics.advance_64, copied[0].advance_64);
    }

    /// Metrics do not depend on how faces are packed.
    #[test]
    fn packing_faces_together_keeps_each_cell_metrics() {
        let mut cells = extract_cells(&sheet(0xe0, 16, &[(1, [2, 9], [3, 12])]));
        cells.extend(extract_cells(&sheet(0x4e, 24, &[(5, [0, 24], [4, 20])])));
        let alone = pack_cells(&cells, 0, 256, 1);
        let together = pack_faces(&[&[numbered(77, 40)], &cells], 2);
        let metrics = |glyph: &SheetGlyph| {
            let [left, top, right, bottom] = glyph.metrics.uv;
            let size = [right - left, bottom - top];
            let SheetGlyph {
                metrics,
                draw_size_64,
            } = *glyph;
            let placed = [metrics.bearing[0], metrics.bearing[1], metrics.advance_64];
            (metrics.codepoint, placed, size, draw_size_64)
        };
        assert_eq!(
            alone.glyphs.iter().map(metrics).collect::<Vec<_>>(),
            together.faces[1].iter().map(metrics).collect::<Vec<_>>()
        );
    }

    #[test]
    fn faces_count_the_cells_no_page_can_hold() {
        let largest = crate::FONT_FALLBACK_ATLAS_SIDE - 2 * GUTTER;
        let cells = [
            raster('\u{e001}', [largest, 1], 1),
            raster('\u{e002}', [largest + 1, 1], 2),
            raster('\u{e003}', [0, 0], 3),
        ];
        let atlas = pack_faces(&[&cells], 2);
        assert_eq!(atlas.dropped, 1);
        assert_eq!(atlas.pages[0].dimensions, [largest + 2 * GUTTER, 3]);
        let drawn: Vec<_> = atlas.faces[0]
            .iter()
            .map(|glyph| glyph.metrics.codepoint)
            .collect();
        assert_eq!(drawn, ['\u{e001}', '\u{e003}']);
        assert_eq!(pack_faces(&[&cells], 0).dropped, 2);
    }

    /// Uneven sheets keep every cell on the truncated grid, reading rows at the full width.
    #[test]
    fn uneven_sheets_crop_whole_pixel_cells_and_ignore_the_remainder() {
        let color = |x: u32, y: u32| [x as u8, y as u8, ((x >> 8) | ((y >> 8) << 1)) as u8, 255];
        for (width, height, cell_h) in [(260, 260, 16), (260, 132, 8), (271, 143, 8)] {
            // Each cell is clear left of column 3 and above row 2; the remainder is opaque.
            let rgba8: Vec<u8> = (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let in_grid = x < 16 * SHEET_GRID && y < cell_h * SHEET_GRID;
                    if in_grid && (x % 16 < 3 || y % cell_h < 2) {
                        [0; 4]
                    } else {
                        color(x, y)
                    }
                })
                .collect();
            let cells = extract_cells(&GlyphSheet {
                high_byte: 0xe0,
                width,
                height,
                rgba8: rgba8.into(),
            });
            assert_eq!(cells.len(), 256);
            for (index, cell) in (0u32..).zip(&cells) {
                let (left, top) = (index % SHEET_GRID * 16 + 3, index / SHEET_GRID * cell_h + 2);
                assert_eq!(cell.size, [13, cell_h - 2]);
                let expected: Vec<u8> = (top..top + cell_h - 2)
                    .flat_map(|y| (left..left + 13).flat_map(move |x| color(x, y)))
                    .collect();
                assert_eq!(*cell.rgba8, *expected, "{width}x{height} cell {index}");
            }
        }
    }

    #[test]
    fn malformed_sheets_yield_no_cells() {
        let bad = GlyphSheet {
            high_byte: 0xe0,
            width: 15,
            height: 16,
            rgba8: vec![0; 15 * 16 * 4].into(),
        };
        let short = GlyphSheet {
            high_byte: 0xe0,
            width: 16,
            height: 16,
            rgba8: vec![0; 4].into(),
        };
        assert!(extract_cells(&bad).is_empty() && extract_cells(&short).is_empty());
    }
}
