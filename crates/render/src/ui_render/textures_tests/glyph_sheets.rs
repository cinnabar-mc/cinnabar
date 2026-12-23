//! Server glyph pages: their glyphs upload on demand and leave other fonts resident.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use render_model::{
    MAX_UI_DYNAMIC_PAGES, UI_DYNAMIC_PAGE_SIDE, UI_LOCAL_FONT_PAGE_OFFSET, UI_LOCAL_FONT_PAGE_SIDE,
    UI_SESSION_GLYPH_PAGE_OFFSET, UiRenderBatch, UiRenderInput, UiRenderVertex, UiScissor,
};

use super::*;

const SHEET_PAGE: usize = 1 + UI_SESSION_GLYPH_PAGE_OFFSET;
/// Upload sizes of the outline fixture's glyph and of a 16-pixel server glyph, with gutters.
const OUTLINE_BYTES: u64 = 20 * 20;
const SERVER_BYTES: u64 = 18 * 18 * 4;

fn sheet(value: u8) -> UiTexturePage {
    UiTexturePage::glyph_sheet([256, 18], vec![value; 256 * 18 * 4].into()).unwrap()
}

/// The outline fixture's font page before a full set of dynamic pages holding `sheet`.
fn catalog(outline: &UiRenderInput, sheet: UiTexturePage) -> UiTextureCatalog {
    let blank = |side: u32| {
        UiTexturePage::owned([side; 2], vec![0; (side * side * 4) as usize].into()).unwrap()
    };
    let small = blank(UI_DYNAMIC_PAGE_SIDE);
    let mut pages = vec![outline.textures.pages()[0].clone()];
    pages.extend((0..MAX_UI_DYNAMIC_PAGES).map(|offset| match offset {
        UI_LOCAL_FONT_PAGE_OFFSET => blank(UI_LOCAL_FONT_PAGE_SIDE),
        UI_SESSION_GLYPH_PAGE_OFFSET => sheet.clone(),
        _ => small.clone(),
    }));
    UiTextureCatalog::new(pages, 1).unwrap()
}

/// The outline fixture's glyph and one server glyph.
fn frame(outline: &UiRenderInput, textures: UiTextureCatalog) -> UiRenderInput {
    let template = outline.vertices[0];
    let mut vertices = outline.vertices.to_vec();
    vertices.extend(
        [[1., 1.], [17., 1.], [17., 17.], [1., 17.]].map(|uv| UiRenderVertex {
            position: [uv[0] + 200., uv[1] + 200.],
            uv,
            ..template
        }),
    );
    let scissor = UiScissor::new(0, 0, 256, 256);
    UiRenderInput {
        vertices: vertices.into(),
        indices: [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7].into(),
        batches: [
            UiRenderBatch::new(0, scissor, 0, 6, 0),
            UiRenderBatch::new(SHEET_PAGE as u32, scissor, 6, 6, 0),
        ]
        .into(),
        textures: Arc::new(textures),
        ..outline.clone()
    }
}

/// New server art re-uploads its own glyphs only; it used to clear every font's.
#[test]
fn replacing_server_glyphs_keeps_outline_glyphs_resident() {
    let (device, queue) = noop_device();
    let outline = crate::ui_render::font_atlas_tests::input();
    let uploads = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&uploads);
    let _observe = crate::gpu_allocation::inject(move |label, bytes| {
        if label == "UI font atlas upload" {
            observed.borrow_mut().push(bytes);
        }
        false
    });
    let mut gpu = UiGpuTextures::default();
    let mut draw = |input: &UiRenderInput| {
        gpu.prepare(&input.textures, &device, &queue, None, Duration::ZERO)
            .unwrap();
        gpu.prepare_fonts(input, &device, &queue, None, Duration::ZERO)
            .unwrap();
        gpu.fonts.commit_vertices();
        std::mem::take(&mut *uploads.borrow_mut())
    };
    let first = frame(&outline, catalog(&outline, sheet(1)));
    assert_eq!(draw(&first), [OUTLINE_BYTES, SERVER_BYTES]);
    assert!(draw(&first).is_empty());
    let replaced = frame(&outline, catalog(&outline, sheet(2)));
    assert_eq!(draw(&replaced), [SERVER_BYTES]);
}

/// Retained layers repaint when a left-out glyph gets a slot, and not while the same one stays out.
#[test]
fn a_change_of_dropped_glyphs_advances_the_residency_generation() {
    const CELL: u32 = 256;
    const COLUMNS: u32 = 7;
    let size = [2048, (CELL + 2) * 2];
    let (device, queue) = noop_device();
    let outline = crate::ui_render::font_atlas_tests::input();
    let page = UiTexturePage::glyph_sheet(size, vec![9; (size[0] * size[1] * 4) as usize].into());
    let textures = Arc::new(catalog(&outline, page.unwrap()));
    let frame = |cells: std::ops::Range<u32>| {
        let template = outline.vertices[0];
        let quads = cells.len() as u32;
        let vertices: Vec<_> = cells
            .flat_map(|cell| {
                let [x, y] =
                    [cell % COLUMNS, cell / COLUMNS].map(|at| (at * (CELL + 2) + 1) as f32);
                let [right, bottom] = [x, y].map(|edge| edge + CELL as f32);
                [[x, y], [right, y], [right, bottom], [x, bottom]]
            })
            .map(|uv| UiRenderVertex {
                position: uv,
                uv,
                ..template
            })
            .collect();
        let indices: Vec<_> = (0..quads)
            .flat_map(|quad| [0, 1, 2, 0, 2, 3].map(|corner| quad * 4 + corner))
            .collect();
        let scissor = UiScissor::new(0, 0, 256, 256);
        UiRenderInput {
            vertices: vertices.into(),
            indices: indices.into(),
            batches: [UiRenderBatch::new(
                SHEET_PAGE as u32,
                scissor,
                0,
                quads * 6,
                0,
            )]
            .into(),
            textures: Arc::clone(&textures),
            ..outline.clone()
        }
    };
    let mut gpu = UiGpuTextures::default();
    let mut draw = |input: &UiRenderInput| {
        gpu.prepare(&input.textures, &device, &queue, None, Duration::ZERO)
            .unwrap();
        gpu.prepare_fonts(input, &device, &queue, None, Duration::ZERO)
            .unwrap();
        gpu.fonts.commit_vertices();
        (gpu.fonts.dropped_glyphs(), gpu.residency_generation)
    };
    // One atlas holds nine of these icons.
    let crowded = frame(0..10);
    let (dropped, first) = draw(&crowded);
    assert_eq!(dropped, 1);
    assert_eq!(draw(&crowded), (1, first), "the same glyph stays out");
    let (dropped, recovered) = draw(&frame(1..10));
    assert_eq!(dropped, 0);
    assert_ne!(recovered, first, "the left-out glyph now draws");
    assert_eq!(draw(&frame(1..10)), (0, recovered));
}
