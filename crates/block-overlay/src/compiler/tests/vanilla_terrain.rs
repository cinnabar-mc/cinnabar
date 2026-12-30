use super::*;
use assets::Material;
use assets::material_keys::{BlockTextureSource, MaterialKeys, MaterialTextureSource};
use serde_json::{Value, json};

/// One pack's terrain catalog, blocks catalog, and flat-colour rasters by path.
type PackLayer<'a> = (Value, Value, Vec<(&'a str, [u8; 4])>);

/// Packs contain only original tiny catalogs and flat color rasters.
fn stack(layers: &[PackLayer<'_>]) -> LayeredPackView {
    let archives = layers.iter().enumerate().rev().map(|(index, (terrain, blocks, colors))| {
        let id = format!("00000000-0000-0000-0000-{:012}", index + 1);
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let manifest = json!({"format_version":2,"header":{"uuid":id,"version":[1,0,0]},"modules":[{"type":"resources"}]}).to_string();
        for (path, bytes) in [("manifest.json", manifest.into_bytes()),
            ("textures/terrain_texture.json", terrain.to_string().into_bytes()),
            ("blocks.json", blocks.to_string().into_bytes())] {
            writer.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(&bytes).unwrap();
        }
        for &(path, color) in colors {
            writer.start_file(format!("{path}.png"), zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(&png(16, 16, |_, _| color)).unwrap();
        }
        protocol::ResourcePackArchive::unencrypted(id.parse().unwrap(), "1.0.0".into(), String::new(), writer.finish().unwrap().into_inner())
    }).collect();
    LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(archives),
    ))
}

/// Two block states keep different material ids even when they share one terrain key.
fn base() -> RuntimeAssets {
    base_with_emissions([0; 2])
}

/// Sets both fixture states' emission while keeping both states opaque.
fn base_with_emissions(emissions: [u8; 2]) -> RuntimeAssets {
    let diagnostic = RuntimeAssets::diagnostic();
    let mut cube = super::super::diagnostic_visual();
    cube.kind = VisualKind::Cube;
    cube.support = VisualSupport::Exact;
    cube.flags = assets::BlockFlags::CUBE_GEOMETRY | assets::BlockFlags::OCCLUDES_FULL_FACE;
    cube.faces = [1; 6];
    let mut second = cube;
    second.faces = [2; 6];
    let compiled = assets::CompiledAssets {
        visuals: vec![cube, second].into(),
        light_properties: emissions
            .map(|emission| {
                assets::LightProperties::new(
                    emission,
                    assets::LightProperties::OPAQUE_DARK.filter(),
                )
                .unwrap()
            })
            .into(),
        hashed: Box::new([]),
        materials: vec![Material::unvaried(); 3].into(),
        model_templates: Box::new([]),
        model_quads: Box::new([]),
        animations: Box::new([]),
        animation_frames: Box::new([]),
        texture_pages: diagnostic.texture_pages().to_vec().into(),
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

/// Synthetic carrier metadata retains state and block binding facts after packing.
fn keys() -> MaterialKeys {
    MaterialKeys::from_entries([(1, "state"), (2, "state")])
        .with_aliases([("state", "textures/base_a")])
        .with_sources(
            [(
                "state".into(),
                json!({"textures":["textures/base_a","textures/base_b"]}),
            )],
            [
                (
                    1,
                    MaterialTextureSource {
                        key: "state".into(),
                        variant: 0,
                        path: "textures/base_a".into(),
                        raster: "textures/base_a.png".into(),
                        baked_tint: None,
                    },
                ),
                (
                    2,
                    MaterialTextureSource {
                        key: "state".into(),
                        variant: 1,
                        path: "textures/base_b".into(),
                        raster: "textures/base_b.png".into(),
                        baked_tint: None,
                    },
                ),
            ],
            [
                BlockTextureSource {
                    visual: 0,
                    name: "minecraft:fixture".into(),
                    binding_name: "fixture".into(),
                    source_faces: [0, 1, 2, 3, 4, 5],
                    source_rotations: [0; 6],
                    cube_binding_eligible: true,
                    carried_keys: std::array::from_fn(|_| None),
                    carried_fallback_keys: std::array::from_fn(|_| Some("state".into())),
                },
                BlockTextureSource {
                    visual: 1,
                    name: "minecraft:other".into(),
                    binding_name: "other".into(),
                    source_faces: [0, 1, 2, 3, 4, 5],
                    source_rotations: [0; 6],
                    cube_binding_eligible: true,
                    carried_keys: std::array::from_fn(|_| None),
                    carried_fallback_keys: std::array::from_fn(|_| Some("state".into())),
                },
            ],
        )
}

/// Reads the actual published texture page at one material's first pixel.
fn material_color(runtime: &RuntimeAssets, material: u32) -> [u8; 4] {
    let material = runtime.material(material);
    let page = &runtime.texture_pages()[material.texture.page() as usize].texture;
    let mip = &page.mips[0];
    let start = material.texture.layer() as usize * (mip.size * mip.size * 4) as usize;
    mip.rgba8[start..start + 4].try_into().unwrap()
}

/// Compiles against the explicit immutable base instead of process-global fixtures.
fn compile(
    view: &LayeredPackView,
    base: &RuntimeAssets,
    keys: &MaterialKeys,
) -> super::super::CompiledBlockOverlay {
    super::super::compile_block_overlay(
        view,
        &CustomBlocks::default(),
        false,
        Some(keys),
        assets::MAX_TEXTURE_LAYERS as u32,
        Some(base),
    )
    .unwrap()
}

#[test]
fn custom_cube_bindings_ignore_vanilla_aliases_from_the_sidecar() {
    let base = base();
    let exact = [114, 79, 53, 255];
    let alias = [20, 30, 200, 255];
    let terrain = json!({"texture_data":{
        "exact":{"textures":"textures/exact"},
        "alias":{"textures":"textures/alias"}
    }});
    for name in ["addon:sea_lantern", "sea_lantern"] {
        let mut source = keys().block_sources()[0].clone();
        source.name = name.into();
        source.binding_name = "seaLantern".into();
        let keys = MaterialKeys::from_entries([(1, "state")]).with_sources([], [], [source]);
        let view = stack(&[
            (
                terrain.clone(),
                json!({(name):{"textures":"exact"}}),
                vec![("textures/exact", exact)],
            ),
            (
                json!({}),
                json!({"seaLantern":{"textures":"alias"}}),
                vec![("textures/alias", alias)],
            ),
        ]);
        let compiled = compile(&view, &base, &keys);
        let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
        let material = runtime
            .resolve(NetworkIdMode::Sequential, 0)
            .face(BlockFace::Up)
            .material_id();
        assert_eq!(material_color(&runtime, material), exact, "{name}");
    }
}

#[test]
fn custom_cube_bindings_keep_explicit_custom_aliases() {
    let base = base();
    let exact = [114, 79, 53, 255];
    let alias = [20, 30, 200, 255];
    let terrain = json!({"texture_data":{
        "exact":{"textures":"textures/exact"},
        "alias":{"textures":"textures/alias"}
    }});
    for (name, binding_name) in [("addon:lamp", "addon:old_lamp"), ("lamp", "old_lamp")] {
        let mut source = keys().block_sources()[0].clone();
        source.name = name.into();
        source.binding_name = binding_name.into();
        let keys = MaterialKeys::from_entries([(1, "state")]).with_sources([], [], [source]);
        let view = stack(&[
            (
                terrain.clone(),
                json!({(name):{"textures":"exact"}}),
                vec![("textures/exact", exact)],
            ),
            (
                json!({}),
                json!({(binding_name):{"textures":"alias"}}),
                vec![("textures/alias", alias)],
            ),
        ]);
        let compiled = compile(&view, &base, &keys);
        let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
        let material = runtime
            .resolve(NetworkIdMode::Sequential, 0)
            .face(BlockFace::Up)
            .material_id();
        assert_eq!(material_color(&runtime, material), alias, "{name}");
    }
}

#[test]
fn vanilla_bedrock_binding_prefers_pack_layer_then_spelling() {
    let base = base();
    let mut bedrock = keys().block_sources()[0].clone();
    bedrock.name = "minecraft:bedrock".into();
    bedrock.binding_name = "bedrock".into();
    let keys = MaterialKeys::from_entries([(1, "state")]).with_sources([], [], [bedrock]);
    let dirt = [114, 79, 53, 255];
    let custom = [20, 30, 200, 255];
    let terrain = json!({"texture_data":{
        "dirt":{"textures":"textures/dirt"},
        "custom":{"textures":"textures/custom"}
    }});
    let pixels = vec![("textures/dirt", dirt), ("textures/custom", custom)];
    let qualified = json!({"minecraft:bedrock":{"textures":"dirt"}});
    let lower = (terrain, qualified, pixels);
    let bare = json!({"bedrock":{"textures":"custom"}});
    let higher = (json!({}), bare, vec![]);
    let same_layer = (
        lower.0.clone(),
        json!({"minecraft:bedrock":{"textures":"dirt"}, "bedrock":{"textures":"custom"}}),
        lower.2.clone(),
    );
    for (view, pixel) in [
        (stack(&[lower, higher]), custom),
        (stack(&[same_layer]), dirt),
    ] {
        let compiled = compile(&view, &base, &keys);
        let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
        let block = runtime.resolve(NetworkIdMode::Sequential, 0);
        assert_eq!(
            material_color(&runtime, block.face(BlockFace::Up).material_id()),
            pixel
        );
    }
}

#[test]
fn terrain_state_variants_and_removal_preserve_their_own_rasters() {
    let base = base();
    let keys = keys();
    let red = [200, 10, 20, 255];
    let blue = [20, 30, 200, 255];
    let view = stack(&[(
        json!({"texture_data":{"state":{"textures":["textures/a","textures/b"]}}}),
        json!({}),
        vec![("textures/a", red), ("textures/b", blue)],
    )]);
    let overlay = compile(&view, &base, &keys);
    let runtime = base.with_block_overlay(2, &overlay.overlay).unwrap();
    assert_eq!(material_color(&runtime, 1), red);
    assert_eq!(material_color(&runtime, 2), blue);
    assert_eq!(
        runtime
            .resolve(NetworkIdMode::Sequential, 0)
            .face(BlockFace::Up)
            .material_id(),
        1
    );
    assert_eq!(
        runtime
            .resolve(NetworkIdMode::Sequential, 1)
            .face(BlockFace::Up)
            .material_id(),
        2
    );
    let empty = stack(&[(json!({}), json!({}), vec![])]);
    assert!(
        super::super::compile_block_overlay(
            &empty,
            &CustomBlocks::default(),
            false,
            Some(&keys),
            assets::MAX_TEXTURE_LAYERS as u32,
            Some(&base)
        )
        .is_none()
    );
    assert_eq!(base.material(1).texture.page(), 0);
    assert_eq!(base.material(2).texture.page(), 0);
}

#[test]
fn weighted_choices_survive_publication_and_raster_only_layers() {
    let base = base();
    let keys = keys();
    let first = [10, 90, 20, 255];
    let second = [80, 20, 10, 255];
    let replacement = [30, 40, 220, 255];
    let catalog = json!({"texture_data":{"state":{"textures":[{"variations":[{"path":"textures/a","weight":1},{"path":"textures/b","weight":3}]},"textures/a"]}}});
    let lower = (
        catalog,
        json!({}),
        vec![("textures/a", first), ("textures/b", second)],
    );
    let view = stack(&[
        lower.clone(),
        (json!({}), json!({}), vec![("textures/b", replacement)]),
    ]);
    let overlay = compile(&view, &base, &keys);
    let runtime = base.with_block_overlay(2, &overlay.overlay).unwrap();
    let selector = runtime.material(1);
    assert_eq!(selector.variation_count, 2);
    let leaves = &runtime.materials()[selector.variation_start as usize..][..2];
    assert_eq!(
        leaves
            .iter()
            .map(|material| f32::from_bits(material.variation_weight))
            .collect::<Vec<_>>(),
        [0.25, 0.75]
    );
    assert_eq!(material_color(&runtime, selector.variation_start), first);
    assert_eq!(
        material_color(&runtime, selector.variation_start + 1),
        replacement
    );
    let restored = compile(&stack(&[lower]), &base, &keys);
    let restored = base.with_block_overlay(2, &restored.overlay).unwrap();
    assert_eq!(
        material_color(&restored, restored.material(1).variation_start + 1),
        second
    );
}

#[test]
fn block_bindings_are_specific_to_the_visual_and_carried_faces() {
    let base = base();
    let keys = keys();
    let top = [20, 200, 30, 255];
    let side = [180, 20, 30, 255];
    let carried = [40, 30, 220, 255];
    for (textures, carried_textures) in [
        (json!("side"), json!("carry")),
        (
            json!({"up":"top","down":"side","side":"side"}),
            json!({"up":"carry","down":"carry","side":"carry"}),
        ),
        (
            json!({"up":"top","down":"side","west":"side","east":"side","north":"side","south":"side"}),
            json!({"up":"carry","down":"carry","west":"carry","east":"carry","north":"carry","south":"carry"}),
        ),
    ] {
        let upper = (
            json!({"texture_data":{"top":{"textures":"textures/top"},"side":{"textures":"textures/side"},"carry":{"textures":"textures/carry"}}}),
            json!({"fixture":{"textures":textures,"carried_textures":carried_textures}}),
            vec![
                ("textures/top", top),
                ("textures/side", side),
                ("textures/carry", carried),
            ],
        );
        let overlay = compile(&stack(&[upper]), &base, &keys);
        let runtime = base.with_block_overlay(2, &overlay.overlay).unwrap();
        let block = runtime.resolve(NetworkIdMode::Sequential, 0);
        assert_eq!(
            material_color(&runtime, block.face(BlockFace::Up).material_id()),
            if textures.is_string() { side } else { top }
        );
        assert_eq!(
            material_color(&runtime, block.face(BlockFace::North).material_id()),
            side
        );
        assert_eq!(
            runtime
                .resolve(NetworkIdMode::Sequential, 1)
                .face(BlockFace::Up)
                .material_id(),
            2
        );
        let faces = overlay.vanilla_carried[0].faces;
        let sheet =
            render_model::equipment::blocks::overlay_face_sheet(&overlay.overlay, faces, None)
                .unwrap();
        assert!(
            sheet
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == carried)
        );
        let icon = pack_entity_compiler::overlay_cube_icon(&overlay.overlay, faces, None).unwrap();
        assert!(
            icon.rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[2] > pixel[0] && pixel[3] != 0)
        );
        assert_eq!(
            base.resolve(NetworkIdMode::Sequential, 0)
                .face(BlockFace::Up)
                .material_id(),
            1
        );
    }
}

#[test]
fn bindings_can_reference_carrier_textures_without_replacing_rasters() {
    let base = base();
    let keys = keys();
    let view = stack(&[(
        json!({"texture_data":{"alias":{"textures":"textures/base_a"}}}),
        json!({"fixture":{"textures":"alias","carried_textures":"alias"}}),
        vec![],
    )]);
    let overlay = compile(&view, &base, &keys);
    let runtime = base.with_block_overlay(2, &overlay.overlay).unwrap();
    let material = runtime
        .resolve(NetworkIdMode::Sequential, 0)
        .face(BlockFace::Up)
        .material_id();
    assert_eq!(material_color(&runtime, material), material_color(&base, 1));
    assert!(!overlay.vanilla_carried.is_empty());
}

#[test]
fn a_shared_material_can_use_a_later_alias_after_an_earlier_route_misses() {
    let base = base();
    let keys = MaterialKeys::from_entries([(1, "first"), (1, "second")])
        .with_aliases([("first", "textures/missing"), ("second", "textures/base")]);
    let pixel = [40, 150, 30, 255];
    let view = stack(&[(
        json!({"texture_data":{"second":{"textures":"textures/changed"}}}),
        json!({}),
        vec![("textures/changed", pixel)],
    )]);
    let overlay = compile(&view, &base, &keys);
    let runtime = base.with_block_overlay(2, &overlay.overlay).unwrap();
    assert_eq!(material_color(&runtime, 1), pixel);
}

#[test]
fn an_untinted_state_does_not_inherit_the_other_states_tint() {
    let base = base();
    let keys = keys();
    let pixel = [200, 100, 50, 255];
    let view = stack(&[(
        json!({"texture_data":{"state":{"textures":[
        {"path":"textures/a","tint_color":"#ff0000"},"textures/b"]}}}),
        json!({}),
        vec![("textures/a", pixel), ("textures/b", pixel)],
    )]);
    let overlay = compile(&view, &base, &keys);
    let runtime = base.with_block_overlay(2, &overlay.overlay).unwrap();
    assert_eq!(material_color(&runtime, 1), [200, 0, 0, 255]);
    assert_eq!(material_color(&runtime, 2), pixel);
}

// A fixed terrain tint reached placed blocks but suppressed both carried rasters.
#[test]
fn cube_icons_and_held_faces_inherit_their_terrain_variants_baked_tint() {
    let base = base();
    let keys = keys();
    let pixel = [200, 100, 50, 255];
    let path = "textures/blocks/wool_colored_white";
    let view = stack(&[(
        json!({"texture_data":{"state":{"textures":[
            {"path":path,"tint_color":"#80ffff"}, path
        ]}}}),
        json!({}),
        vec![(path, pixel)],
    )]);
    let compiled = compile(&view, &base, &keys);
    let world = base.with_block_overlay(2, &compiled.overlay).unwrap();
    assert!(compiled.overlay.face_overrides.is_empty());
    for (visual, expected) in [(0, [100, 100, 50, 255]), (1, pixel)] {
        assert_eq!(material_color(&world, visual + 1), expected);
        let faces = compiled
            .vanilla_carried
            .iter()
            .find(|route| route.visual == visual)
            .expect("both variants have carried art")
            .faces;
        let sheet =
            render_model::equipment::blocks::overlay_face_sheet(&compiled.overlay, faces, None)
                .unwrap();
        assert!(
            sheet
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .all(|texel| *texel == expected)
        );
        let icon = pack_entity_compiler::overlay_cube_icon(&compiled.overlay, faces, None).unwrap();
        let placed =
            pack_entity_compiler::world_block_icon(&world, assets::BlockVisualId(visual)).unwrap();
        assert_eq!(icon, placed);
    }
}

#[test]
fn carried_only_keys_trigger_item_preparation_for_catalog_and_raster_changes() {
    let base = base();
    let keys = keys();
    let mut terrain = keys
        .terrain_entries()
        .map(|(key, entry)| (key.into(), entry.clone()))
        .collect::<Vec<_>>();
    terrain.push(("carried".into(), json!({"textures":"textures/carried"})));
    let materials = keys
        .material_sources()
        .map(|(id, source)| (id, source.clone()))
        .collect::<Vec<_>>();
    let mut blocks = keys.block_sources().to_vec();
    blocks[0].carried_keys = std::array::from_fn(|_| Some("carried".into()));
    let keys = keys.with_sources(terrain, materials, blocks);
    let pixel = [30, 40, 200, 255];
    for (catalog, path) in [
        (json!({}), "textures/carried"),
        (
            json!({"texture_data":{"carried":{"textures":"textures/new_carried"}}}),
            "textures/new_carried",
        ),
    ] {
        let view = stack(&[(catalog, json!({}), vec![(path, pixel)])]);
        let overlay = compile(&view, &base, &keys);
        assert!(overlay.overlay.material_overrides.is_empty());
        assert!(overlay.overlay.face_overrides.is_empty());
        let faces = overlay
            .vanilla_carried
            .iter()
            .find(|route| route.visual == 0)
            .unwrap()
            .faces;
        let sheet =
            render_model::equipment::blocks::overlay_face_sheet(&overlay.overlay, faces, None)
                .unwrap();
        assert!(
            sheet
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .all(|sample| *sample == pixel)
        );
        assert_eq!(base.material(1).texture.page(), 0);
    }
}

mod exclusions;

mod carrier_replacements;

mod markers;
mod material_bindings;

#[test]
fn fence_bindings_retexture_the_post_rails_and_carried_art_only_for_the_named_block() {
    let flag = assets::MODEL_TEMPLATE_FLAG_FENCE_WOOD;
    let parts = std::iter::once((flag, 6))
        .chain((0..16_u32).map(|mask| (flag, 8 * mask.count_ones())))
        .collect::<Vec<_>>();
    let base = exclusions::model_at(VisualKind::Model, &parts, 1, 0);
    let keys = keys();
    let terrain = keys
        .terrain_entries()
        .map(|(k, v)| (k.into(), v.clone()))
        .collect::<Vec<_>>();
    let sources = keys
        .material_sources()
        .map(|(id, s)| (id, s.clone()))
        .collect::<Vec<_>>();
    let mut blocks = keys.block_sources().to_vec();
    blocks[0].name = "minecraft:oak_fence".into();
    blocks[0].binding_name = "oak_fence".into();
    blocks[0].cube_binding_eligible = false;
    let keys = keys.with_sources(terrain, sources, blocks);
    let end = [200, 100, 10, 255];
    let side = [50, 20, 5, 255];
    let view = stack(&[(
        json!({"texture_data":{"end":{"textures":"textures/end"},"grain":{"textures":"textures/grain"}}}),
        json!({"oak_fence":{"textures":{"up":"end","down":"end","side":"grain"}}}),
        vec![("textures/end", end), ("textures/grain", side)],
    )]);
    let overlay = compile(&view, &base, &keys);
    let world = base.with_block_overlay(2, &overlay.overlay).unwrap();
    let fence = world.resolve(NetworkIdMode::Sequential, 0);
    let head = fence.model_template().unwrap();
    assert_ne!(head, 0);
    assert_eq!(
        world.resolve(NetworkIdMode::Sequential, 1).model_template(),
        Some(0)
    );
    assert_eq!(
        material_color(&world, fence.face(BlockFace::South).material_id()),
        side
    );
    assert_eq!(
        material_color(&world, fence.face(BlockFace::Up).material_id()),
        end
    );
    let faces = BlockFace::ALL.map(|face| fence.face(face).material_id());
    for quad in assets::gui_item::block_gui_quads(
        Default::default(),
        fence.kind(),
        faces,
        Some(head),
        world.model_templates(),
        world.model_quads(),
    )
    .unwrap()
    {
        // Inventory posts and rails use the side tile on every face.
        assert_eq!(material_color(&world, quad.material), side);
    }
    for offset in 0..parts.len() {
        let copy = world.model_templates()[head as usize + offset];
        let original = base.model_templates()[offset];
        assert_eq!(
            (copy.flags, copy.quad_count),
            (original.flags, original.quad_count)
        );
        for index in 0..copy.quad_count {
            let quad = world.model_quads()[(copy.quad_start + index) as usize];
            let source = base.model_quads()[(original.quad_start + index) as usize];
            assert_eq!(
                (quad.positions, quad.uvs, quad.flags),
                (source.positions, source.uvs, source.flags)
            );
            let expected = if [BlockFace::Down, BlockFace::Up].iter().any(|face| {
                face.model_quad_face_id() == quad.flags & assets::MODEL_QUAD_FLAG_FACE_MASK
            }) {
                end
            } else {
                side
            };
            assert_eq!(material_color(&world, quad.material), expected);
        }
    }
}
