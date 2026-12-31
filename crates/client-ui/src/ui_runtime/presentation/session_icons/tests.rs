use {super::*, ui::IconRef};

#[test]
fn pending_icon_work_wakes_only_for_a_result_or_disconnect() {
    for send in [false, true] {
        let (sender, done) = crossbeam_channel::bounded(1);
        let mut page = SessionIconPage {
            packing: Some(Packing {
                source: Arc::default(),
                done,
                ready: std::task::Poll::Pending,
            }),
            ..Default::default()
        };
        assert!(!page.packing_ready());
        if send {
            sender.send(None).unwrap();
            assert!(page.packing_ready());
        }
        drop(sender);
        assert!(page.packing_ready());
    }
}

/// Distinct colored variants let packing tests detect accidental key collapse.
fn sprite(metadata: u32) -> SessionIcon {
    SessionIcon {
        identifier: Arc::from("test:variant"),
        metadata,
        width: 16,
        height: 16,
        rgba8: vec![metadata as u8; 16 * 16 * 4].into(),
    }
}

/// Observes `icons` and, when they pack on a worker, waits for its page and installs it on the
/// next observed frame.
fn install_landed(presentation: &mut UiPresentationRuntime, icons: &Arc<SessionIcons>) {
    observe(presentation, Some(icons));
    if let Some(packing) = presentation.images.session_icons.packing.take() {
        let (landed, done) = crossbeam_channel::bounded(1);
        landed.send(packing.done.recv().unwrap()).unwrap();
        presentation.images.session_icons.packing = Some(Packing { done, ..packing });
        observe(presentation, Some(icons));
    }
}

#[test]
fn metadata_variants_get_distinct_uvs_and_large_catalogs_grow_the_page() {
    let icons = SessionIcons {
        icons: (0..600).map(sprite).collect(),
        ..Default::default()
    };
    let packed = pack(&icons, 7).unwrap();
    let variants = &packed.refs["test:variant"];
    assert_eq!(variants.len(), 600);
    assert_ne!(variants[&0].uv, variants[&599].uv);
    assert!(packed.page.pixels().len() > (MIN_PAGE_SIDE * MIN_PAGE_SIDE * 4) as usize);
    assert_eq!(variants[&599].page, 7);
}

// Packs hide a held item with alpha 1 art and draw a model instead; its inventory icon stays whole.
#[test]
fn faint_icons_draw_in_full_in_the_inventory_but_not_in_the_hand() {
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let faint = |identifier: &str| {
        let mut icon = SessionIcon {
            identifier: Arc::from(identifier),
            ..sprite(0)
        };
        for (index, texel) in icon.rgba8.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *texel = [200, 100, 50, u8::from(index % 2 == 0)];
        }
        icon
    };
    let icons = Arc::new(SessionIcons {
        icons: vec![faint("test:gun"), faint("test:glass")],
        cut_out: BTreeSet::from([Arc::from("test:gun")]),
        ..Default::default()
    });
    let packed = pack(&icons, 7).unwrap();
    let texel = |identifier: &str| {
        let [left, top, _, _] = packed.refs[identifier][&0].uv.map(usize::from);
        let offset = (top * packed.page.dimensions()[0] as usize + left) * 4;
        packed.page.pixels()[offset..offset + 8].to_vec()
    };
    assert_eq!(texel("test:gun"), [200, 100, 50, 255, 200, 100, 50, 0]);
    assert_eq!(texel("test:glass"), [200, 100, 50, 1, 200, 100, 50, 0]);
    install_landed(&mut presentation, &icons);
    assert!(
        presentation
            .images
            .session_icons
            .icon("test:gun", 0)
            .is_some()
    );
    assert!(
        presentation
            .images
            .session_icons
            .held_sprite("test:gun", 0)
            .is_none()
    );
}

// Slots and world sprites share a page but not an alpha rule, so no world route may read a slot.
#[test]
fn alpha_one_is_solid_in_slots_and_empty_in_every_world_sprite() {
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let ramp = |identifier: &str| SessionIcon {
        identifier: Arc::from(identifier),
        metadata: 0,
        width: 4,
        height: 1,
        rgba8: [0, 1, 2, 255]
            .into_iter()
            .flat_map(|alpha| [200, 100, 50, alpha])
            .collect(),
    };
    let icons = Arc::new(SessionIcons {
        icons: vec![ramp("test:gun"), ramp("test:glass")],
        cut_out: BTreeSet::from([Arc::from("test:gun")]),
        ..Default::default()
    });
    install_landed(&mut presentation, &icons);
    for (identifier, slot, world) in [
        ("test:gun", [0, 255, 255, 255], [0, 0, 255, 255]),
        ("test:glass", [0, 1, 2, 255], [0, 1, 2, 255]),
    ] {
        let sampled = |icon: IconRef| {
            let page = &presentation.images.textures.pages()[usize::from(icon.page)];
            let row = usize::from(icon.uv[1]) * page.dimensions()[0] as usize;
            let start = (row + usize::from(icon.uv[0])) * 4;
            [3, 7, 11, 15].map(|alpha| page.pixels()[start + alpha])
        };
        let icon = presentation.item_icon(identifier, 0).unwrap();
        assert_eq!(sampled(icon), slot);
        let (held, _) = presentation
            .images
            .session_icons
            .held_sprite(identifier, 0)
            .unwrap();
        assert_eq!(sampled(held), world, "the inventory player's hand");
        let dropped = presentation.resolved_item_sprite(icon, 4).unwrap();
        assert_eq!(
            [3, 7, 11, 15].map(|alpha| dropped.rgba8[alpha]),
            world,
            "drops and frames"
        );
        presentation.set_item_viewmodels(Some(icon), None);
        assert_eq!(
            presentation.hands.held_viewmodel_source,
            Some(held),
            "the fallback first-person hand"
        );
    }
}

// A custom block item with a cube sheet draws as the GUI cube vanilla block items draw, sampling
// the sheet rather than scaling its flat thumbnail; an item without one stays a flat sprite.
#[test]
fn block_sheet_items_draw_the_gui_cube_over_their_thumbnail() {
    use ui::{UiNode, UiNodeId, UiPoint, UiRect, UiVisual};
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    presentation.gui_models.enabled = true;
    let thumbnail = |identifier: &str| SessionIcon {
        identifier: Arc::from(identifier),
        metadata: 0,
        width: 32,
        height: 32,
        rgba8: vec![9; 32 * 32 * 4].into(),
    };
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let icons = Arc::new(SessionIcons {
        icons: vec![thumbnail("test:controller"), thumbnail("test:gem")],
        block_sheets: vec![SessionIcon {
            identifier: Arc::from("test:controller"),
            metadata: 0,
            width,
            height,
            rgba8: vec![255; (width * height * 4) as usize].into(),
        }],
        misses: HashMap::new(),
        ..Default::default()
    });
    observe(&mut presentation, Some(&icons));
    let bounds = UiRect::new(
        UiPoint::new(0.0, 0.0).unwrap(),
        UiPoint::new(16.0, 16.0).unwrap(),
    )
    .unwrap();
    let slot = |icon: IconRef| {
        UiNode::new(UiNodeId::new(1), None, bounds).with_visual(UiVisual::Sprite {
            texture_page: icon.page,
            uv: icon.uv,
            color: [255; 4],
        })
    };
    let controller = presentation.item_icon("test:controller", 0).unwrap();
    let gem = presentation.item_icon("test:gem", 0).unwrap();
    let mut nodes = vec![slot(controller), slot(gem)];
    presentation.apply_gui_models(&mut nodes);
    let UiVisual::Mesh(mesh) = nodes[0].visual() else {
        panic!("a custom cube block item must draw GUI geometry");
    };
    let inside = |[u, v]: [f32; 2], uv: [u16; 4]| {
        u >= f32::from(uv[0])
            && u <= f32::from(uv[2])
            && v >= f32::from(uv[1])
            && v <= f32::from(uv[3])
    };
    assert!(
        mesh.vertices()
            .iter()
            .all(|vertex| !inside(vertex.uv, controller.uv)),
        "the cube samples the sheet, not the thumbnail"
    );
    assert!(matches!(nodes[1].visual(), UiVisual::Sprite { .. }));
    let page = session_page(&presentation);
    let packed = pack(&icons, page).unwrap();
    let prepared = packed.models[&icon_key(controller)].clone();
    install(&mut presentation, Some(&icons), Some(packed));
    assert!(Arc::ptr_eq(
        &prepared,
        &presentation.images.session_icons.models[&icon_key(controller)]
    ));
    let moved = pack(&icons, page.wrapping_add(1)).unwrap();
    install(&mut presentation, Some(&icons), Some(moved));
    let rebased = &presentation.images.session_icons.models[&icon_key(controller)];
    assert!(
        rebased
            .batches()
            .iter()
            .all(|batch| batch.texture_page == page)
    );
}

#[test]
fn large_session_icons_install_without_blocking_later_server_ui_textures() {
    let mut player_runtime = player_state::PlayerState::new(1);

    use super::super::forms::{ServerUiPack, pack_harness, tests::mini_engine_presentation};

    let mut presentation = mini_engine_presentation();
    let static_identity = presentation.images.textures.static_identity();
    let icons = Arc::new(SessionIcons {
        icons: (0..600).map(sprite).collect(),
        block_sheets: Vec::new(),
        misses: HashMap::new(),
        ..Default::default()
    });
    install_landed(&mut presentation, &icons);
    let icon = presentation.item_icon("test:variant", 599).unwrap();
    let page = &presentation.images.textures.pages()[usize::from(icon.page)];
    assert_eq!(
        page.dimensions(),
        [MIN_PAGE_SIDE * 2; 2],
        "session icon references must address the installed enlarged page"
    );
    let pixel =
        ((u32::from(icon.uv[1]) * page.dimensions()[0] + u32::from(icon.uv[0])) * 4) as usize;
    assert_eq!(&page.pixels()[pixel..pixel + 4], &[599u32 as u8; 4]);
    assert_eq!(
        presentation.images.textures.static_identity(),
        static_identity
    );

    let color = [17, 91, 203, 255];
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 8, image::Rgba(color))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let path = "textures/ui/session_icon_upload_witness";
    presentation.set_server_ui_pack(&ServerUiPack {
        textures: vec![(format!("{path}.png"), png.into_inner())],
        ..Default::default()
    });
    let runtime = pack_harness::image_form(
        &mut player_runtime,
        "Image",
        &["Image"],
        vec![Some(protocol::FormButtonImage::Path(path.into()))],
    );
    let nodes = pack_harness::render(&mut presentation, &runtime, [1280, 720], 1.0);
    let server_page =
        presentation.images.textures.dynamic_start() + ui_engine::pages::SERVER_UI_PAGE;
    let uv = nodes
        .iter()
        .find_map(|node| match node.visual() {
            ui::UiVisual::Sprite {
                texture_page, uv, ..
            } if usize::from(*texture_page) == server_page => Some(*uv),
            _ => None,
        })
        .expect("the form draws the server texture");
    let page = &presentation.images.textures.pages()[server_page];
    let pixel = ((u32::from(uv[1]) * page.dimensions()[0] + u32::from(uv[0])) * 4) as usize;
    assert_eq!(
        &page.pixels()[pixel..pixel + 4],
        &color,
        "a large session icon page must not block later server UI uploads"
    );
    assert_eq!(
        presentation.images.textures.static_identity(),
        static_identity
    );
}

#[test]
fn stack_icon_identity_retains_admitted_roles_and_local_frame_override() {
    use assets::item_use::{ItemProjectileRole as Projectile, ItemUseAnimation as Animation};
    for projectile in [Projectile::Arrow, Projectile::Firework] {
        let frame = inventory::crossbow_animation_frame(None, 0, Some(projectile), false);
        assert_eq!(
            UiPresentationRuntime::item_icon_key(
                "fixture:display",
                73,
                Animation::Crossbow,
                projectile,
                None
            ),
            ("minecraft:crossbow_pulling", frame - 1),
        );
        assert_eq!(
            UiPresentationRuntime::item_icon_key(
                "fixture:display",
                73,
                Animation::Crossbow,
                projectile,
                Some(0)
            ),
            ("fixture:display", 73),
        );
    }
    assert_eq!(
        UiPresentationRuntime::item_icon_key(
            "minecraft:crossbow",
            73,
            Animation::Crossbow,
            Projectile::None,
            None
        ),
        ("minecraft:crossbow", 73),
    );
    assert_eq!(
        UiPresentationRuntime::item_icon_key(
            "minecraft:crossbow",
            2,
            Animation::None,
            Projectile::Arrow,
            Some(1)
        ),
        ("minecraft:crossbow", 2),
    );
}

// A registry's worth of icons packs on a worker: the frame keeps the installed set, then installs
// the same placements an inline pack makes once the page lands.
#[test]
fn a_large_icon_set_packs_off_the_frame() {
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let small = Arc::new(SessionIcons {
        icons: vec![sprite(0)],
        ..Default::default()
    });
    observe(&mut presentation, Some(&small));
    let installed = presentation.item_icon("test:variant", 0).unwrap();
    let large = Arc::new(SessionIcons {
        icons: (0..700).map(sprite).collect(),
        ..Default::default()
    });
    let packs = PACKS.with(std::cell::Cell::get);
    observe(&mut presentation, Some(&large));
    assert_eq!(
        PACKS.with(std::cell::Cell::get),
        packs,
        "the frame packed no page"
    );
    assert_eq!(
        presentation.item_icon("test:variant", 0),
        Some(installed),
        "the installed set draws until the page lands"
    );
    install_landed(&mut presentation, &large);
    assert!(Arc::ptr_eq(
        presentation.images.session_icons.source.as_ref().unwrap(),
        &large
    ));
    assert_eq!(PACKS.with(std::cell::Cell::get), packs);
    let page =
        (presentation.images.textures.dynamic_start() + ui_engine::pages::SESSION_ICON_PAGE) as u16;
    let expected = pack(&large, page).unwrap();
    assert_eq!(presentation.images.session_icons.refs, expected.refs);
    assert_eq!(presentation.images.session_icons.page, Some(expected.page));
}

#[test]
fn a_wide_short_hd_icon_packs_on_the_worker() {
    let width = 2048;
    let height = 16;
    let icons = Arc::new(SessionIcons {
        icons: vec![SessionIcon {
            identifier: Arc::from("test:wide_hd"),
            metadata: 0,
            width,
            height,
            rgba8: vec![73; (width * height * 4) as usize].into(),
        }],
        ..Default::default()
    });
    assert!(packed_texels(&icons) < MAX_INLINE_PACK_TEXELS);
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let packs = PACKS.with(std::cell::Cell::get);
    observe(&mut presentation, Some(&icons));
    assert_eq!(
        PACKS.with(std::cell::Cell::get),
        packs,
        "no page is packed on the frame"
    );
    install_landed(&mut presentation, &icons);
    assert_eq!(PACKS.with(std::cell::Cell::get), packs);
    let icon = presentation.item_icon("test:wide_hd", 0).unwrap();
    let page = &presentation.images.textures.pages()[usize::from(icon.page)];
    let side = (width + GUTTER * 2).next_power_of_two();
    assert_eq!(page.dimensions(), [side; 2]);
    assert_eq!(
        [
            u32::from(icon.uv[2] - icon.uv[0]),
            u32::from(icon.uv[3] - icon.uv[1])
        ],
        [width, height]
    );
    let pixel = ((u32::from(icon.uv[1]) * side + u32::from(icon.uv[0])) * 4) as usize;
    assert_eq!(&page.pixels()[pixel..pixel + 4], &[73; 4]);
    let generation = presentation.session_icon_generation();
    let textures = Arc::clone(&presentation.images.textures);
    observe(&mut presentation, Some(&icons));
    assert_eq!(presentation.session_icon_generation(), generation);
    assert!(Arc::ptr_eq(&presentation.images.textures, &textures));
    assert_eq!(PACKS.with(std::cell::Cell::get), packs);
}

#[test]
fn shelf_growth_beyond_the_inline_page_packs_on_the_worker() {
    let icons = Arc::new(SessionIcons {
        icons: (0..200).map(sprite).collect(),
        ..Default::default()
    });
    assert!(packed_texels(&icons) <= MAX_INLINE_PACK_TEXELS);
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let packs = PACKS.with(std::cell::Cell::get);
    install_landed(&mut presentation, &icons);
    assert_eq!(
        PACKS.with(std::cell::Cell::get),
        packs,
        "page growth runs off the frame"
    );
    assert_eq!(
        presentation
            .images
            .session_icons
            .page
            .as_ref()
            .unwrap()
            .dimensions(),
        [MIN_PAGE_SIDE * 2; 2]
    );
    assert_eq!(
        presentation.images.session_icons.refs["test:variant"].len(),
        icons.icons.len()
    );
}

#[test]
fn a_small_icon_still_packs_inline_within_the_allocated_page_limit() {
    let icons = Arc::new(SessionIcons {
        icons: vec![sprite(0)],
        ..Default::default()
    });
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let packs = PACKS.with(std::cell::Cell::get);
    observe(&mut presentation, Some(&icons));
    assert_eq!(PACKS.with(std::cell::Cell::get), packs + 1);
    assert_eq!(
        presentation
            .images
            .session_icons
            .page
            .as_ref()
            .unwrap()
            .dimensions(),
        [MIN_PAGE_SIDE; 2]
    );
}

#[test]
fn review_duplicate_icon_selection_precedes_height_sorting() {
    let first = sprite(0);
    let mut second = sprite(0);
    second.height = 32;
    second.rgba8 = vec![9; 16 * 32 * 4].into();
    let icons = SessionIcons {
        icons: vec![first, second],
        ..Default::default()
    };
    let refs = pack(&icons, 7).unwrap().refs;
    let uv = refs["test:variant"][&0].uv;
    assert_eq!(uv[3] - uv[1], 16);
}

#[test]
fn review_oversized_icons_are_rejected_before_gutter_arithmetic() {
    let invalid = SessionIcon {
        width: u32::MAX,
        height: u32::MAX,
        rgba8: Box::new([]),
        ..sprite(1)
    };
    let icons = SessionIcons {
        icons: vec![invalid, sprite(0)],
        ..Default::default()
    };
    let refs = pack(&icons, 7).unwrap().refs;
    assert!(refs["test:variant"].contains_key(&0));
    assert!(!refs["test:variant"].contains_key(&1));
}

#[test]
fn hd_icon_pixels_reach_inventory_and_world_sprite_consumers() {
    let width = 512;
    let height = 128;
    let pixels = (0..width * height)
        .flat_map(|index| {
            [
                if index % 2 == 0 { 255 } else { 0 },
                (index / width) as u8,
                91,
                255,
            ]
        })
        .collect::<Vec<_>>();
    let icons = Arc::new(SessionIcons {
        icons: vec![SessionIcon {
            identifier: Arc::from("test:hd"),
            metadata: 7,
            width,
            height,
            rgba8: pixels.clone().into(),
        }],
        ..Default::default()
    });
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    install_landed(&mut presentation, &icons);
    let icon = presentation.item_icon("test:hd", 7).unwrap();
    assert_eq!(
        [
            u32::from(icon.uv[2] - icon.uv[0]),
            u32::from(icon.uv[3] - icon.uv[1])
        ],
        [width, height]
    );
    let sprite = presentation
        .item_sprite("test:hd", 7, device_policy().max_side())
        .unwrap();
    assert_eq!([sprite.width, sprite.height], [width, height]);
    assert_eq!(sprite.rgba8, pixels);
}

#[test]
fn wide_short_hd_icons_grow_the_page_for_their_width() {
    let icon = SessionIcon {
        identifier: Arc::from("test:wide"),
        metadata: 0,
        width: 512,
        height: 8,
        rgba8: vec![255; 512 * 8 * 4].into(),
    };
    let packed = pack(
        &SessionIcons {
            icons: vec![icon],
            ..Default::default()
        },
        0,
    )
    .unwrap();
    assert!(packed.page.dimensions()[0] >= 512 + GUTTER * 2);
    assert!(packed.refs.contains_key("test:wide"));
}

#[test]
fn carried_sheets_keep_exact_variants_and_only_fall_back_to_zero() {
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let sheet = |metadata, color| SessionIcon {
        identifier: "test:cube".into(),
        metadata,
        width,
        height,
        rgba8: [color, 50, 80, 255]
            .repeat((width * height) as usize)
            .into(),
    };
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    for variants in [vec![sheet(0, 90), sheet(7, 160)], vec![sheet(7, 160)]] {
        let has_default = variants.len() == 2;
        install_landed(
            &mut presentation,
            &Arc::new(SessionIcons {
                block_sheets: variants,
                ..Default::default()
            }),
        );
        for metadata in [0, 7, 29] {
            let resolved = presentation.session_block_sheet("test:cube", metadata);
            if metadata != 7 && !has_default {
                assert!(resolved.is_none());
                continue;
            }
            let cube = presentation.block_sheet_cube(resolved.unwrap()).unwrap();
            let color = if metadata == 7 { 160 } else { 90 };
            assert!(cube.faces.iter().all(|face| {
                face.as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == [color, 50, 80, 255])
            }));
        }
    }
}

#[test]
fn unshaded_session_cubes_keep_their_baked_thumbnail_and_held_sheet() {
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let mut icons = SessionIcons {
        icons: vec![sprite(0)],
        block_sheets: vec![SessionIcon {
            identifier: Arc::from("test:variant"),
            metadata: 0,
            width,
            height,
            rgba8: vec![255; (width * height * 4) as usize].into(),
        }],
        ..Default::default()
    };
    let packed = pack(&icons, 7).unwrap();
    assert_eq!(block_cubes(&icons, &packed).len(), 1);
    icons.block_material_flags.insert(
        "test:variant".into(),
        assets::MATERIAL_FLAG_DISABLE_FACE_DIMMING,
    );
    assert!(
        block_cubes(&icons, &packed).is_empty(),
        "a shaded mesh must not replace the unshaded icon"
    );
    assert!(packed.refs["test:variant"].contains_key(&0));
    assert!(packed.sheets["test:variant"].contains_key(&0));
}

/// One flat-coloured icon of the given size.
fn flat(identifier: &str, side: u32, color: [u8; 4]) -> SessionIcon {
    SessionIcon {
        identifier: Arc::from(identifier),
        metadata: 0,
        width: side,
        height: side,
        rgba8: color.repeat((side * side) as usize).into(),
    }
}

#[test]
fn icons_past_the_largest_page_shrink_the_largest_instead_of_dropping_small_ones() {
    let side = device_policy()
        .max_side()
        .min(render_model::MAX_UI_TEXTURE_SIDE);
    // Four quarter-page posters fill the page on their own.
    let quarter = side / 2 - GUTTER * 2;
    let mut icons = (0..4)
        .map(|index| {
            flat(
                &format!("fixture:poster_{index}"),
                quarter,
                [200, 10, 10, 255],
            )
        })
        .collect::<Vec<_>>();
    icons.push(flat("fixture:helmet", 32, [10, 200, 10, 255]));
    let packed = pack(
        &SessionIcons {
            icons,
            ..Default::default()
        },
        0,
    )
    .unwrap();
    let helmet = packed.refs["fixture:helmet"][&0];
    assert_eq!(helmet.uv[2] - helmet.uv[0], 32);
    for index in 0..4 {
        let poster = packed.refs[format!("fixture:poster_{index}").as_str()][&0];
        let width = u32::from(poster.uv[2] - poster.uv[0]);
        assert!(width < quarter, "oversized icons give up resolution");
        let texel = ((u32::from(poster.uv[1]) * packed.page.dimensions()[0]
            + u32::from(poster.uv[0]))
            * 4) as usize;
        assert_eq!(&packed.page.pixels()[texel..texel + 4], &[200, 10, 10, 255]);
    }
}

#[test]
fn shrinking_weights_colour_by_coverage() {
    let mut icon = flat("fixture:edge", 2, [0, 0, 0, 0]);
    icon.rgba8[..4].copy_from_slice(&[240, 120, 60, 255]);
    let (size, pixels) = fit::shrink(&icon, 1);
    assert_eq!(size, [1, 1]);
    assert_eq!(pixels, [240, 120, 60, 63]);
}

/// A presentation whose startup catalog holds one icon, for `identifier`.
fn with_startup_icon(identifier: &str) -> UiPresentationRuntime {
    let catalog = assets::RuntimeIconCatalog::decode(
        &assets::encode_icon_catalog(
            [5; 32],
            &[assets::IconSprite {
                width: 1,
                height: 1,
                rgba8: Arc::from([255; 4]),
            }],
            &[assets::IconEntry {
                identifier: identifier.into(),
                metadata: 0,
                sprite: 0,
            }],
        )
        .unwrap(),
    )
    .unwrap();
    UiPresentationRuntime::with_hud_and_icons(
        ui_engine::test_support::fixture_font(),
        crate::test_support::fixture_hud(),
        Arc::new(catalog),
    )
    .unwrap()
}

// World routes prefer a session icon over the block's model, so a redrawn thumbnail must stay
// out of their reach.
#[test]
fn a_redrawn_block_thumbnail_replaces_its_startup_sprite_in_slots_only() {
    let carpet = "minecraft:white_carpet";
    let mut presentation = with_startup_icon(carpet);
    let startup = presentation.startup_item_icon(carpet, 0).unwrap();
    let icons = Arc::new(SessionIcons {
        block_thumbnails: BTreeMap::from([(0, flat(carpet, 32, [210, 40, 30, 255]))]),
        ..Default::default()
    });
    install_landed(&mut presentation, &icons);
    let drawn = presentation.item_icon(carpet, 0).unwrap();
    assert_ne!(drawn, startup);
    assert_eq!(drawn.uv[2] - drawn.uv[0], 32);
    assert_eq!(
        presentation.item_icon(carpet, 3),
        Some(drawn),
        "variants share the startup sprite's replacement"
    );
    assert!(presentation.session_item_icon(carpet, 0).is_none());
    assert_eq!(presentation.startup_item_icon(carpet, 0), Some(startup));
    observe(&mut presentation, None);
    assert_eq!(presentation.item_icon(carpet, 0), Some(startup));
}

#[test]
fn session_icon_lookup_keeps_namespaces_and_explicit_aliases_separate() {
    let mut presentation = with_startup_icon("minecraft:diamond_sword");
    let startup = presentation
        .startup_item_icon("minecraft:diamond_sword", 7)
        .unwrap();
    let icons = Arc::new(SessionIcons {
        icons: vec![
            flat("custom:diamond_sword", 16, [240, 120, 60, 255]),
            flat("diamond_sword", 8, [20, 40, 80, 255]),
        ],
        ..Default::default()
    });
    install_landed(&mut presentation, &icons);
    assert_eq!(
        presentation.item_icon("minecraft:diamond_sword", 7),
        Some(startup)
    );
    assert!(
        presentation
            .session_item_icon("minecraft:diamond_sword", 7)
            .is_none()
    );
    assert!(presentation.item_icon("other:diamond_sword", 0).is_none());
    let custom = presentation.item_icon("custom:diamond_sword", 7).unwrap();
    let alias = presentation.item_icon("diamond_sword", 7).unwrap();
    assert_ne!(custom, alias);
    assert_eq!(alias.uv[2] - alias.uv[0], 8);
    assert_eq!(custom.uv[2] - custom.uv[0], 16);
}
