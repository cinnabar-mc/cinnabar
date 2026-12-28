use serde_json::{Value, json};

use super::*;

const COLORS: [(&str, [u8; 4]); 9] = [
    ("west", [10, 0, 0, 255]),
    ("east", [20, 0, 0, 255]),
    ("down", [30, 0, 0, 255]),
    ("up", [40, 0, 0, 255]),
    ("north", [50, 0, 0, 255]),
    ("south", [60, 0, 0, 255]),
    ("side", [70, 0, 0, 255]),
    ("brick", [80, 0, 0, 255]),
    ("other", [90, 0, 0, 255]),
];

/// Material flags of a visual's top face.
fn top_flags(compiled: &crate::CompiledBlockOverlay) -> u32 {
    let overlay = &compiled.overlay;
    overlay.materials[overlay.visuals[0].faces[BlockFace::Up as usize] as usize].flags
}

#[test]
fn legacy_texture_bindings_apply_to_geometryless_blocks_with_auto_materials() {
    // Servers may add an automatic material_instances component to an otherwise
    // geometryless custom block. The legacy blocks.json entry still owns that
    // visual path and must replace the generated material key.
    let view = legacy_view(&[json!({"test:brick": {"textures": "brick"}})]);
    let blocks = CustomBlocks {
        blocks: vec![block(
            "test:brick",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    materials: materials("missing"),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    };
    let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
    assert_eq!(compiled.gaps.missing_textures, 0);
    assert_eq!(compiled.overlay.visuals[0].kind, VisualKind::Cube);
    assert!(
        compiled.overlay.visuals[0]
            .faces
            .into_iter()
            .all(|face| face != 0)
    );
    assert_eq!(face_color(&compiled.overlay, 0, BlockFace::Up), COLORS[7].1);
    assert_eq!(
        top_flags(&compiled) & assets::MATERIAL_FLAG_NORMAL_DIMMING,
        0,
        "an ordinary cube keeps the ordinary face shades"
    );
}

#[test]
fn geometry_component_keeps_terrain_texture_materials() {
    let view = legacy_view(&[json!({"test:brick": {"textures": "other"}})]);
    let blocks = CustomBlocks {
        blocks: vec![block(
            "test:brick",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    geometry: Some("minecraft:geometry.full_block".into()),
                    materials: materials("brick"),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    };
    let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
    assert_eq!(compiled.gaps.missing_textures, 0);
    assert_eq!(face_color(&compiled.overlay, 0, BlockFace::Up), COLORS[7].1);
    assert_ne!(
        top_flags(&compiled) & assets::MATERIAL_FLAG_NORMAL_DIMMING,
        0
    );
}

#[test]
fn builtin_full_block_geometry_without_materials_uses_legacy_textures() {
    // Servers auto-add the built-in full-block geometry to legacy cube blocks
    // whose definitions carry no material_instances, or an empty materials
    // table; their textures still come from the pack's blocks.json entry.
    for geometry in [
        "minecraft:geometry.full_block",
        "minecraft:geometry.full_block_v1",
    ] {
        for materials in [None, Some(Box::default())] {
            let case = format!("{geometry} {materials:?}");
            let view = legacy_view(&[json!({"test:brick": {"textures": {
                "up": "up", "down": "down", "side": "side"
            }}})]);
            let blocks = CustomBlocks {
                blocks: vec![block(
                    "test:brick",
                    1,
                    CustomBlockVisuals {
                        base: CustomVisualComponents {
                            geometry: Some(geometry.into()),
                            materials,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )]
                .into(),
                ..Default::default()
            };
            let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
            assert_eq!(compiled.gaps.missing_textures, 0, "{case}");
            assert_eq!(compiled.overlay.visuals[0].kind, VisualKind::Cube, "{case}");
            assert!(
                compiled.overlay.visuals[0]
                    .faces
                    .into_iter()
                    .all(|face| face != 0),
                "{case}"
            );
            assert_eq!(
                face_color(&compiled.overlay, 0, BlockFace::Up),
                COLORS[3].1,
                "{case}"
            );
            assert_eq!(
                face_color(&compiled.overlay, 0, BlockFace::Down),
                COLORS[2].1,
                "{case}"
            );
            assert_eq!(
                face_color(&compiled.overlay, 0, BlockFace::North),
                COLORS[6].1,
                "{case}"
            );
        }
    }
}

/// Custom identifiers keep their namespace; only vanilla identifiers have a bare alias.
#[test]
fn legacy_texture_bindings_do_not_alias_unrelated_custom_namespaces() {
    let view = legacy_view(&[json!({
        "brick": {"textures": "brick"},
        "test:brick": {"textures": "other"},
        "other:brick": {"textures": "up"}
    })]);
    let bindings = super::super::legacy::TextureBindings::new(&view);
    for (name, expected) in [
        ("test:brick", "other"),
        ("other:brick", "up"),
        ("missing:brick", "down"),
        ("minecraft:brick", "brick"),
        ("brick", "brick"),
    ] {
        let mut components = CustomVisualComponents {
            materials: materials("down"),
            ..Default::default()
        };
        bindings.apply(name, &mut components);
        assert_eq!(
            components.materials.as_ref().unwrap()[0].texture.as_ref(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn applying_legacy_textures_prefers_pack_layer_then_spelling() {
    let qualified = json!({"minecraft:bedrock":{"textures":"brick"}});
    let bare = json!({"bedrock":{"textures":"other"}});
    let same_layer =
        json!({"minecraft:bedrock":{"textures":"brick"}, "bedrock":{"textures":"other"}});
    for (view, name, expected) in [
        (
            legacy_view(&[qualified, bare]),
            "minecraft:bedrock",
            "other",
        ),
        (legacy_view(&[same_layer]), "minecraft:bedrock", "brick"),
        (
            legacy_view(&[
                json!({"minecraft:sea_lantern":{"textures":"brick"}}),
                json!({"seaLantern":{"textures":"other"}}),
            ]),
            "minecraft:sea_lantern",
            "other",
        ),
    ] {
        let bindings = super::super::legacy::TextureBindings::new(&view);
        let mut components = CustomVisualComponents::default();
        assert!(bindings.apply(name, &mut components));
        assert_eq!(components.materials.unwrap()[0].texture.as_ref(), expected);
    }
}

#[test]
fn unqualified_custom_blocks_use_only_their_exact_texture_key() {
    let view = legacy_view(&[
        json!({"sea_lantern":{"textures":"brick"}}),
        json!({"seaLantern":{"textures":"other"}}),
    ]);
    let blocks = empty_definitions(&["sea_lantern"]);
    assert_eq!(blocks.blocks.len(), 1);
    for hashed in [false, true] {
        let compiled = compile_block_overlay(&view, &blocks, hashed, None).unwrap();
        assert_eq!(face_color(&compiled.overlay, 0, BlockFace::Up), COLORS[7].1);
    }
    let bindings = super::super::legacy::TextureBindings::new(&view);
    assert_eq!(
        bindings.texture("minecraft:sea_lantern", "sea_lantern", 0, false),
        Some("other")
    );
}

fn legacy_view(layers: &[Value]) -> LayeredPackView {
    let archives = layers
        .iter()
        .enumerate()
        .rev()
        .map(|(index, blocks)| {
            let id = format!("00000000-0000-0000-0000-{:012}", index + 1);
            let manifest = json!({"format_version":2,"header":{"uuid":id,"version":[1,0,0]},
            "modules":[{"type":"resources"}]})
            .to_string();
            let terrain = json!({"texture_data":COLORS.into_iter().map(|(key, _)| {
            (key.to_owned(), json!({"textures":format!("textures/blocks/{key}")}))
        }).collect::<serde_json::Map<_, _>>()})
            .to_string();
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (path, bytes) in [
                ("manifest.json", manifest.into_bytes()),
                ("blocks.json", blocks.to_string().into_bytes()),
                ("textures/terrain_texture.json", terrain.into_bytes()),
                ("models/blocks/gen.geo.json", GEOMETRY.as_bytes().to_vec()),
            ] {
                writer
                    .start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(&bytes).unwrap();
            }
            for (key, color) in COLORS {
                writer
                    .start_file(
                        format!("textures/blocks/{key}.png"),
                        zip::write::SimpleFileOptions::default(),
                    )
                    .unwrap();
                writer.write_all(&png(2, 2, |_, _| color)).unwrap();
            }
            protocol::ResourcePackArchive::unencrypted(
                id.parse().unwrap(),
                "1.0.0".into(),
                String::new(),
                writer.finish().unwrap().into_inner(),
            )
        })
        .collect();
    LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(archives),
    ))
}

fn empty_definitions(names: &[&str]) -> CustomBlocks {
    const EMPTY_NBT: &[u8] = &[10, 0, 0];
    CustomBlocks::from_definitions(names.iter().map(|&name| (name, EMPTY_NBT)))
}

fn face_color(overlay: &assets::BlockOverlay, block: usize, face: BlockFace) -> [u8; 4] {
    let material = overlay.materials[overlay.visuals[block].faces[face as usize] as usize];
    let page = overlay.textures.first().unwrap();
    let mip = &page.mips[0];
    let start = material.texture.layer() as usize * (mip.size * mip.size * 4) as usize;
    mip.rgba8[start..start + 4].try_into().unwrap()
}

#[test]
fn legacy_texture_bindings_resolve_identical_empty_component_blocks() {
    let view = legacy_view(&[json!({
        "test:brick":{"textures":"brick"}, "test:other":{"textures":"other"}
    })]);
    let blocks = empty_definitions(&["test:brick", "test:other"]);
    assert_eq!(blocks.blocks.len(), 2);
    assert_eq!(blocks.blocks[0].visual.base, blocks.blocks[1].visual.base);
    for hashed in [false, true] {
        let compiled = compile_block_overlay(&view, &blocks, hashed, None).unwrap();
        assert_eq!(compiled.gaps.missing_textures, 0);
        let session = RuntimeAssets::diagnostic()
            .with_block_overlay(1, &compiled.overlay)
            .unwrap();
        for (index, block) in blocks.blocks.iter().enumerate() {
            let hash = block.hashed_states()[0].hash;
            assert_eq!(compiled.overlay.hashes[index], Some(hash));
            let resolved = session.resolve(NetworkIdMode::Sequential, index as u32 + 1);
            assert_eq!(resolved.kind(), VisualKind::Cube);
            assert!(
                compiled.overlay.visuals[index]
                    .faces
                    .into_iter()
                    .all(|face| face != 0)
            );
            assert_eq!(
                session
                    .resolve(NetworkIdMode::Hashed, hash)
                    .face(BlockFace::Up)
                    .material_id(),
                resolved.face(BlockFace::Up).material_id()
            );
            assert_eq!(compiled.overlay.light_properties[index].filter(), 15);
            let color = if block.name.as_ref() == "test:brick" {
                COLORS[7].1
            } else {
                COLORS[8].1
            };
            assert_eq!(face_color(&compiled.overlay, index, BlockFace::Up), color);
        }
    }
}

#[test]
fn legacy_texture_bindings_keep_scalar_three_and_six_face_layouts() {
    let blocks = empty_definitions(&["test:brick"]);
    for (textures, expected) in [
        (json!("brick"), [COLORS[7].1; 6]),
        (
            json!({"up":"up", "down":"down", "side":"side"}),
            [
                COLORS[6].1,
                COLORS[6].1,
                COLORS[2].1,
                COLORS[3].1,
                COLORS[6].1,
                COLORS[6].1,
            ],
        ),
        (
            json!({"west":"west", "east":"east", "down":"down", "up":"up", "north":"north", "south":"south"}),
            COLORS[..6]
                .iter()
                .map(|(_, color)| *color)
                .collect::<Vec<_>>()
                .try_into()
                .unwrap(),
        ),
    ] {
        let view = legacy_view(&[json!({"test:brick":{"textures":textures}})]);
        let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
        assert_eq!(compiled.gaps.missing_textures, 0);
        for (face, color) in [
            BlockFace::West,
            BlockFace::East,
            BlockFace::Down,
            BlockFace::Up,
            BlockFace::North,
            BlockFace::South,
        ]
        .into_iter()
        .zip(expected)
        {
            assert_eq!(face_color(&compiled.overlay, 0, face), color);
        }
    }
}

#[test]
fn legacy_texture_bindings_merge_valid_layers_and_skip_invalid_lists() {
    let blocks = empty_definitions(&["test:brick"]);
    let lower = json!({"test:brick":{"textures":"brick"}});
    for (higher, color) in [
        (json!({"test:brick":{"textures":"other"}}), COLORS[8].1),
        (json!({"test:brick":{"sound":"stone"}}), COLORS[7].1),
        (json!({"test:brick":{"textures":{"up":"up"}}}), COLORS[7].1),
        (
            json!({"test:brick":{"textures":{"up":"up","down":"down","side":"side","extra":"other"}}}),
            COLORS[7].1,
        ),
        (json!({"test:brick":{"textures":false}}), COLORS[7].1),
    ] {
        let view = legacy_view(&[lower.clone(), higher]);
        let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
        assert_eq!(face_color(&compiled.overlay, 0, BlockFace::Up), color);
    }
}

#[test]
fn legacy_texture_bindings_preserve_explicit_component_visuals() {
    let view = legacy_view(&[json!({"test:brick":{"textures":"other"}})]);
    let blocks = CustomBlocks {
        blocks: vec![block(
            "test:brick",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    geometry: Some("geometry.gen".into()),
                    materials: materials("brick"),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    };
    let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
    assert_eq!(compiled.overlay.visuals[0].kind, VisualKind::Model);
    assert_eq!(face_color(&compiled.overlay, 0, BlockFace::Up), COLORS[7].1);
}

#[test]
fn legacy_inherited_block_models_publish_parent_faces() {
    let document = serde_json::json!({"format_version":"1.8.0",
        "geometry.base":{"texturewidth":32,"textureheight":32,"bones":[{"name":"root","cubes":[{"origin":[-8,0,-8],"size":[16,16,16],"uv":[0,0]}]}]},
        "geometry.gen:geometry.base":{"bones":[]}
    });
    let view = view_with_geometry(&serde_json::to_vec(&document).unwrap());
    let compiled = compile_block_overlay(
        &view,
        &CustomBlocks {
            blocks: [generator()].into(),
            ..Default::default()
        },
        false,
        None,
    )
    .unwrap();
    assert_eq!(compiled.gaps.missing_geometry, 0);
    for visual in &compiled.overlay.visuals {
        assert_eq!(visual.kind, VisualKind::Model);
        let template = compiled.overlay.model_templates[visual.model_template as usize];
        assert_eq!(template.quad_count, 6);
    }
}
