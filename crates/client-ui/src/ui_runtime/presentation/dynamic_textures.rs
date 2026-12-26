//! Composition of the bounded dynamic UI texture pages.

use std::sync::Arc;

use render_model::UiTexturePage;
use ui_engine::pages::{
    GLYPH_PAGES, MOD_UI_PAGES, MODAL_UI_PAGES, SERVER_UI_PAGES, SESSION_ICON_PAGE,
};

use {
    super::{UiPresentationRuntime, item_viewmodel, menu_artwork, player_preview},
    ui::IconRef,
};

/// Resets session-owned art when the session changes; whether anything changed.
pub(super) fn observe_session(runtime: &mut UiPresentationRuntime, session: u64) -> bool {
    let first = runtime.images.texture_session.is_none();
    let changed = runtime
        .images
        .texture_session
        .is_some_and(|previous| previous != session);
    runtime.images.texture_session = Some(session);
    if !changed {
        return first;
    }
    runtime.reset_container_screens();
    runtime.reset_hud_bindings();
    runtime.clear_player_list();
    runtime.preview.player_preview_source_hash = None;
    runtime.preview.player_preview_pose = None;
    runtime.preview.player_preview_raster_pose = None;
    runtime.preview.player_preview_pixels = None;
    runtime.preview.player_preview_drawn = None;
    runtime.gui_models.skin = None;
    runtime.gui_models.particles.reset();
    runtime.gui_models.shield_icons.clear();
    runtime.gui_models.trim_icons.clear();
    runtime.release_server_ui_slots();
    runtime.hands.held_viewmodel_source = None;
    runtime.hands.offhand_viewmodel_source = None;
    runtime.menu.menu_artwork_set = Default::default();
    runtime.menu.menu_artwork_loader.invalidate_gallery();
    runtime.menu.menu_artwork_dirty = true;
    runtime.preview.preview_dirty = true;
    rebuild(runtime);
    true
}

/// Rebuilds dynamic pages from immutable base assets so refreshed launcher
/// artwork cannot accumulate stale layers or discard the HUD carriers.
pub(super) fn rebuild(runtime: &mut UiPresentationRuntime) {
    let width = render_model::UI_DYNAMIC_PAGE_SIDE;
    let height = render_model::UI_DYNAMIC_PAGE_SIDE;
    let layer_bytes = (width * height * 4) as usize;
    let mut rgba8 = if runtime.preview.preview_dirty {
        vec![0; layer_bytes]
    } else {
        Vec::new()
    };
    let first_dynamic = runtime.images.textures.dynamic_start();
    let mut player_preview_page = runtime.preview.player_preview_page;
    let mut player_preview_icon = runtime.preview.player_preview_icon;
    let mut left_hand_icon = runtime.hands.left_hand_icon;
    let mut right_hand_icon = runtime.hands.right_hand_icon;
    let mut held_viewmodel_icon = runtime.hands.held_viewmodel_icon;
    let mut offhand_viewmodel_icon = runtime.hands.offhand_viewmodel_icon;

    if runtime.preview.preview_dirty {
        player_preview_page = None;
        player_preview_icon = None;
        left_hand_icon = None;
        right_hand_icon = None;
        held_viewmodel_icon = None;
        offhand_viewmodel_icon = None;
    }

    let preview_fits = runtime.preview.preview_dirty
        && runtime.preview.player_preview_pixels.is_some()
        && width >= player_preview::PREVIEW_WIDTH
        && height >= player_preview::PREVIEW_HEIGHT
        && width >= player_preview::HAND_WIDTH.saturating_mul(2)
        && height >= player_preview::PREVIEW_HEIGHT.saturating_add(player_preview::HAND_HEIGHT);
    let viewmodel_fits = width >= item_viewmodel::MAIN_ORIGIN[0] + item_viewmodel::SIDE
        && height >= item_viewmodel::OFFHAND_ORIGIN[1] + item_viewmodel::SIDE;
    if preview_fits {
        let page = first_dynamic as u16;
        let layer_start = 0;
        let texture_width = width as usize;
        let copy_raster = |target: &mut [u8],
                           raster: &[u8],
                           origin: [u32; 2],
                           raster_width: u32,
                           raster_height: u32| {
            let raster_width = raster_width as usize;
            let raster_height = raster_height as usize;
            for row in 0..raster_height {
                let source_start = row * raster_width * 4;
                let target_start = layer_start
                    + ((origin[1] as usize + row) * texture_width + origin[0] as usize) * 4;
                target[target_start..target_start + raster_width * 4]
                    .copy_from_slice(&raster[source_start..source_start + raster_width * 4]);
            }
        };
        if let Some(rasters) = runtime.preview.player_preview_pixels.as_ref() {
            for row in 0..player_preview::PREVIEW_HEIGHT as usize {
                let source_start = row * player_preview::PREVIEW_WIDTH as usize * 4;
                let target_start = layer_start + row * texture_width * 4;
                let target_end = target_start + player_preview::PREVIEW_WIDTH as usize * 4;
                rgba8[target_start..target_end].copy_from_slice(
                    &rasters.preview
                        [source_start..source_start + player_preview::PREVIEW_WIDTH as usize * 4],
                );
            }
            copy_raster(
                &mut rgba8,
                &rasters.left_hand,
                [0, player_preview::PREVIEW_HEIGHT],
                player_preview::HAND_WIDTH,
                player_preview::HAND_HEIGHT,
            );
            copy_raster(
                &mut rgba8,
                &rasters.right_hand,
                [player_preview::HAND_WIDTH, player_preview::PREVIEW_HEIGHT],
                player_preview::HAND_WIDTH,
                player_preview::HAND_HEIGHT,
            );
        }
        if viewmodel_fits {
            if let Some(main) = runtime
                .hands
                .held_viewmodel_source
                .and_then(|icon| item_viewmodel::render(&runtime.images.textures, icon, false))
            {
                copy_raster(
                    &mut rgba8,
                    &main,
                    item_viewmodel::MAIN_ORIGIN,
                    item_viewmodel::SIDE,
                    item_viewmodel::SIDE,
                );
                held_viewmodel_icon =
                    Some(item_viewmodel::icon_at(page, item_viewmodel::MAIN_ORIGIN));
            }
            if let Some(offhand) = runtime
                .hands
                .offhand_viewmodel_source
                .and_then(|icon| item_viewmodel::render(&runtime.images.textures, icon, true))
            {
                copy_raster(
                    &mut rgba8,
                    &offhand,
                    item_viewmodel::OFFHAND_ORIGIN,
                    item_viewmodel::SIDE,
                    item_viewmodel::SIDE,
                );
                offhand_viewmodel_icon = Some(item_viewmodel::icon_at(
                    page,
                    item_viewmodel::OFFHAND_ORIGIN,
                ));
            }
        }
        player_preview_page = Some(page);
        player_preview_icon = Some(IconRef {
            color_mask: None,
            page,
            uv: [
                0,
                0,
                player_preview::PREVIEW_WIDTH as u16,
                player_preview::PREVIEW_HEIGHT as u16,
            ],
            glint: false,
        });
        left_hand_icon = Some(IconRef {
            color_mask: None,
            page,
            uv: [
                0,
                player_preview::PREVIEW_HEIGHT as u16,
                player_preview::HAND_WIDTH as u16,
                player_preview::PREVIEW_HEIGHT as u16 + player_preview::HAND_HEIGHT as u16,
            ],
            glint: false,
        });
        right_hand_icon = Some(IconRef {
            color_mask: None,
            page,
            uv: [
                player_preview::HAND_WIDTH as u16,
                player_preview::PREVIEW_HEIGHT as u16,
                player_preview::HAND_WIDTH.saturating_mul(2) as u16,
                player_preview::PREVIEW_HEIGHT as u16 + player_preview::HAND_HEIGHT as u16,
            ],
            glint: false,
        });
    }

    let preview = if runtime.preview.preview_dirty {
        let Ok(page) = UiTexturePage::owned([width, height], rgba8.into()) else {
            return;
        };
        page
    } else {
        runtime.images.textures.pages()[first_dynamic].clone()
    };
    let mut dynamic = vec![preview];
    let art_start = first_dynamic + render_model::MAX_UI_DYNAMIC_PAGES;
    let fresh = runtime.menu.menu_artwork_loader.pending();
    let menu_changed = fresh.is_some();
    let menu_refs = (menu_changed || runtime.menu.menu_artwork_dirty).then(|| {
        let relative = fresh.map_or(&runtime.menu.menu_artwork_loader.relative, |packed| {
            &packed.refs
        });
        menu_artwork::rebase(relative, art_start as u16)
    });
    let previous = runtime.images.textures.pages();
    // Original skin and model source texels use their own dimensions. Neither page contains an
    // already-projected miniature: geometry is rasterized at the destination's physical size.
    for offset in 1..SESSION_ICON_PAGE {
        let page = if offset == super::gui_models::SKIN_PAGE {
            runtime.gui_models.skin.as_ref()
        } else if offset >= super::gui_models::MODEL_PAGE {
            runtime
                .gui_models
                .sources
                .pages
                .get(offset - super::gui_models::MODEL_PAGE)
        } else {
            None
        };
        dynamic.push(
            page.cloned()
                .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone()),
        );
    }
    dynamic.push(
        runtime
            .images
            .session_icons
            .page
            .clone()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone()),
    );
    let glyph_pages = &runtime.images.session_glyphs.pages;
    dynamic.extend((0..GLYPH_PAGES).map(|offset| {
        glyph_pages
            .get(offset)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    let server_pages = runtime.server_ui_pages();
    dynamic.extend((0..SERVER_UI_PAGES).map(|offset| {
        server_pages
            .get(offset)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    let modal_pages = runtime.screens.mod_ui.experience_modal_pages();
    dynamic.extend((0..MODAL_UI_PAGES).map(|offset| {
        modal_pages
            .get(offset)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    let mod_pages = runtime.screens.mod_ui.mod_screen_pages();
    dynamic.extend((0..MOD_UI_PAGES).map(|offset| {
        mod_pages
            .get(offset)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    dynamic.push(
        runtime
            .text
            .mod_panel_font
            .as_ref()
            .map_or_else(super::mod_panel_font::blank_page, |font| font.page.clone()),
    );
    dynamic.push(
        runtime
            .gui_models
            .particles
            .page
            .clone()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone()),
    );
    let shield_pages = runtime.gui_models.shield_icons.pages();
    dynamic.extend((0..render_model::MAX_UI_SHIELD_PAGES).map(|index| {
        shield_pages
            .get(index)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    let trim_pages = runtime.gui_models.trim_icons.pages();
    dynamic.extend((0..render_model::MAX_UI_TRIM_PAGES).map(|index| {
        trim_pages
            .get(index)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    let pack_pages = &runtime.gui_models.pack_equipment.pages;
    dynamic.extend((0..render_model::MAX_UI_PACK_EQUIPMENT_PAGES).map(|index| {
        pack_pages
            .get(index)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    // Keep the installed atlas until a replacement arrives, then release its unused slots.
    let art_pages = previous
        .len()
        .saturating_sub(art_start)
        .min(render_model::MAX_UI_ART_PAGES);
    for offset in 0..art_pages {
        let page = match fresh {
            Some(packed) => packed
                .pages
                .get(offset)
                .cloned()
                .unwrap_or_else(UiTexturePage::empty_server_image),
            None => previous[art_start + offset].clone(),
        };
        dynamic.push(page);
    }
    let sheets = runtime.server_ui_sheet_pages();
    dynamic.extend((0..render_model::MAX_UI_NATIVE_SHEET_PAGES).map(|offset| {
        sheets
            .get(offset)
            .cloned()
            .unwrap_or_else(|| runtime.images.blank_dynamic_page.clone())
    }));
    let slots = runtime.server_ui_slot_pages();
    dynamic.extend((0..render_model::UI_SERVER_IMAGE_PAGES).map(|offset| {
        slots
            .get(offset)
            .cloned()
            .unwrap_or_else(UiTexturePage::empty_server_image)
    }));
    dynamic.extend(runtime.gui_models.player_layers.pages.iter().cloned());
    dynamic.extend(runtime.gui_models.live_equipment.pages.iter().cloned());
    dynamic.extend(runtime.gui_models.npc_portrait.pages.iter().cloned());
    // Equal per-page identities preserve old immutable payload ownership.
    for (offset, page) in dynamic.iter_mut().enumerate() {
        if let Some(old) = previous.get(first_dynamic + offset)
            && old.identity() == page.identity()
        {
            *page = old.clone();
        }
    }
    match runtime.images.textures.replace_dynamic(dynamic) {
        Ok(textures) => {
            runtime.images.textures = Arc::new(textures);
            runtime.preview.player_preview_page = player_preview_page;
            runtime.preview.player_preview_icon = player_preview_icon;
            runtime.hands.left_hand_icon = left_hand_icon;
            runtime.hands.right_hand_icon = right_hand_icon;
            runtime.hands.held_viewmodel_icon = held_viewmodel_icon;
            runtime.hands.offhand_viewmodel_icon = offhand_viewmodel_icon;
            runtime.preview.preview_dirty = false;
            if let Some(refs) = menu_refs {
                runtime.menu.menu_artwork.refs = refs;
                runtime.menu.menu_artwork_dirty = false;
            }
            if menu_changed {
                runtime.menu.menu_artwork_loader.take();
            }
        }
        Err(reason) => warn_rebuild_failed(&reason),
    }
}

/// Warns on the first failure and then each power-of-two repeat.
fn warn_rebuild_failed(reason: &render_model::UiRenderRejectReason) {
    static FAILURES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        tracing::warn!(count, ?reason, "dynamic UI texture pages were not replaced");
    }
}

#[cfg(test)]
mod tests {
    use {super::*, ui::IconRef};

    /// A smaller atlas releases the old second page only when its replacement arrives.
    #[test]
    fn menu_artwork_reclaims_unused_slots_after_replacement() {
        let mut runtime =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        runtime.finish_menu_artwork();
        let title = runtime.images.textures.clone();
        let first = title.dynamic_start() + render_model::MAX_UI_DYNAMIC_PAGES;
        let side = render_model::UI_ART_PAGE_SIDE;
        let full =
            UiTexturePage::owned([side; 2], vec![41; (side * side * 4) as usize].into()).unwrap();
        runtime
            .menu
            .menu_artwork_loader
            .set_pending_fixture(vec![full.clone(), full.clone()], Default::default());
        rebuild(&mut runtime);
        rebuild(&mut runtime);
        let large = runtime.images.textures.clone();
        assert_eq!(large.pages()[first + 1].identity(), full.identity());
        runtime
            .menu
            .menu_artwork_loader
            .set_pending_fixture(vec![title.pages()[first].clone()], Default::default());
        rebuild(&mut runtime);
        let small = &runtime.images.textures;
        assert_eq!(small.static_identity(), large.static_identity());
        assert_eq!(small.fixed_budget_bytes(), large.fixed_budget_bytes());
        assert_eq!(small.resident_plan(), title.resident_plan());
        assert_eq!(small.pages()[first + 1].byte_len(), 4);
        assert!(small.pages()[first + 1].is_blank());
        let server = small.dynamic_start() + render_model::UI_SERVER_IMAGE_PAGE_OFFSET;
        let locations = small.resident_plan().locations();
        assert_eq!(locations[first + 1], locations[server]);
        assert!(large.resident_plan().bytes() - small.resident_plan().bytes() >= full.byte_len());
    }

    #[test]
    fn rejected_rebuild_keeps_pending_artwork_and_preview_for_retry() {
        let mut runtime =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        let side = render_model::UI_ART_PAGE_SIDE;
        let pixels = vec![91; (side * side * 4) as usize];
        runtime.menu.menu_artwork_loader.set_pending_fixture(
            vec![UiTexturePage::owned([side; 2], pixels.into()).unwrap()],
            std::collections::HashMap::from([(
                ui_engine::textures::TITLE_KEY.to_owned(),
                IconRef {
                    color_mask: None,
                    page: 0,
                    uv: [0, 0, 8, 4],
                    glint: false,
                },
            )]),
        );
        let previous = runtime.images.textures.clone();
        let old_refs = runtime.menu.menu_artwork.refs.clone();
        runtime.preview.preview_dirty = true;
        runtime.menu.menu_artwork_dirty = true;
        runtime.gui_models.sources.pages =
            vec![UiTexturePage::owned([1, 1], vec![0; 4].into()).unwrap()];
        rebuild(&mut runtime);
        assert!(Arc::ptr_eq(&runtime.images.textures, &previous));
        assert!(
            runtime.preview.preview_dirty,
            "rejected pixels must be retried"
        );
        assert!(runtime.menu.menu_artwork_dirty);
        assert_eq!(runtime.menu.menu_artwork.refs, old_refs);
        assert!(
            runtime.menu.menu_artwork_loader.poll(),
            "rejected artwork stays pending"
        );
        runtime.gui_models.sources.pages.clear();
        rebuild(&mut runtime);
        assert!(!runtime.preview.preview_dirty);
        assert!(!runtime.menu.menu_artwork_dirty);
        assert!(!runtime.menu.menu_artwork_loader.poll());
        let icon = runtime
            .menu_artwork_icon(ui_engine::textures::TITLE_KEY)
            .unwrap();
        assert_eq!(
            runtime.images.textures.pages()[usize::from(icon.page)].pixels()[0],
            91
        );
    }
}
