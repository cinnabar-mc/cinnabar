use super::*;

#[test]
fn custom_pack_hotbar_toggle_switches_between_pack_and_vanilla_with_fallback() {
    let png = |width, height, rgba| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let carrier_page = assets::UiAtlasPage {
        width: 32,
        height: 32,
        rgba8: [12, 34, 56, 255].repeat(32 * 32).into(),
    };
    let placements = [
        assets::UiTexturePlacement {
            path: "textures/ui/heart".into(),
            page: 0,
            x: 22,
            y: 0,
            width: 9,
            height: 9,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_0".into(),
            page: 0,
            x: 0,
            y: 0,
            width: 20,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_end_cap".into(),
            page: 0,
            x: 21,
            y: 0,
            width: 1,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_start_cap".into(),
            page: 0,
            x: 20,
            y: 0,
            width: 1,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/selected_hotbar_slot".into(),
            page: 0,
            x: 0,
            y: 22,
            width: 24,
            height: 10,
        },
    ];
    let sidecars = [(
        "textures/ui/selected_hotbar_slot".into(),
        assets::UiSidecar {
            base_size: [24.0, 24.0],
            nineslice: Some(assets::UiNineSlice {
                left: 3.0,
                top: 3.0,
                right: 3.0,
                bottom: 3.0,
            }),
        },
    )];
    let bytes =
        assets::encode_ui_catalog([2; 32], &[carrier_page], &placements, &sidecars, &[]).unwrap();
    let assets = Arc::new(RuntimeUiAssets::decode(&bytes).unwrap());

    let pack_files = vec![
        (
            "textures/ui/hotbar_0.png".into(),
            png(40, 44, [200, 10, 10, 255]),
        ),
        (
            "textures/ui/hotbar_start_cap.png".into(),
            png(2, 44, [200, 10, 10, 255]),
        ),
        (
            "textures/ui/selected_hotbar_slot.png".into(),
            png(48, 48, [200, 10, 10, 255]),
        ),
        (
            "textures/ui/selected_hotbar_slot.json".into(),
            br#"{"nineslice_size": 8, "base_size": [48, 48]}"#.to_vec(),
        ),
        (
            "textures/ui/heart.png".into(),
            png(18, 18, [200, 10, 10, 255]),
        ),
    ];
    let mut set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::inline());
    assert!(set.custom_pack_hotbar());
    set.set_atlas(ServerAtlas::new(&pack_files, None, 2), 10);
    set.lock().require([
        "textures/ui/hotbar_0",
        "textures/ui/hotbar_start_cap",
        "textures/ui/selected_hotbar_slot",
        "textures/ui/heart",
    ]);

    {
        let atlas = set.lock();
        let view = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        // Pack overrides hotbar_0, hotbar_start_cap, selected_hotbar_slot, and heart.
        assert_eq!(view.sprite("textures/ui/hotbar_0").unwrap().0, 10);
        assert_eq!(view.sprite("textures/ui/hotbar_start_cap").unwrap().0, 10);
        assert_eq!(
            view.sprite("textures/ui/selected_hotbar_slot").unwrap().0,
            10
        );
        assert_eq!(view.sprite("textures/ui/heart").unwrap().0, 10);
        // Unoverridden hotbar_end_cap falls back to vanilla carrier page 1.
        assert_eq!(view.sprite("textures/ui/hotbar_end_cap").unwrap().0, 1);
        assert_eq!(
            view.texture("textures/ui/selected_hotbar_slot")
                .unwrap()
                .pixels,
            [48.0, 48.0]
        );
        assert_eq!(
            view.texture("textures/ui/selected_hotbar_slot")
                .unwrap()
                .nineslice
                .unwrap()
                .left,
            8.0
        );
    }

    let meta_before = set.metadata_revision();
    let rev_before = set.revision(&set.lock());
    assert!(set.set_custom_pack_hotbar(false));
    assert!(!set.set_custom_pack_hotbar(false));
    assert_ne!(set.metadata_revision(), meta_before);
    assert_ne!(set.revision(&set.lock()), rev_before);

    {
        let mut atlas = set.lock();
        let keys: Vec<_> = {
            let view = Textures {
                assets: &assets,
                set: &set,
                atlas: &atlas,
                images: None,
            };
            view.atlas_keys(
                [
                    "textures/ui/hotbar_0",
                    "textures/ui/hotbar_start_cap",
                    "textures/ui/hotbar_end_cap",
                    "textures/ui/selected_hotbar_slot",
                    "textures/ui/heart",
                ]
                .into_iter(),
            )
            .into_iter()
            .map(|key| key.into_owned())
            .collect()
        };
        // Only non-hotbar pack overrides remain queued for the dynamic atlas.
        assert_eq!(keys, vec!["textures/ui/heart"]);
        let borrowed: Vec<_> = keys.iter().map(String::as_str).collect();
        atlas.require_current(borrowed);

        let view = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        // All hotbar sprites & sidecars resolve from vanilla carrier page 1.
        for key in [
            "textures/ui/hotbar_0",
            "textures/ui/hotbar_start_cap",
            "textures/ui/hotbar_end_cap",
            "textures/ui/selected_hotbar_slot",
        ] {
            assert_eq!(view.sprite(key).unwrap().0, 1, "{key}");
        }
        assert_eq!(
            view.texture("textures/ui/selected_hotbar_slot")
                .unwrap()
                .base_size,
            [24.0, 24.0]
        );
        assert_eq!(
            view.texture("textures/ui/selected_hotbar_slot")
                .unwrap()
                .nineslice
                .unwrap()
                .left,
            3.0
        );
        // Non-hotbar pack override still renders from pack page 10.
        assert_eq!(view.sprite("textures/ui/heart").unwrap().0, 10);
    }

    // Reordering/replacing the pack while disabled keeps vanilla hotbar textures.
    let reordered = vec![(
        "textures/ui/hotbar_0.png".into(),
        png(20, 22, [20, 220, 40, 255]),
    )];
    set.set_atlas(ServerAtlas::new(&reordered, None, 2), 11);
    set.lock().require(["textures/ui/hotbar_0"]);
    {
        let atlas = set.lock();
        let view = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        assert_eq!(view.sprite("textures/ui/hotbar_0").unwrap().0, 1);
    }

    // Re-enabling immediately exposes the active pack's hotbar override.
    assert!(set.set_custom_pack_hotbar(true));
    set.lock().require(["textures/ui/hotbar_0"]);
    let atlas = set.lock();
    let view = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    assert_eq!(view.sprite("textures/ui/hotbar_0").unwrap().0, 11);
}

#[test]
fn gui_png_only_pack_slices_hotbar_at_hd_scale_and_follows_toggle() {
    let png_bytes = |image: &image::RgbaImage| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    };
    // Build a synthetic vanilla carrier containing distinct colors on page 1.
    let carrier_page = assets::UiAtlasPage {
        width: 32,
        height: 32,
        rgba8: [12, 34, 56, 255].repeat(32 * 32).into(),
    };
    let placements = [
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_0".into(),
            page: 0,
            x: 0,
            y: 0,
            width: 20,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_8".into(),
            page: 0,
            x: 0,
            y: 0,
            width: 20,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_end_cap".into(),
            page: 0,
            x: 21,
            y: 0,
            width: 1,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_start_cap".into(),
            page: 0,
            x: 20,
            y: 0,
            width: 1,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/selected_hotbar_slot".into(),
            page: 0,
            x: 0,
            y: 22,
            width: 24,
            height: 10,
        },
    ];
    let bytes = assets::encode_ui_catalog([3; 32], &[carrier_page], &placements, &[], &[]).unwrap();
    let assets = Arc::new(RuntimeUiAssets::decode(&bytes).unwrap());

    // Build a 2x HD (512x512) textures/gui/gui.png sheet with distinct colors per region.
    let mut sheet = image::RgbaImage::new(512, 512);
    let paint_rect = |sheet: &mut image::RgbaImage, [cx, cy, cw, ch]: [u32; 4], rgba: [u8; 4]| {
        for y in (cy * 2)..((cy + ch) * 2) {
            for x in (cx * 2)..((cx + cw) * 2) {
                sheet.put_pixel(x, y, image::Rgba(rgba));
            }
        }
    };
    paint_rect(&mut sheet, [0, 0, 1, 22], [11, 200, 10, 255]); // hotbar_start_cap
    for slot in 0..9u32 {
        paint_rect(
            &mut sheet,
            [1 + 20 * slot, 0, 20, 22],
            [20 + slot as u8 * 15, 80, 220, 255],
        );
    }
    paint_rect(&mut sheet, [181, 0, 1, 22], [220, 30, 30, 255]); // hotbar_end_cap
    paint_rect(&mut sheet, [0, 22, 24, 24], [250, 210, 40, 255]); // selected_hotbar_slot

    // Pack provides ONLY textures/gui/gui.png (no textures/ui/hotbar_* files).
    let view_pack = resource_pack::test_support::pack_view(&[(
        "textures/gui/gui.png".into(),
        png_bytes(&sheet),
    )]);
    let mut set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::inline());
    set.set_atlas(ServerAtlas::new(&[], Some(view_pack.clone()), 4), 10);
    set.lock().require([
        "textures/ui/hotbar_start_cap",
        "textures/ui/hotbar_0",
        "textures/ui/hotbar_8",
        "textures/ui/hotbar_end_cap",
        "textures/ui/selected_hotbar_slot",
    ]);

    let sample_page_pixel = |atlas: &ServerAtlas, page: u16, rect: [f32; 4]| -> [u8; 4] {
        let img = &atlas.images()[usize::from(page - 10)];
        let px = rect[0] as usize;
        let py = rect[1] as usize;
        let idx = (py * img.dimensions()[0] as usize + px) * 4;
        img.pixels()[idx..idx + 4].try_into().unwrap()
    };

    {
        let atlas = set.lock();
        let view = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        for (key, expected_size, expected_rgba) in [
            (
                "textures/ui/hotbar_start_cap",
                [2.0, 44.0],
                [11, 200, 10, 255],
            ),
            ("textures/ui/hotbar_0", [40.0, 44.0], [20, 80, 220, 255]),
            ("textures/ui/hotbar_8", [40.0, 44.0], [140, 80, 220, 255]),
            (
                "textures/ui/hotbar_end_cap",
                [2.0, 44.0],
                [220, 30, 30, 255],
            ),
            (
                "textures/ui/selected_hotbar_slot",
                [48.0, 48.0],
                [250, 210, 40, 255],
            ),
        ] {
            let (page, rect) = view.sprite(key).expect(key);
            assert_eq!(page, 10, "{key} must slice from pack dynamic page");
            assert_eq!([rect[2], rect[3]], expected_size, "{key} HD crop size");
            assert_eq!(
                view.texture(key).unwrap().pixels,
                expected_size.map(f64::from)
            );
            assert_eq!(
                sample_page_pixel(&atlas, page, rect),
                expected_rgba,
                "{key} rgba"
            );
        }
    }

    // Explicit textures/ui/hotbar_0 overrides gui.png for slot 0 while other slots keep gui.png.
    let explicit_slot = image::RgbaImage::from_pixel(20, 22, image::Rgba([99, 99, 99, 255]));
    let layered = resource_pack::test_support::pack_view(&[
        ("textures/gui/gui.png".into(), png_bytes(&sheet)),
        ("textures/ui/hotbar_0.png".into(), png_bytes(&explicit_slot)),
    ]);
    set.set_atlas(ServerAtlas::new(&[], Some(layered), 4), 10);
    set.lock()
        .require(["textures/ui/hotbar_0", "textures/ui/hotbar_8"]);
    {
        let atlas = set.lock();
        let view = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        let (p0, r0) = view.sprite("textures/ui/hotbar_0").unwrap();
        assert_eq!(sample_page_pixel(&atlas, p0, r0), [99, 99, 99, 255]);
        let (p8, r8) = view.sprite("textures/ui/hotbar_8").unwrap();
        assert_eq!(sample_page_pixel(&atlas, p8, r8), [140, 80, 220, 255]);
    }

    // Toggling CustomPackHotbar OFF bypasses gui.png slices back to vanilla carrier page 1.
    assert!(set.set_custom_pack_hotbar(false));
    {
        let mut atlas = set.lock();
        let keys: Vec<_> = {
            let view = Textures {
                assets: &assets,
                set: &set,
                atlas: &atlas,
                images: None,
            };
            view.atlas_keys(
                [
                    "textures/ui/hotbar_start_cap",
                    "textures/ui/hotbar_0",
                    "textures/ui/hotbar_8",
                    "textures/ui/hotbar_end_cap",
                    "textures/ui/selected_hotbar_slot",
                ]
                .into_iter(),
            )
            .into_iter()
            .map(|key| key.into_owned())
            .collect()
        };
        assert!(
            keys.is_empty(),
            "disabled toggle must not queue gui.png slices"
        );
        atlas.require_current(std::iter::empty());
        let view = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        for key in [
            "textures/ui/hotbar_start_cap",
            "textures/ui/hotbar_0",
            "textures/ui/hotbar_8",
            "textures/ui/hotbar_end_cap",
            "textures/ui/selected_hotbar_slot",
        ] {
            assert_eq!(view.sprite(key).unwrap().0, 1, "{key}");
        }
    }

    // Re-enabling restores gui.png slices immediately.
    assert!(set.set_custom_pack_hotbar(true));
    set.lock().require(["textures/ui/selected_hotbar_slot"]);
    let atlas = set.lock();
    let view = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    let (page, rect) = view.sprite("textures/ui/selected_hotbar_slot").unwrap();
    assert_eq!(page, 10);
    assert_eq!(sample_page_pixel(&atlas, page, rect), [250, 210, 40, 255]);
}

#[test]
fn gui_png_worker_slicing_handles_large_sheets_mixed_case_and_toggle_reenable() {
    let carrier_page = assets::UiAtlasPage {
        width: 32,
        height: 32,
        rgba8: [12, 34, 56, 255].repeat(32 * 32).into(),
    };
    let placements = [
        assets::UiTexturePlacement {
            path: "textures/ui/hotbar_0".into(),
            page: 0,
            x: 0,
            y: 0,
            width: 20,
            height: 22,
        },
        assets::UiTexturePlacement {
            path: "textures/ui/selected_hotbar_slot".into(),
            page: 0,
            x: 0,
            y: 22,
            width: 24,
            height: 10,
        },
    ];
    let bytes = assets::encode_ui_catalog([4; 32], &[carrier_page], &placements, &[], &[]).unwrap();
    let assets = Arc::new(RuntimeUiAssets::decode(&bytes).unwrap());

    // Build a valid 6x HD (1536x1536) gui.png larger than MAX_INLINE_TEXTURE_BYTES (4 MiB).
    let mut sheet = image::RgbaImage::new(1536, 1536);
    let mut noise = 0x8a35_7d21u32;
    for y in 400..1536u32 {
        for x in 0..1536u32 {
            let mut rgba = [0u8; 4];
            for byte in &mut rgba {
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                *byte = noise as u8;
            }
            sheet.put_pixel(x, y, image::Rgba(rgba));
        }
    }
    for y in 0..132u32 {
        for x in 6..126u32 {
            sheet.put_pixel(x, y, image::Rgba([25, 195, 90, 255]));
        }
    }
    for y in 132..276u32 {
        for x in 0..144u32 {
            sheet.put_pixel(x, y, image::Rgba([240, 180, 30, 255]));
        }
    }
    let mut encoded = std::io::Cursor::new(Vec::new());
    sheet
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let encoded = encoded.into_inner();
    assert!(encoded.len() as u64 > resource_pack::MAX_INLINE_TEXTURE_BYTES);

    let pack = resource_pack::test_support::pack_view(&[("textures/gui/gui.png".into(), encoded)]);
    let mut set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::default());
    set.set_atlas(ServerAtlas::new(&[], Some(pack), 4), 10);

    // Non-blocking on initial image_size + require: no vanilla fallback leaks into resident cache.
    crate::atlas::PACK_READS.with(|reads| reads.borrow_mut().clear());
    {
        let mut atlas = set.lock();
        assert_eq!(atlas.image_size("textures/ui/hotbar_0"), None);
        atlas.require(["textures/ui/hotbar_0", "textures/ui/selected_hotbar_slot"]);
        assert!(atlas.placement("textures/ui/hotbar_0").is_none());
    }
    assert!(crate::atlas::PACK_READS.with(|reads| reads.borrow().is_empty()));

    // Wait for worker read + background slice_sheet completion and metadata invalidation.
    let initial_meta = set.metadata_revision();
    test_time::eventually("large gui.png crops publish from worker", || {
        let mut atlas = set.lock();
        atlas.poll_native_images();
        atlas.require(["textures/ui/hotbar_0", "textures/ui/selected_hotbar_slot"]);
        atlas.placement("textures/ui/hotbar_0").is_some()
            && atlas
                .placement("textures/ui/selected_hotbar_slot")
                .is_some()
    });
    assert!(set.metadata_revision() > initial_meta);
    assert!(set.lock().take_metadata_changed());
    {
        let atlas = set.lock();
        let view = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        assert_eq!(
            atlas.image_size("textures/ui/hotbar_0"),
            Some([120.0, 132.0])
        );
        assert_eq!(
            atlas.image_size("textures/UI/hotbar_0"),
            Some([120.0, 132.0])
        );
        assert_eq!(view.sprite("textures/ui/hotbar_0").unwrap().0, 10);
    }

    // Disabling CustomPackHotbar blocks mixed-case and lowercase hotbar keys cleanly.
    assert!(set.set_custom_pack_hotbar(false));
    {
        let atlas = set.lock();
        assert!(!atlas.has_image("textures/UI/hotbar_0"));
        assert_eq!(atlas.image_size("textures/UI/hotbar_0"), None);
        assert!(atlas.sidecar("textures/UI/hotbar_0").is_none());
    }

    // Re-enabling triggers fresh background slice, publishes readiness, and invalidates metadata.
    assert!(set.set_custom_pack_hotbar(true));
    let reenable_meta = set.metadata_revision();
    assert_eq!(set.lock().image_size("textures/ui/hotbar_0"), None);
    test_time::eventually(
        "re-enabled toggle re-slices gui.png asynchronously and invalidates metadata",
        || {
            let mut atlas = set.lock();
            atlas.poll_native_images();
            atlas.require(["textures/ui/hotbar_0"]);
            atlas.placement("textures/ui/hotbar_0").is_some()
        },
    );
    assert!(set.metadata_revision() > reenable_meta);
    assert!(set.lock().take_metadata_changed());
}

#[test]
fn mixed_case_hotbar_paths_draw_the_vanilla_sprite_or_the_packs_own_image() {
    let png = |width, height, rgba| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let carrier_page = assets::UiAtlasPage {
        width: 32,
        height: 32,
        rgba8: [12, 34, 56, 255].repeat(32 * 32).into(),
    };
    let placements = [assets::UiTexturePlacement {
        path: "textures/ui/hotbar_0".into(),
        page: 0,
        x: 4,
        y: 6,
        width: 20,
        height: 22,
    }];
    let bytes = assets::encode_ui_catalog([5; 32], &[carrier_page], &placements, &[], &[]).unwrap();
    let assets = Arc::new(RuntimeUiAssets::decode(&bytes).unwrap());
    let files = vec![
        (
            "textures/gui/gui.png".to_owned(),
            png(256, 256, [1, 2, 3, 255]),
        ),
        (
            "textures/UI/Hotbar_0.png".to_owned(),
            png(40, 44, [200, 10, 10, 255]),
        ),
    ];
    let view = resource_pack::test_support::pack_view(&files);
    let mut set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::inline());

    for atlas in [
        ServerAtlas::new(&files, None, 2),
        ServerAtlas::new(&[], Some(view), 2),
    ] {
        set.set_custom_pack_hotbar(true);
        set.set_atlas(atlas, 10);
        for (enabled, page, size) in [(true, 10, [40.0, 44.0]), (false, 1, [20.0, 22.0])] {
            set.set_custom_pack_hotbar(enabled);
            for path in [
                "textures/ui/hotbar_0",
                "textures/UI/hotbar_0",
                "textures/UI/Hotbar_0.png",
            ] {
                let mut atlas = set.lock();
                let keys: Vec<String> = Textures {
                    assets: &assets,
                    set: &set,
                    atlas: &atlas,
                    images: None,
                }
                .atlas_keys([path].into_iter())
                .into_iter()
                .map(|key| key.into_owned())
                .collect();
                atlas.require_current(keys.iter().map(String::as_str));
                let textures = Textures {
                    assets: &assets,
                    set: &set,
                    atlas: &atlas,
                    images: None,
                };
                assert!(!textures.missing(path), "{path} enabled={enabled}");
                let (drawn, rect) = textures.sprite(path).expect(path);
                assert_eq!(drawn, page, "{path} enabled={enabled}");
                assert_eq!([rect[2], rect[3]], size, "{path} enabled={enabled}");
                assert_eq!(
                    textures.texture(path).unwrap().pixels,
                    size.map(f64::from),
                    "{path} enabled={enabled}"
                );
            }
        }
    }
}

#[test]
fn disabled_pack_hotbar_keeps_a_confined_sets_own_hotbar_art() {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(20, 22, image::Rgba([200, 10, 10, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let files = [("textures/ui/hotbar_0.png".to_owned(), bytes.into_inner())];
    let mut set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::inline());
    assert!(set.set_custom_pack_hotbar(false));
    let confined = set.confined(&files, 10, 2);
    confined.lock().require(["textures/ui/hotbar_0"]);
    assert!(confined.lock().placement("textures/ui/hotbar_0").is_some());
}

#[test]
fn mixed_case_hotbar_prereads_serve_the_first_paint() {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(40, 44, image::Rgba([200, 10, 10, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let view = resource_pack::test_support::pack_view(&[
        ("textures/UI/Hotbar_0.png".into(), bytes.into_inner()),
        (
            "textures/UI/Hotbar_0.json".into(),
            br#"{"nineslice_size": 8, "base_size": [40, 44]}"#.to_vec(),
        ),
    ]);
    let path = "textures/UI/Hotbar_0";
    let preread = crate::atlas::preread::PrereadTextures::read(&view, &[path.to_owned()].into());
    crate::atlas::PACK_READS.with(|reads| reads.borrow_mut().clear());
    let atlas = ServerAtlas::new(&[], Some(view), 2).with_preread(Some(&preread));
    let key = texture_key(path);
    assert_eq!(atlas.image_size(key), Some([40.0, 44.0]));
    assert_eq!(atlas.sidecar(key).unwrap().nineslice.unwrap().left, 8.0);
    assert!(crate::atlas::PACK_READS.with(|reads| reads.borrow().is_empty()));
}
