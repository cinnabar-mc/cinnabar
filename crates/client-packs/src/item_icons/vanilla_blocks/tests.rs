use super::*;
use assets::{
    BlockOverlay, BlockVisual, Material, ModelQuad, ModelTemplate, NO_ANIMATION, TextureRef,
};
use block_overlay::{CarriedBlock, OverlayGaps};

/// Original cube and half-height model fixtures share the same texture contract.
fn block(model: bool) -> RuntimeAssets {
    let diagnostic = RuntimeAssets::diagnostic();
    let quads = assets::BlockFace::ALL.map(|face| {
        let (corners, uvs) = assets::gui_item::cube_face(face);
        ModelQuad {
            positions: corners.map(|point| {
                [
                    (point[0] * 256.0) as i16,
                    (point[1] * 128.0) as i16,
                    (point[2] * 256.0) as i16,
                ]
            }),
            uvs: uvs.map(|uv| uv.map(|value| (value * 4096.0) as u16)),
            material: 0,
            flags: face.model_quad_face_id(),
        }
    });
    let overlay = BlockOverlay {
        visuals: vec![BlockVisual {
            faces: [0; 6],
            flags: if model {
                assets::BlockFlags::empty()
            } else {
                assets::BlockFlags::CUBE_GEOMETRY
            },
            kind: if model {
                VisualKind::Model
            } else {
                VisualKind::Cube
            },
            support: assets::VisualSupport::Exact,
            contributor_role: assets::ContributorRole::Primary,
            model_template: if model { 0 } else { assets::NO_MODEL_TEMPLATE },
            animation: NO_ANIMATION,
            variant: 0,
            native_material: assets::native_material::NativeMaterialFacts::Unresolved,
            destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
        }],
        light_properties: vec![assets::LightProperties::OPAQUE_DARK],
        materials: vec![Material {
            texture: TextureRef::new(1, 0).unwrap(),
            ..Material::unvaried()
        }],
        model_templates: if model {
            vec![ModelTemplate {
                quad_start: 0,
                quad_count: quads.len() as u32,
                flags: 0,
            }]
        } else {
            vec![]
        },
        model_quads: if model { quads.into() } else { vec![] },
        textures: vec![diagnostic.texture_array().clone()],
        ..Default::default()
    };
    diagnostic.with_block_overlay(1, &overlay).unwrap()
}

/// Only the optional carried art changes; the slab's geometry comes from the base.
fn textures() -> CompiledBlockOverlay {
    let mut texture = RuntimeAssets::diagnostic().texture_array().clone();
    for mip in &mut texture.mips {
        mip.rgba8 = [80, 150, 220, 255]
            .repeat((mip.size * mip.size) as usize)
            .into();
    }
    CompiledBlockOverlay {
        overlay: BlockOverlay {
            materials: vec![
                Material::unvaried(),
                Material {
                    texture: TextureRef::new(1, 0).unwrap(),
                    ..Material::unvaried()
                },
            ],
            textures: vec![texture],
            ..Default::default()
        },
        gaps: OverlayGaps::default(),
        vanilla_carried: vec![CarriedBlock {
            visual: 1,
            faces: [1; 6],
        }],
    }
}

#[test]
fn model_routes_never_publish_rebound_inventory_or_held_art() {
    let base = block(true);
    let mut output = BlockIcons::default();
    let route = Route {
        identifier: "minecraft:fixture_slab".into(),
        metadata: 7,
        visual: 1,
    };
    append_routes(&base, &textures(), &mut output, &[route]);
    assert!(output.icons.is_empty());
    assert!(output.block_sheets.is_empty());
}

#[test]
fn plain_cube_routes_publish_both_thumbnail_and_held_sheet() {
    let mut output = BlockIcons::default();
    let route = Route {
        identifier: "minecraft:fixture_cube".into(),
        metadata: 7,
        visual: 1,
    };
    append_routes(&block(false), &textures(), &mut output, &[route]);
    assert_eq!(output.icons.len(), 1);
    assert_eq!(output.block_sheets.len(), 1);
    assert_eq!(output.icons[0].metadata, 7);
    assert_eq!(output.block_sheets[0].metadata, 7);
}

#[test]
fn hd_carried_sheets_survive_session_publication_without_thumbnails() {
    let mut compiled = textures();
    let side = 256;
    let color = [80, 150, 220, 255];
    compiled.overlay.textures.first_mut().unwrap().mips =
        assets::build_legacy_terrain_mip_chain(&color.repeat((side * side) as usize), side)
            .unwrap()
            .into();
    let mut output = BlockIcons::default();
    let route = Route {
        identifier: "minecraft:fixture_cube".into(),
        metadata: 7,
        visual: 1,
    };
    append_routes(&block(false), &compiled, &mut output, &[route]);
    assert_eq!(output.icons.len(), 1, "HD art keeps its thumbnail");
    output.icons.clear();
    assert!(output.misses.is_empty());
    assert_eq!(output.block_sheets.len(), 1);
    let expected = output.block_sheets[0].rgba8.clone();
    let icons = super::super::compile_session_icons(
        &super::super::tests::view(),
        &[("minecraft:fixture_cube".into(), "test:gem".into())],
        output,
    )
    .unwrap();
    assert!(icons.icons.is_empty());
    assert!(icons.misses.is_empty());
    assert_eq!(icons.block_sheets.len(), 1);
    assert_eq!(icons.block_sheets[0].metadata, 7);
    assert_eq!(icons.block_sheets[0].rgba8, expected);
    assert_eq!(icons.block_material_flags["minecraft:fixture_cube"], 0);
}

#[test]
fn full_thumbnail_capacity_does_not_discard_available_carried_sheets() {
    let mut output = BlockIcons {
        icons: (0..MAX_SESSION_ICONS)
            .map(|_| SessionIcon {
                identifier: "test:other".into(),
                metadata: 0,
                width: 1,
                height: 1,
                rgba8: vec![255; 4].into(),
            })
            .collect(),
        ..Default::default()
    };
    let route = Route {
        identifier: "minecraft:fixture_cube".into(),
        metadata: 7,
        visual: 1,
    };
    append_routes(&block(false), &textures(), &mut output, &[route]);
    assert_eq!(output.icons.len(), MAX_SESSION_ICONS);
    assert_eq!(output.block_sheets.len(), 1);
    assert_eq!(output.block_sheets[0].metadata, 7);
}

/// A startup carrier whose only state is a half-height block textured `color`.
fn shaped_carrier(color: [u8; 4]) -> RuntimeAssets {
    let quads = assets::BlockFace::ALL.map(|face| {
        let (corners, uvs) = assets::gui_item::cube_face(face);
        let mut quad = ModelQuad {
            positions: corners.map(|[x, y, z]| [x * 256.0, y * 128.0, z * 256.0].map(|v| v as i16)),
            uvs: uvs.map(|uv| uv.map(|value| (value * 4096.0) as u16)),
            material: 1,
            flags: face.model_quad_face_id(),
        };
        // Carrier model faces start at their smallest corner.
        let start = (0..4).min_by_key(|&corner| quad.positions[corner]).unwrap();
        quad.positions.rotate_left(start);
        quad.uvs.rotate_left(start);
        quad
    });
    let compiled = assets::CompiledAssets {
        visuals: Box::new([BlockVisual {
            faces: [1; 6],
            flags: assets::BlockFlags::empty(),
            kind: VisualKind::Model,
            support: assets::VisualSupport::Exact,
            contributor_role: assets::ContributorRole::Primary,
            model_template: 0,
            animation: NO_ANIMATION,
            variant: 0,
            native_material: assets::native_material::NativeMaterialFacts::Unresolved,
            destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
        }]),
        light_properties: Box::new([assets::LightProperties::OPAQUE_DARK]),
        hashed: Box::new([]),
        materials: Box::new([
            Material::unvaried(),
            Material {
                texture: TextureRef::new(0, 1).unwrap(),
                ..Material::unvaried()
            },
        ]),
        model_templates: Box::new([ModelTemplate {
            quad_start: 0,
            quad_count: quads.len() as u32,
            flags: 0,
        }]),
        model_quads: Box::new(quads),
        animations: Box::new([]),
        animation_frames: Box::new([]),
        texture_pages: Box::new([assets::TexturePage::new(assets::TextureArray {
            layers: 2,
            mips: [16, 8, 4, 2, 1]
                .map(|size: u32| assets::TextureMip {
                    size,
                    rgba8: color.repeat((size * size * 2) as usize).into(),
                })
                .into(),
        })]),
        biomes: assets::CompiledBiomeAssets::diagnostic(),
        provenance: assets::BlobProvenance {
            source_manifest_sha256: [1; 32],
            block_registry_sha256: [2; 32],
            light_registry_sha256: [3; 32],
            biome_registry_sha256: [4; 32],
        },
    };
    RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap()
}

/// A pack that paints the shaped block `color` at `side` px, and `base` with it applied.
fn apply_pack(
    base: &RuntimeAssets,
    side: u32,
    color: [u8; 4],
) -> (resource_pack::LayeredPackView, RuntimeAssets) {
    let keys = assets::material_keys::MaterialKeys::from_entries([(1, "wool_colored_red")])
        .with_aliases([("wool_colored_red", "textures/blocks/wool_colored_red")]);
    let pack = super::super::tests::view_with(vec![(
        "textures/blocks/wool_colored_red.png",
        block_overlay::test_support::png(side, side, |_, _| color),
    )]);
    let compiled = block_overlay::compile_block_overlay(
        &pack,
        &protocol::CustomBlocks::default(),
        false,
        Some(&keys),
        2048,
        Some(base),
    )
    .expect("the pack replaces a vanilla texture");
    let world = base
        .with_block_overlay(base.visual_count() as u32, &compiled.overlay)
        .unwrap();
    (pack, world)
}

// A pack's carpet, slab or stair art reached the hand and the world but never the slot.
#[test]
fn a_pack_texture_redraws_the_startup_thumbnail_of_a_shaped_block() {
    let base = shaped_carrier([20, 80, 200, 255]);
    let shown = assets::BlockVisualId(0);
    let models = [IconBlockModel {
        sprite: 5,
        visual: shown,
        held_sprite: None,
    }];
    assert!(
        thumbnails(&base, &models).is_empty(),
        "unchanged art keeps its startup thumbnail"
    );
    let color = [210, 40, 30, 255];
    let expected = pack_entity_compiler::world_block_icon(&shaped_carrier(color), shown).unwrap();
    for side in [16, 256] {
        let (pack, world) = apply_pack(&base, side, color);
        let drawn = thumbnails(&world, &models);
        assert_eq!(
            drawn[&5].rgba8.as_ref(),
            expected.rgba8.as_ref(),
            "{side} px art"
        );

        let icons = super::super::compile_session_icons(
            &pack,
            &[],
            BlockIcons {
                thumbnails: drawn,
                ..Default::default()
            },
        )
        .expect("redrawn thumbnails alone still publish");
        assert_eq!(icons.block_thumbnails.len(), 1);
        assert!(
            icons.icons.is_empty() && icons.block_sheets.is_empty(),
            "held and dropped blocks keep their model"
        );
    }
}

// A pack redraw replaced the chiseled bookshelf's GUI-only front with a plain side.
#[test]
fn a_pack_texture_keeps_the_startup_thumbnail_of_a_block_with_a_gui_sheet() {
    let shown = assets::BlockVisualId(0);
    let (_, world) = apply_pack(&shaped_carrier([20, 80, 200, 255]), 16, [210, 40, 30, 255]);
    let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE;
    let sprites = [(32, 32), (width, height)].map(|(width, height)| assets::IconSprite {
        width,
        height,
        rgba8: vec![255_u8; usize::from(width) * usize::from(height) * 4].into(),
    });
    let models = [IconBlockModel {
        sprite: 0,
        visual: shown,
        held_sprite: None,
    }];
    let redrawn = |gui_sheets: &[assets::IconBlockSheet]| {
        let bytes = assets::encode_icon_catalog_with_gui_cube_sheets(
            [1; 32],
            &sprites,
            &[],
            &[],
            &models,
            &[],
            gui_sheets,
        )
        .unwrap();
        let icons = RuntimeIconCatalog::decode(&bytes).unwrap();
        thumbnails(&world, &redrawable_models(&icons))
    };
    assert!(
        redrawn(&[]).contains_key(&0),
        "without a GUI sheet the pack redraws the thumbnail"
    );
    let sheet = assets::IconBlockSheet {
        visual: shown,
        sprite: 1,
    };
    assert!(
        redrawn(&[sheet]).is_empty(),
        "GUI-only art keeps its startup thumbnail"
    );
}

#[test]
fn held_flipbook_survives_a_pack_replacing_a_vanilla_cube() {
    let mut compiled = textures();
    let overlay = &mut compiled.overlay;
    let mut second = overlay.textures[0].clone();
    for mip in &mut second.mips {
        mip.rgba8.fill(91);
    }
    overlay.textures.push(second);
    overlay.materials[1].animation = 0;
    overlay.animations.push(assets::Animation {
        frame_start: 0,
        frame_count: 2,
        ticks_per_frame: 5,
        atlas_index: 0,
        atlas_tile_variant: 0,
        replicate: 1,
        flags: 0,
    });
    overlay.animation_frames = vec![
        TextureRef::new(1, 0).unwrap(),
        TextureRef::new(2, 0).unwrap(),
    ];
    let route = Route {
        identifier: "minecraft:fixture_cube".into(),
        metadata: 0,
        visual: 1,
    };
    let mut output = BlockIcons::default();
    append_routes(&block(false), &compiled, &mut output, &[route]);
    let icons =
        super::super::compile_session_icons(&super::super::tests::view(), &[], output).unwrap();
    let track = &icons.block_animations["minecraft:fixture_cube"].tracks[0];
    assert_eq!(track.animation.ticks_per_frame, 5);
    assert_eq!(track.tiles[&track.frames[1]][0], 91);
    assert_eq!(icons.block_sheets[0].rgba8[0], 80);
}
