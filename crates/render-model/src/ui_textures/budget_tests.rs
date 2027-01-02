use super::*;
use crate::MAX_UI_FIXED_TEXTURE_BYTES;

fn rgba(dimensions: [u32; 2]) -> UiTexturePage {
    UiTexturePage::owned(
        dimensions,
        vec![0; (dimensions[0] * dimensions[1] * 4) as usize].into(),
    )
    .unwrap()
}

fn sheet(dimensions: [u32; 2], value: u8) -> UiTexturePage {
    let bytes = (dimensions[0] * dimensions[1] * 4) as usize;
    UiTexturePage::glyph_sheet(dimensions, vec![value; bytes].into()).unwrap()
}

fn near_fixed_limit() -> UiTextureCatalog {
    near_fixed_limit_with_art(rgba([UI_ART_PAGE_SIDE; 2]), 0)
}

/// Leaves one texel free after reserving the supplied full-size artwork.
fn near_fixed_limit_with_art(art: UiTexturePage, selected_pages: usize) -> UiTextureCatalog {
    let small = rgba([UI_DYNAMIC_PAGE_SIDE; 2]);
    let local = rgba([UI_LOCAL_FONT_PAGE_SIDE; 2]);
    let mut dynamic = (0..MAX_UI_DYNAMIC_PAGES)
        .map(|offset| match offset {
            UI_LOCAL_FONT_PAGE_OFFSET => local.clone(),
            _ => small.clone(),
        })
        .collect::<Vec<_>>();
    dynamic.extend(std::iter::repeat_n(art, MAX_UI_ART_PAGES));
    dynamic.extend(std::iter::repeat_n(
        small.clone(),
        MAX_UI_NATIVE_SHEET_PAGES,
    ));
    let dynamic_bytes = dynamic.iter().map(UiTexturePage::byte_len).sum::<usize>()
        + selected_pages * small.byte_len();
    if selected_pages > 0 {
        dynamic.extend(std::iter::repeat_n(
            UiTexturePage::empty_server_image(),
            UI_SERVER_IMAGE_PAGES,
        ));
        dynamic.extend(std::iter::repeat_n(small, selected_pages));
    }
    let mut bytes = MAX_UI_FIXED_TEXTURE_BYTES - dynamic_bytes - 4;
    let full_bytes = MAX_UI_TEXTURE_SIDE as usize * MAX_UI_TEXTURE_SIDE as usize * 4;
    let full = rgba([MAX_UI_TEXTURE_SIDE; 2]);
    let mut pages = Vec::new();
    while bytes >= full_bytes {
        pages.push(full.clone());
        bytes -= full_bytes;
    }
    let row_bytes = MAX_UI_TEXTURE_SIDE as usize * 4;
    if bytes >= row_bytes {
        pages.push(rgba([MAX_UI_TEXTURE_SIDE, (bytes / row_bytes) as u32]));
        bytes %= row_bytes;
    }
    if bytes != 0 {
        pages.push(rgba([(bytes / 4) as u32, 1]));
    }
    let dynamic_start = pages.len();
    pages.extend(dynamic);
    UiTextureCatalog::new(pages, dynamic_start).unwrap()
}

/// Fills the native slots alongside the catalog's existing reservations.
fn grown_native_pages(base: &UiTextureCatalog) -> Vec<UiTexturePage> {
    let mut pages = base.pages()[base.dynamic_start()..].to_vec();
    pages[UI_PLAYER_SKIN_PAGE_OFFSET..UI_MODEL_ATLAS_PAGE_OFFSET]
        .fill(rgba([render_api::MAX_STANDARD_SKIN_SIDE; 2]));
    let model = rgba([UI_MODEL_ATLAS_SIDE; 2]).with_terrain_mips().unwrap();
    for page in &mut pages
        [UI_MODEL_ATLAS_PAGE_OFFSET..UI_MODEL_ATLAS_PAGE_OFFSET + MAX_UI_MODEL_ATLAS_PAGES]
    {
        *page = model.clone();
    }
    pages[UI_SESSION_MODEL_PAGES].fill(rgba([UI_MODEL_ATLAS_SIDE; 2]));
    for page in &mut pages
        [UI_PACK_EQUIPMENT_PAGE_OFFSET..UI_PACK_EQUIPMENT_PAGE_OFFSET + MAX_UI_PACK_EQUIPMENT_PAGES]
    {
        *page = model.clone();
    }
    let large = &base.pages()[0];
    assert_eq!(large.dimensions(), [MAX_UI_TEXTURE_SIDE; 2]);
    pages[UI_SESSION_ICON_PAGE_OFFSET] = large.clone();
    pages[UI_PARTICLE_PAGE_OFFSET] = large.clone();
    pages[UI_NATIVE_SHEET_PAGE_OFFSET] = large.clone();
    pages[UI_NATIVE_SHEET_PAGE_OFFSET + 1] = rgba([MAX_UI_TEXTURE_SIDE, MAX_UI_TEXTURE_SIDE / 2]);
    let glyph = sheet([MAX_UI_TEXTURE_SIDE, 2], 1);
    assert_eq!(glyph.resident_dimensions(), [UI_SESSION_GLYPH_PAGE_SIDE; 2]);
    for page in &mut pages[UI_SESSION_GLYPH_SLOTS] {
        *page = glyph.clone();
    }
    pages
}

#[test]
fn native_slot_growth_cannot_displace_admitted_static_artwork() {
    let base = near_fixed_limit();
    let resized = base
        .replace_dynamic(grown_native_pages(&base))
        .expect("native slots have independent growth capacity");
    assert_eq!(resized.fixed_budget_bytes(), base.fixed_budget_bytes());
    assert_eq!(resized.static_identity(), base.static_identity());
    assert!(std::ptr::eq(
        resized.pages()[0].pixels(),
        base.pages()[0].pixels()
    ));
    assert!(resized.plan().bytes() <= MAX_UI_TEXTURE_BYTES);
}

#[test]
fn optional_static_artwork_cannot_consume_native_slot_capacity() {
    let base = near_fixed_limit();
    let mut dynamic = base.pages()[base.dynamic_start()..].to_vec();
    dynamic[UI_PLAYER_SKIN_PAGE_OFFSET] = rgba([render_api::CLASSIC_SKIN_SIDE as u32; 2]);
    let small_skin = base.replace_dynamic(dynamic).unwrap();
    assert!(small_skin.plan().bytes() < base.plan().bytes());
    assert_eq!(small_skin.fixed_budget_bytes(), base.fixed_budget_bytes());
    let mut pages = small_skin.pages().to_vec();
    pages.insert(base.dynamic_start(), rgba([2, 1]));
    assert!(matches!(
        UiTextureCatalog::new(pages, base.dynamic_start() + 1),
        Err(UiRenderRejectReason::TextureByteLimitExceeded { actual, limit })
            if actual == MAX_UI_FIXED_TEXTURE_BYTES + 4 && limit == MAX_UI_FIXED_TEXTURE_BYTES
    ));
}

#[test]
fn original_ui_sheets_preserve_static_artwork_and_bound_aggregate_growth() {
    let base = near_fixed_limit();
    let mut pages = base.pages()[base.dynamic_start()..].to_vec();
    pages[UI_NATIVE_SHEET_PAGE_OFFSET] = rgba([MAX_UI_TEXTURE_SIDE; 2]);
    pages[UI_NATIVE_SHEET_PAGE_OFFSET + 1] = rgba([MAX_UI_TEXTURE_SIDE, MAX_UI_TEXTURE_SIDE / 2]);
    let grown = base
        .replace_dynamic(pages.clone())
        .expect("original sheets have reserved capacity");
    assert_eq!(grown.fixed_budget_bytes(), base.fixed_budget_bytes());
    assert_eq!(grown.static_identity(), base.static_identity());
    assert!(std::ptr::eq(
        grown.pages()[0].pixels(),
        base.pages()[0].pixels()
    ));
    assert!(grown.plan().bytes() <= MAX_UI_TEXTURE_BYTES);
    pages[UI_NATIVE_SHEET_PAGE_OFFSET + 2] = pages[UI_NATIVE_SHEET_PAGE_OFFSET].clone();
    assert!(matches!(
        base.replace_dynamic(pages),
        Err(UiRenderRejectReason::TextureByteLimitExceeded {
            limit: MAX_UI_NATIVE_SHEET_BYTES,
            ..
        })
    ));
}

/// Every reserved dynamic page behind one static texel, with no image in any slot.
fn unused() -> UiTextureCatalog {
    let small = rgba([UI_DYNAMIC_PAGE_SIDE; 2]);
    let art = rgba([UI_ART_PAGE_SIDE; 2]);
    let mut pages = vec![rgba([1; 2])];
    pages.extend((0..UI_SELECTED_MODEL_PAGE_OFFSET).map(|offset| {
        if offset == UI_LOCAL_FONT_PAGE_OFFSET {
            rgba([UI_LOCAL_FONT_PAGE_SIDE; 2])
        } else if (MAX_UI_DYNAMIC_PAGES..UI_NATIVE_SHEET_PAGE_OFFSET).contains(&offset) {
            art.clone()
        } else if UI_SERVER_IMAGE_SLOTS.contains(&offset) {
            UiTexturePage::empty_server_image()
        } else {
            small.clone()
        }
    }));
    UiTextureCatalog::new(pages, 1).unwrap()
}

/// Compact menu pages leave enough fixed capacity to grow both slots to full height.
#[test]
fn menu_art_resizes_without_spending_the_reserved_budget() {
    let base = unused();
    let mut pages = base.pages()[base.dynamic_start()..].to_vec();
    let first = MAX_UI_DYNAMIC_PAGES;
    pages[first] = rgba([UI_ART_PAGE_SIDE, 128]);
    pages[first + 1] = UiTexturePage::empty_server_image();
    let compact = base.replace_dynamic(pages.clone()).unwrap();
    assert_eq!(compact.static_identity(), base.static_identity());
    assert_eq!(compact.fixed_budget_bytes(), base.fixed_budget_bytes());
    assert!(compact.resident_plan().bytes() < base.resident_plan().bytes());
    let restored = compact
        .replace_dynamic(base.pages()[base.dynamic_start()..].to_vec())
        .unwrap();
    assert_eq!(restored, base);
    for dimensions in [
        [UI_ART_PAGE_SIDE, UI_ART_PAGE_SIDE + 1],
        [UI_DYNAMIC_PAGE_SIDE; 2],
    ] {
        pages[first] = rgba(dimensions);
        assert!(compact.replace_dynamic(pages.clone()).is_err());
    }
}

/// Switching menu formats cannot free fixed capacity needed to restore the old art.
#[test]
fn cleared_menu_art_cannot_fund_local_font_growth() {
    let full = rgba([UI_ART_PAGE_SIDE; 2]).with_terrain_mips().unwrap();
    let base = near_fixed_limit_with_art(full, 0);
    let mut dynamic = base.pages()[base.dynamic_start()..].to_vec();
    dynamic[UI_ART_SLOTS].fill(UiTexturePage::coverage([1; 2], Arc::from([0])).unwrap());
    let cleared = base.replace_dynamic(dynamic.clone()).unwrap();

    let font = &mut dynamic[UI_LOCAL_FONT_PAGE_OFFSET];
    *font = font.clone().with_terrain_mips().unwrap();
    assert!(matches!(
        cleared.replace_dynamic(dynamic),
        Err(UiRenderRejectReason::TextureByteLimitExceeded {
            limit: MAX_UI_FIXED_TEXTURE_BYTES,
            ..
        })
    ));
    assert_eq!(cleared.fixed_budget_bytes(), base.fixed_budget_bytes());
    let mut static_pages = cleared.pages()[..cleared.dynamic_start()].to_vec();
    static_pages.push(rgba([1; 2]));
    let rebased = cleared
        .replace_static(static_pages.clone(), [0; 32])
        .unwrap();
    assert_eq!(rebased.fixed_budget_bytes(), MAX_UI_FIXED_TEXTURE_BYTES);
    static_pages.push(rgba([1; 2]));
    assert!(matches!(
        cleared.replace_static(static_pages, [0; 32]),
        Err(UiRenderRejectReason::TextureByteLimitExceeded { actual, limit })
            if actual == MAX_UI_FIXED_TEXTURE_BYTES + 4 && limit == MAX_UI_FIXED_TEXTURE_BYTES
    ));
    let restored = cleared
        .replace_dynamic(base.pages()[base.dynamic_start()..].to_vec())
        .unwrap();
    assert_eq!(restored, base);
}

/// Full native and server texture usage leaves capacity for both mipmapped menu pages.
#[test]
fn mipmapped_menu_art_regrows_at_the_fixed_limit() {
    let mipmapped_art = |height| {
        let dimensions = [UI_ART_PAGE_SIDE, height];
        UiTexturePage::owned(dimensions, vec![13; page_bytes(dimensions).unwrap()].into())
            .unwrap()
            .with_terrain_mips()
            .unwrap()
    };
    let full = mipmapped_art(UI_ART_PAGE_SIDE);
    let base = near_fixed_limit_with_art(full.clone(), 3);
    let mut pages = base.pages()[..base.dynamic_start()].to_vec();
    pages.push(rgba([1; 2]));
    let dynamic_start = pages.len();

    let mut dynamic = grown_native_pages(&base);
    let blank_bytes = page_bytes([UI_DYNAMIC_PAGE_SIDE; 2]).unwrap();
    let sheet_bytes = dynamic[UI_NATIVE_SHEET_PAGE_OFFSET..UI_SERVER_IMAGE_PAGE_OFFSET]
        .iter()
        .map(|page| ui_native_sheet_growth(page.byte_len()))
        .sum::<usize>();
    let remaining = MAX_UI_NATIVE_SHEET_BYTES - sheet_bytes + blank_bytes;
    let row_bytes = MAX_UI_TEXTURE_SIDE as usize * UiTextureFormat::Rgba8.bytes_per_texel();
    assert_eq!(remaining % row_bytes, 0);
    dynamic[UI_NATIVE_SHEET_PAGE_OFFSET + 2] =
        rgba([MAX_UI_TEXTURE_SIDE, (remaining / row_bytes) as u32]);

    let selected = dynamic[UI_NATIVE_SHEET_PAGE_OFFSET..][..3].to_vec();
    for group in &UI_SERVER_IMAGE_GROUPS {
        let dim = [group.page_side; 2];
        let open = UiTexturePage::owned(dim, vec![7; page_bytes(dim).unwrap()].into()).unwrap();
        dynamic[UI_SERVER_IMAGE_SLOTS][group.slots()].fill(open);
    }
    dynamic[UI_SELECTED_MODEL_PAGE_OFFSET..].clone_from_slice(&selected);

    let short = mipmapped_art(UI_ART_PAGE_SIDE / 2);
    dynamic[UI_ART_SLOTS].fill(short.clone());
    pages.extend(dynamic.iter().cloned());
    let compact = UiTextureCatalog::new(pages, dynamic_start).unwrap();
    assert_eq!(compact.fixed_budget_bytes(), MAX_UI_FIXED_TEXTURE_BYTES);

    // Extra shield and trim mips would spend the space needed to restore the menu pages.
    let mut over = dynamic.clone();
    let model = over[UI_MODEL_ATLAS_PAGE_OFFSET].clone();
    over[UI_SHIELD_PAGE_OFFSET..UI_PACK_EQUIPMENT_PAGE_OFFSET].fill(model.clone());
    assert!(matches!(
        compact.replace_dynamic(over),
        Err(UiRenderRejectReason::TextureByteLimitExceeded {
            limit: MAX_UI_TEXTURE_BYTES,
            ..
        })
    ));

    dynamic[UI_ART_SLOTS].fill(full.clone());
    let grown = compact.replace_dynamic(dynamic).unwrap();
    assert_eq!(grown.fixed_budget_bytes(), MAX_UI_FIXED_TEXTURE_BYTES);
    assert_eq!(grown.static_identity(), compact.static_identity());
    assert_eq!(grown.dynamic_start(), dynamic_start);
    assert_eq!(
        grown.plan().bytes() - compact.plan().bytes(),
        MAX_UI_ART_PAGES * (full.byte_len() - short.byte_len()),
    );
    assert_eq!(
        grown.resident_plan().bytes() - compact.resident_plan().bytes(),
        MAX_UI_ART_PAGES * (full.byte_len() - short.byte_len()),
    );
    assert_eq!(grown.plan().bytes(), MAX_UI_TEXTURE_BYTES);
    assert_eq!(
        grown.pages()[dynamic_start..][UI_SERVER_IMAGE_SLOTS],
        compact.pages()[dynamic_start..][UI_SERVER_IMAGE_SLOTS],
    );

    let full_pages = grown.pages()[dynamic_start..].to_vec();
    let mut cleared_pages = full_pages.clone();
    cleared_pages[UI_ART_SLOTS].fill(UiTexturePage::empty_server_image());
    let cleared = grown.replace_dynamic(cleared_pages.clone()).unwrap();
    let rebased = cleared
        .replace_static(cleared.pages()[..dynamic_start].to_vec(), [0; 32])
        .unwrap();
    cleared_pages[UI_SHIELD_PAGE_OFFSET] = model;
    for catalog in [cleared, rebased] {
        assert!(matches!(
            catalog.replace_dynamic(cleared_pages.clone()),
            Err(UiRenderRejectReason::TextureByteLimitExceeded {
                limit: MAX_UI_TEXTURE_BYTES,
                ..
            })
        ));
        assert_eq!(catalog.fixed_budget_bytes(), grown.fixed_budget_bytes());
        assert_eq!(catalog.static_identity(), grown.static_identity());
        assert_eq!(catalog.replace_dynamic(full_pages.clone()).unwrap(), grown);
    }
}

/// Full server slots, full original sheets and full selected player art are all admitted
/// together, and passing one allowance never spends another's.
#[test]
fn server_slots_sheets_and_selected_art_never_reject_each_other() {
    let base = unused();
    let large = [
        rgba([MAX_UI_TEXTURE_SIDE; 2]),
        rgba([MAX_UI_TEXTURE_SIDE, MAX_UI_TEXTURE_SIDE / 2]),
    ];
    let mut pages = base.pages()[1..].to_vec();
    for group in &UI_SERVER_IMAGE_GROUPS {
        for slot in group.slots() {
            pages[UI_SERVER_IMAGE_PAGE_OFFSET + slot] = UiTexturePage::blank_server_image(group);
        }
    }
    let slots = base.replace_dynamic(pages.clone()).unwrap();
    assert_eq!(slots.fixed_budget_bytes(), base.fixed_budget_bytes());
    assert_eq!(slots.static_identity(), base.static_identity());
    pages[UI_NATIVE_SHEET_PAGE_OFFSET..][..2].clone_from_slice(&large);
    pages.extend(large.iter().cloned());
    let full = base
        .replace_dynamic(pages.clone())
        .expect("each producer has its own allowance");
    assert!(full.plan().bytes() <= MAX_UI_TEXTURE_BYTES);

    let rejected = |pages: Vec<UiTexturePage>| {
        matches!(
            base.replace_dynamic(pages),
            Err(UiRenderRejectReason::TextureByteLimitExceeded {
                limit: MAX_UI_NATIVE_SHEET_BYTES,
                ..
            })
        )
    };
    let mut selected = pages.clone();
    selected.push(large[1].clone());
    assert!(rejected(selected));
    pages[UI_NATIVE_SHEET_PAGE_OFFSET + 2] = large[1].clone();
    assert!(rejected(pages));
}

/// Unused slots share one texel, and an opened group is its own bucket of its own size.
#[test]
fn server_slots_cost_nothing_until_their_group_opens() {
    let base = unused();
    let bucket = |catalog: &UiTextureCatalog, side: u32| {
        catalog
            .resident_plan()
            .buckets()
            .iter()
            .find(|bucket| bucket.dimensions == [side; 2])
            .copied()
    };
    for group in &UI_SERVER_IMAGE_GROUPS {
        assert!(bucket(&base, group.page_side).is_none());
        let mut pages = base.pages()[1..].to_vec();
        for slot in group.slots() {
            pages[UI_SERVER_IMAGE_PAGE_OFFSET + slot] = UiTexturePage::blank_server_image(group);
        }
        let last = UI_SERVER_IMAGE_PAGE_OFFSET + group.slots().end - 1;
        let side = group.page_side as usize;
        pages[last] =
            UiTexturePage::owned([group.page_side; 2], vec![9; side * side * 4].into()).unwrap();
        let open = base.replace_dynamic(pages.clone()).unwrap();
        assert_eq!(
            bucket(&open, group.page_side).map(|bucket| bucket.layers as usize),
            Some(group.slots().len()),
            "a group allocates whole"
        );
        assert_eq!(
            open.resident_plan().bytes(),
            base.resident_plan().bytes() + group.slots().len() * side * side * 4
        );
        pages[last] = rgba([group.page_side - 1; 2]);
        assert!(base.replace_dynamic(pages).is_err());
    }
}

/// Session glyphs keep their 8 MiB of GPU storage however large their source pages are.
#[test]
fn session_glyph_pages_reserve_eight_mebibytes() {
    const RESERVED: usize = 8 * 1024 * 1024;
    let side = UI_SESSION_GLYPH_PAGE_SIDE as usize;
    assert_eq!(UI_SESSION_GLYPH_PAGES * side * side * 4, RESERVED);
    let base = unused();
    let mut pages = base.pages()[1..].to_vec();
    pages[UI_SESSION_GLYPH_SLOTS].fill(sheet([MAX_UI_TEXTURE_SIDE, 2], 1));
    let filled = base.replace_dynamic(pages).unwrap();
    let blanks =
        UI_SESSION_GLYPH_PAGES * (UI_DYNAMIC_PAGE_SIDE * UI_DYNAMIC_PAGE_SIDE * 4) as usize;
    assert_eq!(
        filled.plan().bytes(),
        base.plan().bytes() - blanks + RESERVED
    );
    assert_eq!(filled.fixed_budget_bytes(), base.fixed_budget_bytes());
    assert_eq!(filled.static_identity(), base.static_identity());
}

#[test]
fn glyph_sheets_size_their_atlas_to_the_page_and_fit_only_glyph_slots() {
    for (dimensions, side) in [
        ([256, 20], 256),
        ([512, 300], 512),
        ([512, 900], 1024),
        ([4096, 1], 1024),
    ] {
        assert_eq!(sheet(dimensions, 1).font_atlas_side(), Some(side));
    }
    let base = unused();
    for offset in 0..UI_SELECTED_MODEL_PAGE_OFFSET {
        let mut pages = base.pages()[1..].to_vec();
        pages[offset] = sheet([UI_DYNAMIC_PAGE_SIDE; 2], 1);
        assert_eq!(
            base.replace_dynamic(pages).is_ok(),
            UI_SESSION_GLYPH_SLOTS.contains(&offset),
            "slot {offset}"
        );
    }
    assert!(UiTextureCatalog::new(vec![sheet([1; 2], 1)], 1).is_err());
}

/// The font identity covers metrics only, so equal layouts with other art must differ here.
#[test]
fn glyph_sheet_identity_covers_art_shape_and_kind() {
    let page = sheet([256, 4], 7);
    assert_eq!(page.identity(), sheet([256, 4], 7).identity());
    assert_ne!(page.identity(), sheet([256, 4], 8).identity());
    assert_ne!(page.identity(), sheet([512, 2], 7).identity());
    let full = UiTexturePage::owned([256, 4], page.pixels().into()).unwrap();
    assert_ne!(page.identity(), full.identity());
    assert!(page.with_repeat_content([0, 0, 1, 1]).is_err());
}

/// Installed fonts and JSON-UI pages keep their budget beside the reserved server image slots.
#[test]
fn server_page_reservation_leaves_other_static_artwork_its_budget() {
    let font_page = rgba([1024; 2]);
    let carrier_page = rgba([2048; 2]);
    let mut pages = vec![font_page; 13];
    pages.extend(std::iter::repeat_n(carrier_page, 3));
    pages.push(rgba([UI_DYNAMIC_PAGE_SIDE; 2]));
    let dynamic_start = pages.len();
    let base = unused();
    pages.extend_from_slice(&base.pages()[base.dynamic_start()..]);
    UiTextureCatalog::new(pages, dynamic_start).expect("the static artwork keeps its budget");
}
