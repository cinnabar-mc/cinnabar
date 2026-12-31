//! Server glyph sheets through the demand atlas: eviction, readmission and overfull frames.

use std::sync::Arc;

use crate::{
    FONT_ATLAS_SIDE, FontAtlasFrame, FontRect, MAX_UI_DYNAMIC_PAGES, UI_DYNAMIC_PAGE_SIDE,
    UI_LOCAL_FONT_PAGE_OFFSET, UI_LOCAL_FONT_PAGE_SIDE, UI_SESSION_GLYPH_PAGE_OFFSET,
    UiRenderBatch, UiRenderInput, UiRenderVertex, UiScissor, UiTextureCatalog, UiTexturePage,
};

const CELL: u16 = 256;
const PITCH: u16 = CELL + 2;
const COLUMNS: u16 = 7;
const SHEET: [u32; 2] = [2048, PITCH as u32 * 3];
/// Cells of this size one atlas holds.
const FIT: usize = 9;

/// The `index`th packed cell of the sheet.
fn cell(index: u16) -> FontRect {
    let [x, y] = [index % COLUMNS * PITCH + 1, index / COLUMNS * PITCH + 1];
    [x, y, x + CELL, y + CELL]
}

/// Every texel differs from its neighbors, so a misplaced copy cannot match.
fn sheet() -> UiTexturePage {
    let pixels: Vec<u8> = (0..SHEET[1])
        .flat_map(|y| (0..SHEET[0]).flat_map(move |x| [x as u8, y as u8, (x >> 8) as u8, 255]))
        .collect();
    UiTexturePage::glyph_sheet(SHEET, pixels.into()).unwrap()
}

/// A catalog holding `sheet` in the first session glyph slot, and that slot's page index.
fn catalog(sheet: UiTexturePage) -> (Arc<UiTextureCatalog>, usize) {
    let blank = |side: u32| {
        UiTexturePage::owned([side; 2], vec![0; (side * side * 4) as usize].into()).unwrap()
    };
    let small = blank(UI_DYNAMIC_PAGE_SIDE);
    let mut pages = vec![blank(1)];
    pages.extend((0..MAX_UI_DYNAMIC_PAGES).map(|offset| match offset {
        UI_LOCAL_FONT_PAGE_OFFSET => blank(UI_LOCAL_FONT_PAGE_SIDE),
        UI_SESSION_GLYPH_PAGE_OFFSET => sheet.clone(),
        _ => small.clone(),
    }));
    let catalog = UiTextureCatalog::new(pages, 1).unwrap();
    (Arc::new(catalog), 1 + UI_SESSION_GLYPH_PAGE_OFFSET)
}

/// One quad per cell, drawn from `page`.
fn input(textures: &Arc<UiTextureCatalog>, page: usize, cells: &[u16]) -> UiRenderInput {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for &index in cells {
        let [x0, y0, x1, y1] = cell(index).map(f32::from);
        let base = vertices.len() as u32;
        vertices.extend(
            [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|uv| UiRenderVertex {
                position: [uv[0] + 1., uv[1] + 1.],
                uv,
                clip_z: 0.,
                clip_w: 1.,
                color: [255; 4],
                style_flags: 0,
                alpha_cutoff: -1.,
                model_light: 1.,
                overlay_color: [0.; 4],
            }),
        );
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    UiRenderInput {
        models: Default::default(),
        revision: 1,
        viewport_size: [1280, 720],
        safe_area: [0; 4],
        batches: [UiRenderBatch::new(
            page as u32,
            UiScissor::new(0, 0, 1280, 720),
            0,
            indices.len() as u32,
            0,
        )]
        .into(),
        vertices: vertices.into(),
        indices: indices.into(),
        textures: Arc::clone(textures),
    }
}

/// Prepares one frame into `atlas`, a CPU image of the GPU page, returning its upload count.
fn prepare(fonts: &mut FontAtlasFrame, input: &UiRenderInput, atlas: &mut [u8]) -> usize {
    let mut uploads = 0;
    fonts
        .prepare(input, |_, origin, size, pixels| {
            uploads += 1;
            let row_bytes = size[0] as usize * 4;
            for (row, source) in pixels.chunks_exact(row_bytes).enumerate() {
                let start = ((origin[1] as usize + row) * FONT_ATLAS_SIDE as usize
                    + origin[0] as usize)
                    * 4;
                atlas[start..start + row_bytes].copy_from_slice(source);
            }
        })
        .unwrap();
    fonts.commit_vertices();
    uploads
}

/// The quads left to draw, after checking each one's atlas texels against its source page.
fn drawn(fonts: &FontAtlasFrame, source: &UiTexturePage, atlas: &[u8]) -> Vec<usize> {
    let quads = fonts.previous_vertices.as_chunks::<4>().0;
    let mut drawn = Vec::new();
    for (index, quad) in quads.iter().enumerate() {
        if quad
            .iter()
            .all(|corner| corner.source.position == quad[0].source.position)
        {
            continue;
        }
        let [dx, dy] = quad[0].atlas_offset.map(|offset| offset as i32);
        let [x0, y0] = quad[0].source.uv.map(|value| value as i32);
        let [x1, y1] = quad[2].source.uv.map(|value| value as i32);
        for y in y0..y1 {
            let row = |x: i32, y: i32, width: u32| (y as usize * width as usize + x as usize) * 4;
            let from = row(x0, y, source.dimensions()[0]);
            let to = row(x0 + dx, y + dy, FONT_ATLAS_SIDE);
            let length = (x1 - x0) as usize * 4;
            assert_eq!(
                atlas[to..to + length],
                source.pixels()[from..from + length],
                "quad {index} row {y}"
            );
        }
        drawn.push(index);
    }
    drawn
}

fn image() -> Vec<u8> {
    vec![0; (FONT_ATLAS_SIDE * FONT_ATLAS_SIDE * 4) as usize]
}

/// An evicted glyph comes back with its own texels, and a repeated frame uploads nothing.
#[test]
fn an_evicted_server_glyph_returns_with_identical_texels() {
    let source = sheet();
    let (textures, page) = catalog(source.clone());
    let mut fonts = FontAtlasFrame::default();
    let mut atlas = image();
    let first = input(&textures, page, &[0, 1, 2]);
    assert!(prepare(&mut fonts, &first, &mut atlas) > 0);
    assert_eq!(prepare(&mut fonts, &first, &mut atlas), 0);
    for cells in [[3, 4, 5], [6, 7, 8], [9, 10, 11]] {
        let next = input(&textures, page, &cells);
        assert!(prepare(&mut fonts, &next, &mut atlas) > 0);
        assert_eq!(drawn(&fonts, &source, &atlas), [0, 1, 2]);
    }
    assert!(
        prepare(&mut fonts, &first, &mut atlas) > 0,
        "the least recently drawn glyphs were evicted"
    );
    assert_eq!(drawn(&fonts, &source, &atlas), [0, 1, 2]);
    assert_eq!(fonts.dropped_glyphs(), 0);
}

/// A frame drawing more than the atlas holds is still accepted, and leaves out the same glyphs
/// each time without uploading anything again.
#[test]
fn an_overfull_server_glyph_frame_draws_a_stable_subset() {
    let source = sheet();
    let (textures, page) = catalog(source.clone());
    let mut fonts = FontAtlasFrame::default();
    let mut atlas = image();
    let resident = input(&textures, page, &[11]);
    prepare(&mut fonts, &resident, &mut atlas);
    let cells: Vec<u16> = (0..FIT as u16 + 3).collect();
    let crowded = input(&textures, page, &cells);
    prepare(&mut fonts, &crowded, &mut atlas);
    let subset = drawn(&fonts, &source, &atlas);
    assert_eq!(subset.len(), FIT);
    assert!(subset.contains(&11), "the resident glyph stays");
    assert_eq!(fonts.dropped_glyphs(), 3);
    for _ in 0..3 {
        assert_eq!(prepare(&mut fonts, &crowded, &mut atlas), 0);
        assert_eq!(drawn(&fonts, &source, &atlas), subset);
    }
    let fewer = input(&textures, page, &[0, 1]);
    prepare(&mut fonts, &fewer, &mut atlas);
    assert_eq!(drawn(&fonts, &source, &atlas), [0, 1]);
    assert_eq!(fonts.dropped_glyphs(), 0);
}

/// Forgetting one page leaves every other page's glyphs resident.
#[test]
fn forgetting_a_page_keeps_the_others_resident() {
    let (textures, page) = catalog(sheet());
    let mut fonts = FontAtlasFrame::default();
    let mut atlas = image();
    let frame = input(&textures, page, &[0]);
    prepare(&mut fonts, &frame, &mut atlas);
    fonts.forget(page + 1);
    assert_eq!(prepare(&mut fonts, &frame, &mut atlas), 0);
    fonts.forget(page);
    assert_eq!(prepare(&mut fonts, &frame, &mut atlas), 1);
}

#[test]
fn resident_glyph_patch_matches_full_preparation_and_misses_are_atomic() {
    let (textures, page) = catalog(sheet());
    let mut fonts = FontAtlasFrame::default();
    let initial = input(&textures, page, &[0, 2]);
    fonts.prepare(&initial, |_, _, _, _| {}).unwrap();
    fonts.commit_vertices();
    let triangles = [(page, [0, 1, 2]), (page, [0, 2, 3])];
    let dirty = 0..4;
    let ranges = std::slice::from_ref(&dirty);
    let next = input(&textures, page, &[2, 2]);
    assert!(fonts.patch_resident_glyphs(&next, ranges, &triangles));
    fonts
        .prepare(&next, |_, _, _, _| panic!("resident slot reuploaded"))
        .unwrap();
    assert_eq!(fonts.previous_vertices, fonts.vertices);
    let before = fonts.previous_vertices.clone();
    let missing = input(&textures, page, &[3, 2]);
    assert!(!fonts.patch_resident_glyphs(&missing, ranges, &triangles));
    assert_eq!(fonts.previous_vertices, before);
    assert!(!fonts.patch_resident_glyphs(&initial, std::slice::from_ref(&(0..1)), &triangles));
    assert_eq!(fonts.previous_vertices, before);
}
