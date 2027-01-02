//! Session block geometry survives atlas placement and replacement in both hand views.

use super::*;
use client_ui::ui_runtime::presentation::{SessionIcon, SessionIcons};

#[test]
fn custom_content_models_reach_both_hands_and_replace_with_artwork() {
    let (mut runtime, body, mut item) = block_fixture();
    item.identifier = Arc::from("fixture:post");
    item.kind = HeldKind::Other;
    for width in [0.25, 0.5] {
        let mut vertices = textured_cube_vertices(render_model::equipment::blocks::face_rects([
            0.0, 0.0, 1.0, 1.0,
        ]));
        for vertex in &mut vertices {
            vertex.position[0] *= width;
            vertex.position[2] *= width;
        }
        let [w, h] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
        let items = crate::session_assets::SessionItems {
            components: Arc::new(Default::default()),
            icons: Some(Arc::new(SessionIcons {
                block_sheets: vec![SessionIcon {
                    identifier: Arc::clone(&item.identifier),
                    metadata: 0,
                    width: w,
                    height: h,
                    rgba8: vec![255; (w * h * 4) as usize].into(),
                }],
                block_models: BTreeMap::from([(Arc::clone(&item.identifier), vertices.into())]),
                ..Default::default()
            })),
        };
        let staged = StagedSessionIcons::stage(Some(&items)).unwrap();
        let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(staged.rasters());
        runtime.set_session_items(Some(&items), Some(staged), locations);
        let main = runtime
            .first_person_item(&body, &item, ItemAnimationState::default())
            .unwrap();
        let off = runtime.first_person_offhand(&body, &item).unwrap();
        assert_eq!(
            main.presentation.submission.input.rig,
            off.presentation.submission.input.rig
        );
        let input = ActorEquipmentInput {
            main: Some(item.clone()),
            ..Default::default()
        };
        assert_eq!(runtime.layers_for(&body, &input, None).len(), 1);
        let mesh = runtime.take_pending_geometries().pop().unwrap();
        assert_eq!(mesh.vertices.len(), 36);
        for vertex in mesh.vertices.iter() {
            assert!((vertex.position[0].abs() - width / 2.0).abs() < 1e-6);
            assert!((vertex.position[2].abs() - width / 2.0).abs() < 1e-6);
            assert_eq!(vertex.position[1].abs(), 0.5);
            assert!(vertex.uv.iter().all(|uv| (0.0..=1.0).contains(uv)));
        }
    }
    runtime.set_session_items(None, None, Vec::new());
    assert!(
        runtime
            .first_person_item(&body, &item, ItemAnimationState::default())
            .is_none()
    );
}

#[test]
fn held_session_artwork_precedes_startup_carried_cubes() {
    let (mut runtime, _, item) = block_fixture();
    let (base, _, block, _) = runtime.held_mesh(&item, false).unwrap();
    assert!(block);
    for sheet in [false, true] {
        let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
        let icons = SessionIcons {
            icons: vec![SessionIcon {
                identifier: Arc::clone(&item.identifier),
                metadata: 0,
                width: 1,
                height: 1,
                rgba8: Box::new([190, 20, 80, 255]),
            }],
            block_sheets: if sheet {
                vec![SessionIcon {
                    identifier: Arc::clone(&item.identifier),
                    metadata: 0,
                    width,
                    height,
                    rgba8: vec![255; (width * height * 4) as usize].into(),
                }]
            } else {
                vec![]
            },
            ..Default::default()
        };
        let staged = StagedSessionIcons::stage_icons(&icons).unwrap();
        let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(staged.rasters());
        runtime.set_session_items(None, Some(staged), locations);
        let (mesh, _, block, _) = runtime.held_mesh(&item, false).unwrap();
        assert_eq!(
            block, sheet,
            "a session icon without a sheet must be held as a sprite"
        );
        assert_ne!(mesh, base);
    }
    runtime.set_session_items(None, None, Vec::new());
    let (restored, _, block, _) = runtime.held_mesh(&item, false).unwrap();
    assert!(block);
    assert_eq!(restored, base);
}

#[test]
fn session_sprites_and_block_sheets_require_their_declared_identifiers() {
    let (mut runtime, _, _) = block_fixture();
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let icons = SessionIcons {
        icons: [
            ("custom:diamond_sword", [240, 120, 60, 255]),
            ("diamond_sword", [20, 40, 80, 255]),
        ]
        .into_iter()
        .map(|(identifier, color)| SessionIcon {
            identifier: Arc::from(identifier),
            metadata: 0,
            width: 1,
            height: 1,
            rgba8: Box::new(color),
        })
        .collect(),
        block_sheets: vec![SessionIcon {
            identifier: "crate".into(),
            metadata: 0,
            width,
            height,
            rgba8: vec![255; (width * height * 4) as usize].into(),
        }],
        ..Default::default()
    };
    let staged = StagedSessionIcons::stage_icons(&icons).unwrap();
    let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(staged.rasters());
    runtime.set_session_items(None, Some(staged), locations);
    assert!(
        runtime
            .session_sprite("minecraft:diamond_sword", 7, 0)
            .is_none()
    );
    assert!(
        runtime
            .session_sprite("other:diamond_sword", 0, 0)
            .is_none()
    );
    for (identifier, color) in [
        ("custom:diamond_sword", [240, 120, 60, 255]),
        ("diamond_sword", [20, 40, 80, 255]),
    ] {
        let (index, _, _) = runtime.session_sprite(identifier, 7, 0).unwrap();
        assert_eq!(
            runtime.session_sprite_pixels(index).unwrap().rgba8.as_ref(),
            &color
        );
    }
    assert!(runtime.session_held_block("crate", 0, 0).is_some());
    assert!(
        runtime
            .session_held_block("minecraft:crate", 0, 0)
            .is_none()
    );
}

/// Installs `icons` as the session's artwork.
fn install_session_icons(runtime: &mut EquipmentRuntime, icons: SessionIcons) {
    let items = crate::session_assets::SessionItems {
        components: Arc::new(Default::default()),
        icons: Some(Arc::new(icons)),
    };
    let staged = StagedSessionIcons::stage(Some(&items)).unwrap();
    let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(staged.rasters());
    runtime.set_session_items(Some(&items), Some(staged), locations);
}

#[test]
fn held_dials_draw_the_packs_strip_frame_in_both_views() {
    let (mut runtime, _, mut item) = block_fixture();
    item.identifier = Arc::from("minecraft:compass");
    item.kind = HeldKind::Other;
    let strip = assets::icon::dial::dial_strip("minecraft:compass").unwrap();
    install_session_icons(
        &mut runtime,
        SessionIcons {
            icons: (0..inventory::COMPASS_FRAMES)
                .map(|frame| SessionIcon {
                    identifier: strip.frames_identifier.into(),
                    metadata: frame,
                    width: 1,
                    height: 1,
                    rgba8: Box::new([frame as u8 * 7, 20, 80, 255]),
                })
                .collect(),
            ..Default::default()
        },
    );
    let mut shown = Vec::new();
    for frame in [3, 9, 3] {
        runtime.set_dial_frames(inventory::DialFrames {
            compass: Some(frame),
            recovery_compass: None,
            clock: None,
        });
        // The held mesh and the icon mesh both pick the pack's frame, with its dimensions.
        let (mesh, ..) = runtime.held_mesh(&item, true).expect("pack frame mesh");
        assert_eq!(runtime.held_icon_mesh(&item).unwrap().0, mesh);
        assert_eq!(runtime.held_icon_dimensions(&item), Some([1, 1]));
        shown.push(mesh);
    }
    assert_ne!(shown[0], shown[1], "the needle moves between frames");
    assert_eq!(shown[0], shown[2]);
}

/// A new session sprite reuses its predecessor's mesh id, so a full catalog must drop the old
/// mesh rather than draw it with the new artwork.
#[test]
fn a_refused_session_sprite_never_draws_its_predecessors_mesh() {
    let (mut runtime, body, mut item) = block_fixture();
    item.identifier = Arc::from("fixture:gem");
    item.kind = HeldKind::Other;
    let mut hand = render_model::ActorRigFrameBuilder::new([]).unwrap();
    let mut scene = render_scene::ActorRenderScene::default();
    // Installs a square sprite, registers its held mesh, and returns the mesh and its draw.
    let mut hold = |side: u32, hand: &mut render_model::ActorRigFrameBuilder| {
        install_session_icons(
            &mut runtime,
            SessionIcons {
                icons: vec![SessionIcon {
                    identifier: Arc::clone(&item.identifier),
                    metadata: 0,
                    width: side,
                    height: side,
                    rgba8: vec![255; (side * side * 4) as usize].into(),
                }],
                ..Default::default()
            },
        );
        let draw = runtime
            .first_person_item(&body, &item, ItemAnimationState::default())
            .unwrap()
            .presentation
            .submission;
        let meshes = runtime.take_pending_geometries();
        assert_eq!(meshes.len(), 1);
        let mesh = meshes[0].clone();
        crate::actor_publication::geometry::register_geometries(hand, &mut scene, meshes, None);
        assert_eq!(scene.geometry(mesh.id), Some(&mesh));
        (mesh, draw)
    };

    let (old, draw) = hold(1, &mut hand);
    assert!(hand.can_draw_submission(&draw));
    hand.set_vertex_budget(hand.geometry_vertices().len());

    let (new, draw) = hold(2, &mut hand);
    assert_eq!(new.id, old.id);
    assert!(new.vertices.len() > old.vertices.len());
    assert!(!hand.contains_geometry(old.id));
    assert!(!hand.can_draw_submission(&draw));
    assert!(hand.build(0.0, None, [draw]).instances.is_empty());

    let (fitting, draw) = hold(1, &mut hand);
    assert_eq!(hand.geometry(old.id), Some(&fitting));
    assert_eq!(hand.build(0.0, None, [draw]).instances.len(), 1);
}

#[test]
fn faint_texels_of_a_cut_out_icon_are_holes_in_the_hand() {
    let icon = |identifier: &str| SessionIcon {
        identifier: identifier.into(),
        metadata: 0,
        width: 4,
        height: 1,
        rgba8: [0, 1, 2, 255]
            .into_iter()
            .flat_map(|alpha| [90, 60, 30, alpha])
            .collect(),
    };
    let icons = SessionIcons {
        icons: vec![icon("test:gun"), icon("test:dyed")],
        cut_out: [Arc::from("test:gun")].into(),
        ..Default::default()
    };
    let staged = StagedSessionIcons::stage_icons(&icons).unwrap();
    let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(staged.rasters());
    let (mut runtime, _, _) = block_fixture();
    runtime.set_session_items(None, Some(staged), locations);
    for (identifier, expected) in [
        ("test:gun", [0, 0, 255, 255]),
        ("test:dyed", [0, 1, 2, 255]),
    ] {
        let (index, _, _) = runtime.session_sprite(identifier, 0, 0).unwrap();
        let sprite = runtime.session_sprite_pixels(index).unwrap();
        assert!(sprite.rgba8.iter().skip(3).step_by(4).eq(&expected));
    }
}

#[test]
fn legacy_color_aux_session_lookups_use_the_colored_sibling() {
    let (mut runtime, _, _) = block_fixture();
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let sheet = |identifier: &str, color: [u8; 4]| SessionIcon {
        identifier: identifier.into(),
        metadata: 0,
        width,
        height,
        rgba8: color.repeat((width * height) as usize).into_boxed_slice(),
    };
    let sprite = |identifier: &str, color: [u8; 4]| SessionIcon {
        identifier: identifier.into(),
        metadata: 0,
        width: 1,
        height: 1,
        rgba8: Box::new(color),
    };
    let white = "minecraft:white_stained_glass_pane";
    let magenta = "minecraft:magenta_stained_glass_pane";
    let icons = SessionIcons {
        icons: vec![
            sprite(white, [240, 240, 240, 255]),
            sprite(magenta, [190, 20, 80, 255]),
        ],
        block_sheets: vec![
            sheet(white, [240, 240, 240, 255]),
            sheet(magenta, [190, 20, 80, 255]),
        ],
        ..Default::default()
    };
    let staged = StagedSessionIcons::stage_icons(&icons).unwrap();
    let (_, locations) = ActorArtworkPages::default().with_equipment_rasters(staged.rasters());
    runtime.set_session_items(None, Some(staged), locations);
    let (white_sheet, ..) = runtime.session_held_block(white, 0, 0).unwrap();
    assert_eq!(
        runtime.session_sprite_pixels(white_sheet).unwrap().rgba8[..4],
        [240, 240, 240, 255]
    );
    let (magenta_sheet, ..) = runtime.session_held_block(white, 2, 0).unwrap();
    assert_eq!(
        runtime.session_sprite_pixels(magenta_sheet).unwrap().rgba8[..4],
        [190, 20, 80, 255]
    );
    let (magenta_sprite, ..) = runtime.session_sprite(white, 2, 0).unwrap();
    assert_eq!(
        runtime.session_sprite_pixels(magenta_sprite).unwrap().rgba8[..4],
        [190, 20, 80, 255]
    );
}

#[test]
fn legacy_color_aux_held_block_entity_uses_the_colored_sibling() {
    let (mut runtime, _, mut item) = block_fixture();
    item.identifier = Arc::from("minecraft:white_shulker_box");
    item.metadata = 2;
    item.kind = HeldKind::Other;
    let location = ActorArtworkLocation {
        page: 0,
        layer: 0,
        pose_mode: assets::ActorPoseMode::CompiledLiteral,
        multitexture: None,
    };
    let insert = |runtime: &mut EquipmentRuntime, identifier: &str, rig| {
        runtime.block_entities.held.models.insert(
            HeldBlockEntity::from_item(identifier).unwrap(),
            (rig, location, [1.0; 2]),
        );
    };
    let magenta_rig = equipment_rig_id(0);
    let white_rig = equipment_rig_id(1);
    insert(&mut runtime, "minecraft:magenta_shulker_box", magenta_rig);
    insert(&mut runtime, "minecraft:white_shulker_box", white_rig);

    item.variant.block_runtime_id = 0;
    let (rig, ..) = runtime.held_mesh(&item, false).unwrap();
    assert_eq!(rig, magenta_rig);

    item.variant.block_runtime_id = 7;
    let (rig, ..) = runtime.held_mesh(&item, false).unwrap();
    assert_eq!(rig, white_rig);
}
