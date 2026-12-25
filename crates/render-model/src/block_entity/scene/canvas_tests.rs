use super::*;
use crate::block_entity::{
    MIN_DYNAMIC_ATLAS_WIDTH,
    atlas::{MAP_CELL, TEXT_CELL},
};

/// A diagnostic atlas wide enough for the runtime canvas rows, without installed game assets.
fn scene() -> BlockEntityScene {
    let mut scene = BlockEntityScene::default();
    scene.install_assets(&artwork(MIN_DYNAMIC_ATLAS_WIDTH));
    scene
}

/// Untextured static artwork `width` pixels wide.
fn artwork(width: u32) -> assets::RuntimeBlockEntityAssets {
    let bytes = assets::encode_block_entity_catalog(
        b"{}",
        width,
        8,
        &vec![255; width as usize * 8 * 4],
        &[],
    )
    .unwrap();
    assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap()
}

/// A distinct opaque map canvas, so slot reuse cannot hide a wrong image.
fn map_canvas(key: u64) -> Vec<u8> {
    [key as u8 + 1, 19, 73, 255].repeat((MAP_CELL[0] * MAP_CELL[1]) as usize)
}

/// One text canvas with a recognizable color, independent of the font rasterizer.
fn text_canvas() -> Vec<u8> {
    [200, 100, 50, 255].repeat((TEXT_CELL[0] * TEXT_CELL[1]) as usize)
}

#[test]
fn a_twenty_four_map_wall_keeps_every_image_when_scan_order_changes() {
    let mut scene = scene();
    let mut rects = [None; 24];
    let text = scene.text_rect(1, text_canvas).unwrap();
    let mut settled_revision = None;
    for pass in 0..6 {
        assert_eq!(scene.text_rect(1, || panic!("retained text")), Some(text));
        for index in 0..rects.len() {
            let key = if pass % 2 == 0 {
                index
            } else {
                rects.len() - 1 - index
            };
            let rect = scene.map_rect(key as u64, || map_canvas(key as u64));
            if pass >= 2 {
                assert!(rect.is_some(), "map {key} is missing after settling");
                assert_eq!(
                    rect, rects[key],
                    "changing scan order cannot move a live map"
                );
            }
            rects[key] = rect;
        }
        let atlas = scene.atlas().unwrap();
        assert_eq!(
            atlas.text_cell(0),
            Some(text),
            "map growth must not move text"
        );
        let static_height = atlas.static_height() as f32;
        let width = atlas.size()[0] as usize;
        let frame = scene.update(SceneClock::default(), &[], &[]);
        let pixels = super::cache_tests::dynamic_pixels(frame);
        for (key, rect) in rects.iter().enumerate() {
            let Some(rect) = rect else { continue };
            let at = (((rect.y - static_height) as usize) * width + rect.x as usize) * 4;
            assert_eq!(&pixels[at..at + 4], &[key as u8 + 1, 19, 73, 255]);
        }
        if pass >= 2 {
            if let Some(revision) = settled_revision {
                assert_eq!(
                    frame.dynamic_revision, revision,
                    "stable maps do not repaint"
                );
            }
            settled_revision = Some(frame.dynamic_revision);
        }
    }
}

#[test]
fn growing_text_after_maps_preserves_both_pools_pixel_rects() {
    let mut scene = scene();
    let first_text = scene.text_rect(0, text_canvas).unwrap();
    let mut last_map = None;
    for _ in 0..3 {
        for key in 0..24 {
            last_map = scene.map_rect(key, || map_canvas(key));
        }
        scene.update(SceneClock::default(), &[], &[]);
    }
    let last_map = last_map.expect("the second map page is present");
    let mut last_text = None;
    for _ in 0..8 {
        for key in 0..24 {
            let map = scene.map_rect(key, || panic!("retained map"));
            if key == 23 {
                assert_eq!(map, Some(last_map));
            }
        }
        for key in 0..=100 {
            last_text = scene.text_rect(key, text_canvas);
        }
        scene.update(SceneClock::default(), &[], &[]);
    }
    assert!(
        last_text.is_some(),
        "text can grow after an appended map page"
    );
    assert_eq!(
        scene.text_rect(0, || panic!("retained text")),
        Some(first_text)
    );
    assert_eq!(
        scene.map_rect(23, || panic!("retained map")),
        Some(last_map)
    );
    assert_eq!(scene.atlas().unwrap().text_cell(0), Some(first_text));
}

#[test]
fn a_repainted_canvas_leaves_every_other_canvas_in_its_allocation() {
    let mut scene = scene();
    for key in 0..8 {
        scene.text_rect(key, text_canvas).unwrap();
        scene.map_rect(key, || map_canvas(key)).unwrap();
    }
    let before = scene.update(SceneClock::default(), &[], &[]).clone();
    let rect = scene.text_rect(8, text_canvas).unwrap();
    let after = scene.update(SceneClock::default(), &[], &[]).clone();
    let static_height = scene.atlas().unwrap().static_height();
    let added: Vec<_> = after
        .canvases
        .iter()
        .filter(|canvas| {
            !before
                .canvases
                .iter()
                .any(|old| Arc::ptr_eq(&old.rgba8, &canvas.rgba8) && old.origin == canvas.origin)
        })
        .collect();
    assert_eq!(after.canvases.len(), before.canvases.len() + 1);
    assert_eq!(added.len(), 1);
    assert_eq!(
        added[0].origin,
        [rect.x as u32, rect.y as u32 - static_height]
    );
    assert_eq!(*added[0].rgba8, *text_canvas());
}

#[test]
fn a_wider_reloaded_atlas_keeps_cached_canvases_and_their_rects() {
    let mut scene = scene();
    let text = scene.text_rect(1, text_canvas).unwrap();
    let map = scene.map_rect(1, || map_canvas(1)).unwrap();
    let before = scene.update(SceneClock::default(), &[], &[]).clone();
    for width in [MIN_DYNAMIC_ATLAS_WIDTH * 2, MIN_DYNAMIC_ATLAS_WIDTH] {
        assert!(scene.reload_assets(&artwork(width)));
        assert_eq!(scene.text_rect(1, || panic!("retained text")), Some(text));
        assert_eq!(scene.map_rect(1, || panic!("retained map")), Some(map));
        let frame = scene.update(SceneClock::default(), &[], &[]);
        assert_eq!(frame.atlas.as_ref().unwrap().size[0], width);
        assert_eq!(frame.canvases, before.canvases);
    }
}
