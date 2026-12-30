//! Server image slots: each image uploads once, and nothing else on the GPU moves for it.

use std::{cell::RefCell, rc::Rc};

use render_model::{
    MAX_UI_DYNAMIC_PAGES, UI_ART_PAGE_SIDE, UI_DYNAMIC_PAGE_SIDE, UI_LOCAL_FONT_PAGE_OFFSET,
    UI_LOCAL_FONT_PAGE_SIDE, UI_NATIVE_SHEET_PAGE_OFFSET, UI_SERVER_IMAGE_GROUPS,
    UI_SERVER_IMAGE_PAGE_OFFSET, UI_SERVER_IMAGE_PAGES,
};

use super::*;

fn page(side: u32, value: u8) -> UiTexturePage {
    UiTexturePage::owned([side; 2], vec![value; (side * side * 4) as usize].into()).unwrap()
}

/// A full catalog behind one static page, with every reserved page and slot unused.
fn unused(static_page: UiTexturePage) -> UiTextureCatalog {
    let small = page(UI_DYNAMIC_PAGE_SIDE, 0);
    let art = page(UI_ART_PAGE_SIDE, 0);
    let mut pages = vec![static_page];
    pages.extend((0..UI_SERVER_IMAGE_PAGE_OFFSET).map(|offset| {
        if offset == UI_LOCAL_FONT_PAGE_OFFSET {
            page(UI_LOCAL_FONT_PAGE_SIDE, 0)
        } else if (MAX_UI_DYNAMIC_PAGES..UI_NATIVE_SHEET_PAGE_OFFSET).contains(&offset) {
            art.clone()
        } else {
            small.clone()
        }
    }));
    pages.extend(std::iter::repeat_n(
        UiTexturePage::empty_server_image(),
        UI_SERVER_IMAGE_PAGES,
    ));
    UiTextureCatalog::new(pages, 1).unwrap()
}

/// `catalog` with its first slot group open and `images` (slot and color) in it.
fn opened(catalog: &UiTextureCatalog, images: &[(usize, u8)]) -> UiTextureCatalog {
    let group = &UI_SERVER_IMAGE_GROUPS[0];
    let mut dynamic = catalog.pages()[catalog.dynamic_start()..].to_vec();
    for slot in group.slots() {
        dynamic[UI_SERVER_IMAGE_PAGE_OFFSET + slot] = images
            .iter()
            .find(|(filled, _)| *filled == slot)
            .map_or_else(
                || UiTexturePage::blank_server_image(group),
                |(_, color)| page(group.page_side, *color),
            );
    }
    catalog.replace_dynamic(dynamic).unwrap()
}

/// Labels and bytes of the GPU work issued while the guard lives.
type Work = Rc<RefCell<Vec<(String, u64)>>>;

fn issued(work: &Work, label: &str) -> Vec<u64> {
    work.borrow()
        .iter()
        .filter(|(issued, _)| issued == label)
        .map(|(_, bytes)| *bytes)
        .collect()
}

/// Shrinking menu art frees its old layers without replacing an open server image group.
#[test]
fn smaller_menu_art_preserves_server_textures() {
    let (device, queue) = noop_device();
    let last = UI_SERVER_IMAGE_GROUPS[0].slots().end - 1;
    let base = opened(&unused(page(16, 255)), &[(last, 9)]);
    let mut dynamic = base.pages()[base.dynamic_start()..].to_vec();
    let art = MAX_UI_DYNAMIC_PAGES..UI_NATIVE_SHEET_PAGE_OFFSET;
    let full = page(UI_ART_PAGE_SIDE, 17);
    dynamic[art.clone()].fill(full.clone());
    let large = base.replace_dynamic(dynamic.clone()).unwrap();
    dynamic[art.clone()].fill(UiTexturePage::empty_server_image());
    let size = [UI_ART_PAGE_SIDE, 128];
    let short =
        UiTexturePage::owned(size, vec![9; (size[0] * size[1] * 4) as usize].into()).unwrap();
    dynamic[art.start] = short.clone();
    let compact = large.replace_dynamic(dynamic).unwrap();

    let mut gpu = UiGpuTextures::default();
    let server = |gpu: &UiGpuTextures| {
        let index = base.dynamic_start() + UI_SERVER_IMAGE_PAGE_OFFSET + last;
        gpu.buckets[gpu.locations[index].bucket]
            .as_ref()
            .unwrap()
            .texture
            .id()
    };
    gpu.prepare(&large, &device, &queue, None, Duration::ZERO)
        .unwrap();
    let before = gpu.bytes;
    let kept = server(&gpu);
    gpu.prepare(&compact, &device, &queue, None, Duration::ZERO)
        .unwrap();
    assert!(gpu.resident(&compact));
    assert_eq!(server(&gpu), kept);
    assert_eq!(
        before - gpu.bytes,
        art.len() * full.byte_len() - short.byte_len()
    );
}

/// Opening a group allocates its bucket once and leaves every other texture in place; each later
/// image uploads one page, a repeated frame nothing, and releasing the slots frees the bucket.
#[test]
fn slot_images_upload_one_page_each_without_moving_others() {
    const ALLOCATE: &str = "bounded UI dimension bucket";
    const UPLOAD: &str = "UI texture page upload";
    let (device, queue) = noop_device();
    let base = unused(page(16, 255));
    let mut gpu = UiGpuTextures::default();
    gpu.prepare(&base, &device, &queue, None, Duration::ZERO)
        .unwrap();
    let textures = |gpu: &UiGpuTextures| -> Vec<_> {
        gpu.buckets
            .iter()
            .map(|bucket| bucket.as_ref().unwrap().texture.id())
            .collect()
    };
    let before = textures(&gpu);
    let work = Work::default();
    let observed = Rc::clone(&work);
    let _observe = crate::gpu_allocation::inject(move |label, bytes| {
        observed.borrow_mut().push((label.to_owned(), bytes));
        false
    });

    let group = &UI_SERVER_IMAGE_GROUPS[0];
    let page_bytes = u64::from(group.page_side).pow(2) * 4;
    let group_bytes = page_bytes * group.slots().len() as u64;
    let last = group.slots().end - 1;
    let first = opened(&base, &[(last, 9)]);
    gpu.prepare(&first, &device, &queue, None, Duration::ZERO)
        .unwrap();
    assert_eq!(issued(&work, ALLOCATE), [group_bytes]);
    assert_eq!(issued(&work, UPLOAD), [group_bytes]);
    let open = textures(&gpu);
    assert_eq!(open.len(), before.len() + 1);
    assert!(before.iter().all(|texture| open.contains(texture)));

    work.borrow_mut().clear();
    let second = opened(&base, &[(last, 9), (last - 1, 7)]);
    for _ in 0..2 {
        gpu.prepare(&second, &device, &queue, None, Duration::ZERO)
            .unwrap();
    }
    assert!(gpu.resident(&second));
    assert!(issued(&work, ALLOCATE).is_empty());
    assert_eq!(issued(&work, UPLOAD), [page_bytes]);
    assert_eq!(textures(&gpu), open);

    gpu.prepare(&base, &device, &queue, None, Duration::ZERO)
        .unwrap();
    assert_eq!(textures(&gpu), before);
    assert_eq!(gpu.bytes, base.resident_plan().bytes());
}

/// Arriving server images leave resident glyphs alone; losing the font's own texture does not.
#[test]
fn opening_a_slot_group_keeps_resident_glyphs() {
    const GLYPHS: &str = "UI font atlas upload";
    let (device, queue) = noop_device();
    let mut input = super::super::super::font_atlas_tests::input();
    let base = unused(input.textures.pages()[0].clone());
    let open = opened(&base, &[(UI_SERVER_IMAGE_GROUPS[0].slots().end - 1, 9)]);
    let mut gpu = UiGpuTextures::default();
    let work = Work::default();
    let observed = Rc::clone(&work);
    let _observe = crate::gpu_allocation::inject(move |label, bytes| {
        observed.borrow_mut().push((label.to_owned(), bytes));
        false
    });
    let mut frame = |gpu: &mut UiGpuTextures, catalog: &UiTextureCatalog| {
        work.borrow_mut().clear();
        gpu.prepare(catalog, &device, &queue, None, Duration::ZERO)
            .unwrap();
        input.textures = std::sync::Arc::new(catalog.clone());
        gpu.prepare_fonts(&input, &device, &queue, None, Duration::ZERO)
            .unwrap();
        gpu.fonts.commit_vertices();
        issued(&work, GLYPHS).len()
    };
    assert_eq!(frame(&mut gpu, &base), 1);
    assert_eq!(
        frame(&mut gpu, &open),
        0,
        "opening a group reloads no glyph"
    );
    assert_eq!(frame(&mut gpu, &base), 0, "nor does releasing it");
    let font = gpu.locations[0].bucket;
    gpu.buckets[font] = None;
    assert_eq!(frame(&mut gpu, &base), 1);
}
