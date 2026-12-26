use super::{
    UI_ART_PAGE_SIDE, UI_ART_SLOTS, UI_DYNAMIC_PAGE_SIDE, UI_LOCAL_FONT_PAGE_OFFSET,
    UI_SERVER_IMAGE_SLOTS, UiTextureFormat, UiTexturePage, is_resizable_slot, storage_bytes,
};

/// Full-height storage at the slot's current format and mip count.
pub(super) fn menu_art_budget(page: &UiTexturePage) -> usize {
    storage_bytes([UI_ART_PAGE_SIDE; 2], page.format(), page.mip_level_count())
        .expect("validated artwork fits a full page")
}

/// Charges the retained menu reservation and the fixed portion of all other pages.
pub(super) fn fixed_budget_bytes(
    pages: &[UiTexturePage],
    dynamic_start: usize,
    menu_art_reservation: usize,
) -> usize {
    let blank = UI_DYNAMIC_PAGE_SIDE as usize
        * UI_DYNAMIC_PAGE_SIDE as usize
        * UiTextureFormat::Rgba8.bytes_per_texel();
    pages
        .iter()
        .enumerate()
        .map(|(index, page)| match index.checked_sub(dynamic_start) {
            Some(offset) if UI_SERVER_IMAGE_SLOTS.contains(&offset) => 0,
            Some(offset) if UI_ART_SLOTS.contains(&offset) => 0,
            Some(offset) if offset != UI_LOCAL_FONT_PAGE_OFFSET && is_resizable_slot(offset) => {
                blank
            }
            _ => page.byte_len(),
        })
        .sum::<usize>()
        + menu_art_reservation
}
