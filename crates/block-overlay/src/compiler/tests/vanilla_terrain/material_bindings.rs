use super::*;

/// The fixture's terrain catalog plus `bindings` as its Cinnabar material bindings.
fn bound_stack(bindings: &Value) -> LayeredPackView {
    bound_stack_with_blocks(bindings, &json!({}))
}

/// Builds a binding fixture with independent per-block texture overrides.
fn bound_stack_with_blocks(bindings: &Value, blocks: &Value) -> LayeredPackView {
    bound_stack_with(bindings, blocks, json!({}), Vec::new())
}

/// Builds a binding fixture with block overrides, extra terrain entries and image files.
fn bound_stack_with(
    bindings: &Value,
    blocks: &Value,
    terrain: Value,
    extra: Vec<(&str, Vec<u8>)>,
) -> LayeredPackView {
    let id = "00000000-0000-0000-0000-000000000001";
    let manifest = json!({"format_version":2,"header":{"uuid":id,"version":[1,0,0]},
        "modules":[{"type":"resources"}]});
    let mut entries = json!({
        "state":{"textures":["textures/base_a","textures/base_b"]},
        "replacement":{"textures":"textures/replacement"}
    });
    entries
        .as_object_mut()
        .unwrap()
        .extend(terrain.as_object().unwrap().clone());
    let terrain = json!({"texture_data": entries});
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, bytes) in [
        ("manifest.json", manifest.to_string().into_bytes()),
        ("blocks.json", blocks.to_string().into_bytes()),
        (
            "textures/terrain_texture.json",
            terrain.to_string().into_bytes(),
        ),
        ("textures/base_a.png", png(16, 16, |_, _| [9, 9, 9, 128])),
        ("textures/base_b.png", png(16, 16, |_, _| [9, 9, 9, 128])),
        (
            "textures/replacement.png",
            png(16, 16, |_, _| [20, 40, 60, 128]),
        ),
        (
            pack_entity_compiler::MATERIAL_BINDINGS_PATH,
            bindings.to_string().into_bytes(),
        ),
    ]
    .into_iter()
    .chain(extra)
    {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![
            protocol::ResourcePackArchive::unencrypted(
                id.parse().unwrap(),
                "1.0.0".into(),
                String::new(),
                writer.finish().unwrap().into_inner(),
            ),
        ]),
    ))
}

/// Overlay-local face materials each fixture visual is rebound to.
fn rebound(binding: Value) -> Vec<(u32, Vec<u32>)> {
    let document = json!({
        "format_version": "1.0.0",
        "materials": {"example:glass": {"material": {"states": ["Blending", "DisableCulling"]}}},
        "bindings": [binding]
    });
    let compiled = compile(&bound_stack(&document), &base(), &keys());
    let mut rebound: Vec<_> = compiled
        .overlay
        .face_overrides
        .iter()
        .map(|(visual, faces)| {
            let flags = faces
                .iter()
                .flatten()
                .map(|&material| compiled.overlay.materials[material as usize].flags)
                .collect();
            (*visual, flags)
        })
        .collect();
    rebound.sort_unstable();
    rebound
}

/// The pinned registry record the fixture's first visual stands for.
fn first_record() -> assets::RegistryRecord {
    assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap()
    .into_vec()
    .swap_remove(0)
}

#[test]
fn a_vanilla_block_binding_blends_only_that_blocks_cube_faces() {
    let record = first_record();
    let rebound = rebound(json!({"block": record.name.as_ref(), "material": "example:glass"}));
    assert_eq!(rebound.len(), 1, "only the bound visual is rebound");
    assert_eq!(rebound[0].0, 0);
    assert_eq!(rebound[0].1.len(), 6);
    assert!(
        rebound[0]
            .1
            .iter()
            .all(|flags| flags & assets::MATERIAL_FLAG_ALPHA_BLEND != 0)
    );
}

#[test]
fn a_blended_vanilla_cube_draws_a_non_occluding_model() {
    let base = base();
    let compiled = compile(
        &model_binding(json!({"material":{"states":["Blending"]}})),
        &base,
        &keys(),
    );
    let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
    let bound = runtime.resolve(NetworkIdMode::Sequential, 0);
    assert_eq!(bound.kind(), VisualKind::Model);
    assert!(
        !bound
            .flags()
            .intersects(assets::BlockFlags::CUBE_GEOMETRY | assets::BlockFlags::OCCLUDES_FULL_FACE)
    );
    let quads = template_quads(&runtime, bound.model_template().unwrap());
    assert_eq!(quads.len(), 6);
    for quad in quads {
        assert_ne!(
            runtime.material(quad.material).flags & assets::MATERIAL_FLAG_ALPHA_BLEND,
            0
        );
        assert_ne!(quad.flags & assets::MODEL_QUAD_FLAG_TWO_SIDED, 0);
    }
    assert_eq!(
        runtime.resolve(NetworkIdMode::Sequential, 1).kind(),
        VisualKind::Cube
    );
    assert!(
        runtime
            .resolve(NetworkIdMode::Sequential, 1)
            .flags()
            .contains(assets::BlockFlags::OCCLUDES_FULL_FACE)
    );
}

#[test]
fn blended_vanilla_cube_faces_keep_ground_ao_only_for_non_emitters() {
    let pack = model_binding(json!({"material":{"states":["Blending"]}}));
    let block = [8, 8, 8];
    let mut layer = [2; world::BLOCKS_PER_SUB_CHUNK];
    let index = |[x, y, z]: [usize; 3]| (x * world::SUB_CHUNK_SIDE + z) * world::SUB_CHUNK_SIDE + y;
    layer[index(block)] = 0;
    for x in 7..=9 {
        for z in 7..=9 {
            layer[index([x, 7, z])] = 1;
        }
    }
    let classifier = meshing::BlockClassifier::new(2);
    for (emission, other_emission) in [(0, None), (9, None), (0, Some(9)), (9, Some(0))] {
        let mut layers = vec![layer];
        if other_emission.is_some() {
            let mut cube_layer = [2; world::BLOCKS_PER_SUB_CHUNK];
            cube_layer[index(block)] = 1;
            layers.insert(0, cube_layer);
        }
        let section = world::SubChunk::from_runtime_layers(&layers);
        let neighbourhood = world::MeshNeighbourhood::new(&section);
        let base = base_with_emissions([emission, other_emission.unwrap_or_default()]);
        let compiled = compile(&pack, &base, &keys());
        let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
        let mode = NetworkIdMode::Sequential;
        let template = runtime.resolve(mode, 0).model_template().unwrap();
        let east = assets::BlockFace::East as usize;
        let positions = template_quads(&runtime, template)[east].positions;
        let expected = positions.map(|[_, y, _]| if y == 0 && emission == 0 { 2 } else { 0 });
        let mesh =
            meshing::mesh_sub_chunk_in_neighbourhood(&classifier, &runtime, mode, &neighbourhood);
        assert!(
            mesh.transparent_model_draw_refs()
                .iter()
                .any(|draw| draw.quad_index() as usize == east)
        );
        assert_eq!(
            mesh.model_lighting()[east].samples().map(|s| (s >> 8) & 7),
            expected
        );
        let direct = meshing::bake_template_lighting(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            block.map(|axis| axis as i32),
            template,
            0,
        )
        .unwrap();
        assert_eq!(
            direct[east],
            mesh.model_lighting()[east],
            "blended cube emission {emission}, other cube emission {other_emission:?}"
        );
    }
}

#[test]
fn custom_blended_full_blocks_keep_ground_ao_only_for_non_emitters() {
    let base = base();
    let mut instances = materials("lucky").unwrap();
    instances[0].render_method = protocol_ids::BlockRenderMethod::Blend;
    let blocks = CustomBlocks {
        blocks: [
            ("test:unlit", 0, "minecraft:geometry.full_block"),
            ("test:lamp", 9, "minecraft:geometry.full_block"),
            ("test:authored", 9, "geometry.gen"),
        ]
        .map(|(name, emission, geometry)| {
            block(
                name,
                1,
                CustomBlockVisuals {
                    base: CustomVisualComponents {
                        geometry: Some(geometry.into()),
                        materials: Some(instances.clone()),
                        light_emission: Some(emission),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
        })
        .into(),
        ..Default::default()
    };
    let mut compiled = compile_block_overlay(&view(), &blocks, false, None).unwrap();
    compiled.overlay.hashes.clear();
    let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
    let mode = NetworkIdMode::Sequential;
    let classifier = meshing::BlockClassifier::new(5);
    let gradient = |[_, _, z]: [i32; 3]| {
        let step = (z - 7).clamp(0, 2) as u8;
        meshing::MeshLightSample::try_new(4 + 4 * step, 12 - 4 * step).unwrap()
    };
    let [ordinary, emitting, authored] = [2, 3, 4].map(|id| {
        let section = world::SubChunk::from_runtime_layers(&[grounded_blocks(5, id)]);
        let neighbourhood = world::MeshNeighbourhood::new(&section);
        let mesh =
            meshing::mesh_sub_chunk_in_neighbourhood(&classifier, &runtime, mode, &neighbourhood);
        let template = runtime.resolve(mode, id).model_template().unwrap();
        let east = BlockFace::East as usize;
        let positions = template_quads(&runtime, template)[east].positions;
        let shade = mesh.model_lighting()[east].samples().map(|s| s >> 8);
        let baked = meshing::bake_template_lighting(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            [8, 8, 8],
            template,
            0,
        )
        .unwrap();
        assert_eq!(baked[east], mesh.model_lighting()[east]);
        assert!(
            mesh.transparent_model_draw_refs()
                .iter()
                .any(|draw| draw.quad_index() as usize == east)
        );
        if id != 3 {
            assert!(
                shade
                    .into_iter()
                    .zip(positions)
                    .any(|(shade, [_, y, _])| shade > 0 && y == 0)
            );
        } else {
            assert_eq!(
                shade, [0; 4],
                "emitting component face keeps all corners lit"
            );
        }
        let gradient_mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_lighting(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            &gradient,
        );
        let direct = meshing::bake_template_lighting_with_sampler(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            &gradient,
            [8, 8, 8],
            template,
            0,
        )
        .unwrap();
        assert_eq!(direct[east], gradient_mesh.model_lighting()[east]);
        let by_contributor = meshing::bake_template_lighting_for_contributor(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            &gradient,
            meshing::TemplateContributor::Block {
                block: [8, 8, 8],
                network_value: id,
                rotation: 0,
            },
            template,
        )
        .unwrap();
        assert_eq!(by_contributor[east], gradient_mesh.model_lighting()[east]);
        direct[east].samples()
    });
    let block_light = ordinary.map(|sample| sample & 0xf);
    let sky_light = ordinary.map(|sample| (sample >> 4) & 0xf);
    assert!(block_light.iter().any(|&level| level != block_light[0]));
    assert!(sky_light.iter().any(|&level| level != sky_light[0]));
    assert_eq!(
        emitting,
        ordinary.map(|sample| sample & 0xff),
        "the emitting cube keeps the same corner light without ground AO"
    );
    assert!(authored.iter().any(|&sample| sample >> 8 > 0));
}

#[test]
fn zero_offset_full_blocks_keep_ground_ao_only_for_non_emitters() {
    use block_transform::random_offset::{RandomOffsetAxis, RandomOffsetComponent};

    let zero = RandomOffsetComponent::default();
    let mut midpoint = zero;
    midpoint.axes[0] = RandomOffsetAxis::from_pixels([-4.0, 4.0], 1);
    let mut shifted = zero;
    shifted.axes[0] = RandomOffsetAxis::from_pixels([4.0, 4.0], 1);
    let blocks = CustomBlocks {
        blocks: [
            ("test:unlit", 0, zero),
            ("test:lamp", 9, zero),
            ("test:midpoint_lamp", 9, midpoint),
            ("test:shifted_lamp", 9, shifted),
        ]
        .map(|(name, emission, random_offset)| {
            block(
                name,
                1,
                CustomBlockVisuals {
                    base: CustomVisualComponents {
                        geometry: Some("minecraft:geometry.full_block".into()),
                        materials: materials("lucky"),
                        light_emission: Some(emission),
                        random_offset: Some(random_offset),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
        })
        .into(),
        ..Default::default()
    };
    let mut compiled = compile_block_overlay(&view(), &blocks, false, None).unwrap();
    compiled.overlay.hashes.clear();
    let runtime = base().with_block_overlay(2, &compiled.overlay).unwrap();
    let mode = NetworkIdMode::Sequential;
    let classifier = meshing::BlockClassifier::new(6);
    let east = BlockFace::East as usize;
    for (id, keeps_ao) in [(2, true), (3, false), (4, false), (5, true)] {
        let section = world::SubChunk::from_runtime_layers(&[grounded_blocks(6, id)]);
        let neighbourhood = world::MeshNeighbourhood::new(&section);
        let mesh =
            meshing::mesh_sub_chunk_in_neighbourhood(&classifier, &runtime, mode, &neighbourhood);
        let [transform, template, light_start, visible] = mesh.model_refs()[0].words();
        assert_ne!(transform & meshing::MODEL_REF_FLAG_RANDOM_OFFSET, 0);
        assert_ne!(visible & (1 << east), 0);
        let lighting = mesh.model_lighting()[light_start as usize + east];
        let positions = template_quads(&runtime, template)[east].positions;
        let shade = lighting.samples().map(|sample| sample >> 8);
        if keeps_ao {
            assert!(
                shade
                    .into_iter()
                    .zip(positions)
                    .any(|(shade, [_, y, _])| { shade > 0 && y == 0 }),
                "block state {id} keeps its ground AO"
            );
        } else {
            assert_eq!(shade, [0; 4], "block state {id} keeps all corners lit");
        }
    }
}

#[test]
fn lighting_regression_displaced_model_leaves_the_stored_cube_fully_lit() {
    use block_transform::random_offset::{RandomOffsetAxis, RandomOffsetComponent};

    let mut offset = RandomOffsetComponent::default();
    offset.axes[0] = RandomOffsetAxis::from_pixels([4.0; 2], 1);
    let blocks = CustomBlocks {
        blocks: vec![block(
            "test:offset_model",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    geometry: Some("minecraft:geometry.full_block".into()),
                    materials: materials("lucky"),
                    random_offset: Some(offset),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    };
    let mut compiled = compile_block_overlay(&view(), &blocks, false, None).unwrap();
    compiled.overlay.hashes.clear();
    let runtime = base_with_emissions([9, 0])
        .with_block_overlay(2, &compiled.overlay)
        .unwrap();
    let mut models = [3; world::BLOCKS_PER_SUB_CHUNK];
    models[(8 * world::SUB_CHUNK_SIDE + 8) * world::SUB_CHUNK_SIDE + 8] = 2;
    let section = world::SubChunk::from_runtime_layers(&[grounded_blocks(3, 0), models]);
    let neighbourhood = world::MeshNeighbourhood::new(&section);
    let classifier = meshing::BlockClassifier::new(3);
    let mode = NetworkIdMode::Sequential;
    let mesh =
        meshing::mesh_sub_chunk_in_neighbourhood(&classifier, &runtime, mode, &neighbourhood);
    let [transform, _, _, _] = mesh.model_refs()[0].words();
    assert_ne!(transform & meshing::MODEL_REF_FLAG_RANDOM_OFFSET, 0);
    let cube = mesh
        .cube_quads()
        .iter()
        .position(|quad| quad.origin() == [8, 8, 8] && quad.face() == meshing::Face::PositiveX)
        .unwrap();
    let positions = [[256, 0, 0], [256, 256, 0], [256, 256, 256], [256, 0, 256]];
    let bake = |geometry| {
        meshing::bake_quad_lighting(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            [8, 8, 8],
            meshing::Face::PositiveX,
            geometry,
        )
    };
    assert_eq!(
        bake(meshing::QuadGeometry::Stored(positions)),
        mesh.cube_lighting()[cube]
    );
    assert_eq!(
        bake(positions.into()).samples(),
        [0x0af0, 0x08f0, 0x08f0, 0x0af0]
    );
}

#[test]
fn lighting_regression_blended_cube_overlay_keeps_ground_ao() {
    let base = base_with_emissions([9, 0]);
    let pack = model_binding(json!({"material":{"states":["Blending"]}}));
    let runtime = base
        .with_block_overlay(2, &compile(&pack, &base, &keys()).overlay)
        .unwrap();
    let classifier = meshing::BlockClassifier::new(2);
    let mode = NetworkIdMode::Sequential;
    let section = world::SubChunk::from_runtime_layers(&[grounded_blocks(2, 0)]);
    let neighbourhood = world::MeshNeighbourhood::new(&section);
    let overlay = meshing::CellOverlay {
        local: [8, 8, 8],
        face: 2,
        network_value: 0,
    };
    let sampler = meshing::FullBrightLightSampler;
    let mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_options(
        &classifier,
        &runtime,
        mode,
        &neighbourhood,
        &sampler,
        meshing::MeshOptions {
            overlays: &[overlay],
            ..Default::default()
        },
    );
    let [_, template, overlay_start, _] = mesh.model_refs()[1].words();
    let east = BlockFace::East as usize;
    let positions = template_quads(&runtime, template)[east].positions;
    let overlay_lighting = mesh.model_lighting()[overlay_start as usize + east];
    assert_eq!(mesh.model_lighting()[east].samples(), [0x08f0; 4]);
    assert_eq!(
        overlay_lighting.samples(),
        positions.map(|[_, y, _]| if y == 0 { 0x0af0 } else { 0x08f0 })
    );
    let direct = meshing::bake_template_lighting_for_contributor(
        &classifier,
        &runtime,
        mode,
        &neighbourhood,
        &sampler,
        meshing::TemplateContributor::Overlay(overlay),
        template,
    )
    .unwrap();
    assert_eq!(direct[east], overlay_lighting);
}

#[test]
fn lighting_regression_standalone_blended_template_uses_the_cells_emission() {
    let base = base_with_emissions([0, 9]);
    let pack = model_binding(json!({"material":{"states":["Blending"]}}));
    let runtime = base
        .with_block_overlay(2, &compile(&pack, &base, &keys()).overlay)
        .unwrap();
    let classifier = meshing::BlockClassifier::new(2);
    let mode = NetworkIdMode::Sequential;
    let section = world::SubChunk::from_runtime_layers(&[grounded_blocks(2, 1)]);
    let neighbourhood = world::MeshNeighbourhood::new(&section);
    let block = [8, 8, 8];
    let template = runtime.resolve(mode, 0).model_template().unwrap();
    let east = BlockFace::East as usize;
    let positions = template_quads(&runtime, template)[east].positions;
    let bake = meshing::bake_template_lighting(
        &classifier,
        &runtime,
        mode,
        &neighbourhood,
        block,
        template,
        0,
    )
    .unwrap();
    assert_eq!(
        bake[east].samples(),
        positions.map(|[_, y, _]| if y == 0 { 0x0af0 } else { 0x08f0 })
    );
    let sampler = |_| meshing::MeshLightSample::try_new(7, 4).unwrap();
    let sampled = meshing::bake_template_lighting_with_sampler(
        &classifier,
        &runtime,
        mode,
        &neighbourhood,
        &sampler,
        block,
        template,
        0,
    )
    .unwrap();
    assert_eq!(
        sampled[east].samples(),
        bake[east].samples().map(|sample| (sample & 0xff00) | 0x47)
    );
}

#[test]
fn shared_cube_template_requires_the_emission_of_each_contributor() {
    let base = base_with_emissions([9, 0]);
    let pack = model_binding(json!({"material":{"states":["Blending"]}}));
    let mut compiled = compile(&pack, &base, &keys());
    let (_, template) = compiled.overlay.template_overrides[0];
    let first_quad = compiled.overlay.model_templates[template as usize].quad_start as usize;
    let mut other = super::super::super::diagnostic_visual();
    other.kind = VisualKind::Model;
    other.support = VisualSupport::VanillaFallback;
    other.faces = [compiled.overlay.model_quads[first_quad].material; 6];
    other.model_template = template;
    compiled.overlay.visuals.push(other);
    compiled
        .overlay
        .light_properties
        .push(assets::LightProperties::default());
    let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
    let mode = NetworkIdMode::Sequential;
    let classifier = meshing::BlockClassifier::new(3);
    let template = runtime.resolve(mode, 0).model_template().unwrap();
    assert_eq!(runtime.resolve(mode, 2).model_template(), Some(template));
    let block = [8, 8, 8];
    let mut extra = [3; world::BLOCKS_PER_SUB_CHUNK];
    extra[(8 * world::SUB_CHUNK_SIDE + 8) * world::SUB_CHUNK_SIDE + 8] = 2;
    let section = world::SubChunk::from_runtime_layers(&[grounded_blocks(3, 0), extra]);
    let neighbourhood = world::MeshNeighbourhood::new(&section);
    let mesh =
        meshing::mesh_sub_chunk_in_neighbourhood(&classifier, &runtime, mode, &neighbourhood);
    let east = BlockFace::East as usize;
    let [emitting, ordinary] = [0, 1].map(|index| {
        let reference = mesh.model_refs()[index];
        mesh.model_lighting()[reference.words()[2] as usize + east]
    });
    assert_eq!(emitting.samples(), [0x08f0; 4]);
    let positions = template_quads(&runtime, template)[east].positions;
    assert_eq!(
        ordinary.samples(),
        positions.map(|[_, y, _]| if y == 0 { 0x02f0 } else { 0x00f0 })
    );
    assert!(
        meshing::bake_template_lighting(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            block,
            template,
            0,
        )
        .is_none(),
        "template ID alone is ambiguous"
    );
    let bake = |network_value| {
        meshing::bake_template_lighting_for_contributor(
            &classifier,
            &runtime,
            mode,
            &neighbourhood,
            &meshing::FullBrightLightSampler,
            meshing::TemplateContributor::Block {
                block,
                network_value,
                rotation: 0,
            },
            template,
        )
    };
    assert_eq!(bake(0).unwrap()[east], emitting);
    assert_eq!(bake(2).unwrap()[east], ordinary);
    assert!(bake(1).is_none());
}

/// Places the test block above an opaque three-by-three pad.
fn grounded_blocks(air: u32, block: u32) -> [u32; world::BLOCKS_PER_SUB_CHUNK] {
    let index = |x, y, z| (x * world::SUB_CHUNK_SIDE + z) * world::SUB_CHUNK_SIDE + y;
    let mut layer = [air; world::BLOCKS_PER_SUB_CHUNK];
    layer[index(8, 8, 8)] = block;
    for x in 7..=9 {
        for z in 7..=9 {
            layer[index(x, 7, z)] = 1;
        }
    }
    layer
}

#[test]
fn a_promoted_cube_rejects_a_template_with_changed_geometry() {
    let base = base();
    let mut compiled = compile(
        &model_binding(json!({"material":{"states":["Blending"]}})),
        &base,
        &keys(),
    );
    let (_, head) = compiled.overlay.template_overrides[0];
    let start = compiled.overlay.model_templates[head as usize].quad_start as usize;
    compiled.overlay.model_quads[start].positions[0][0] += 1;
    assert!(base.with_block_overlay(2, &compiled.overlay).is_err());
}

#[test]
fn vanilla_bindings_preserve_per_face_texture_overrides() {
    let record = first_record();
    for states in [json!([]), json!(["Blending"])] {
        let document = json!({
            "format_version": "1.0.0",
            "materials": {"example:lamp": {
                "material": {"states": states},
                "textures": {"glow_mask": "state"}
            }},
            "bindings": [{"block": record.name.as_ref(), "material": "example:lamp"}]
        });
        let view = bound_stack_with_blocks(
            &document,
            &json!({
                "fixture": {"textures": {"up":"replacement","down":"replacement","side":"state"}}
            }),
        );
        let base = base();
        let compiled = compile(&view, &base, &keys());
        let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
        let block = runtime.resolve(NetworkIdMode::Sequential, 0);
        for face in BlockFace::ALL {
            let material = block.face(face).material_id();
            assert_eq!(
                material_color(&runtime, material),
                if matches!(face, BlockFace::Up | BlockFace::Down) {
                    [20, 40, 60, 128]
                } else {
                    [9, 9, 9, 128]
                }
            );
            assert_ne!(runtime.material(material).glow_mask, assets::NO_MASK);
        }
        if let Some(template) = block.model_template() {
            for quad in template_quads(&runtime, template) {
                assert!(
                    BlockFace::ALL
                        .iter()
                        .any(|&face| block.face(face).material_id() == quad.material)
                );
            }
        }
    }
}

#[test]
fn vanilla_bindings_for_other_blocks_states_or_instances_change_nothing() {
    let record = first_record();
    for binding in [
        json!({"block": "minecraft:not_a_block", "material": "example:glass"}),
        json!({"block": record.name.as_ref(), "states": {"no_such_state": 1},
               "material": "example:glass"}),
        json!({"block": record.name.as_ref(), "material_instance": "up",
               "material": "example:glass"}),
    ] {
        assert!(rebound(binding).is_empty());
    }
}

#[test]
fn vanilla_block_bindings_give_their_faces_glow_masks() {
    let record = first_record();
    let document = json!({
        "format_version": "1.0.0",
        "materials": {"example:lamp": {
            "textures": {"glow_mask": "state"},
            "parameters": {"strength": {"scalar": 0.5}}
        }},
        "bindings": [{"block": record.name.as_ref(), "material": "example:lamp"}]
    });
    let compiled = compile(&bound_stack(&document), &base(), &keys());
    let (_, faces) = compiled
        .overlay
        .face_overrides
        .iter()
        .find(|(visual, _)| *visual == 0)
        .expect("the bound visual is rebound");
    for &material in faces.iter().flatten() {
        let material = compiled.overlay.materials[material as usize];
        assert_ne!(material.glow_mask, assets::NO_MASK);
        assert_eq!(f32::from_bits(material.mask_strength), 0.5);
    }
}

#[test]
fn every_vanilla_binding_a_state_matches_counts_as_matched_and_the_last_draws() {
    let record = first_record();
    let document = json!({
        "format_version": "1.0.0",
        "materials": {
            "example:glass": {"material": {"states": ["Blending", "DisableCulling"]}},
            "example:lamp": {"textures": {"glow_mask": "state"}}
        },
        "bindings": [
            {"block": record.name.as_ref(), "material": "example:glass"},
            {"block": record.name.as_ref(), "material": "example:lamp"}
        ]
    });
    let compiled = compile(&bound_stack(&document), &base(), &keys());
    assert_eq!(compiled.gaps.unmatched_material_bindings, 0);
    let (_, faces) = compiled
        .overlay
        .face_overrides
        .iter()
        .find(|(visual, _)| *visual == 0)
        .expect("the bound visual is rebound");
    for &material in faces.iter().flatten() {
        let material = compiled.overlay.materials[material as usize];
        assert_ne!(
            material.glow_mask,
            assets::NO_MASK,
            "the last binding draws"
        );
        assert_eq!(material.flags & assets::MATERIAL_FLAG_ALPHA_BLEND, 0);
    }
}

/// A one-document stack binding the fixture's first registry block to `material`.
fn model_binding(material: Value) -> LayeredPackView {
    let record = first_record();
    bound_stack(&json!({
        "format_version": "1.0.0",
        "materials": {"example:bound": material},
        "bindings": [{"block": record.name.as_ref(), "material": "example:bound"}]
    }))
}

/// The quads of every template part `template` selects, in order.
fn template_quads(runtime: &RuntimeAssets, template: u32) -> Vec<assets::ModelQuad> {
    assets::model_template_parts(runtime.model_templates(), template)
        .unwrap()
        .iter()
        .flat_map(|part| {
            runtime.model_quads()[part.quad_start as usize..][..part.quad_count as usize].to_vec()
        })
        .collect()
}

#[test]
fn a_vanilla_model_binding_redraws_only_that_blocks_quads_with_its_method() {
    let base = super::exclusions::model(VisualKind::Model, &[(0, 2)], 1);
    let glass = json!({"material": {"states": ["Blending", "DisableCulling"]}});
    let compiled = compile(&model_binding(glass), &base, &keys());
    let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
    let bound = runtime.resolve(NetworkIdMode::Sequential, 0);
    let other = runtime.resolve(NetworkIdMode::Sequential, 1);
    assert_ne!(
        bound.model_template(),
        base.resolve(NetworkIdMode::Sequential, 0).model_template()
    );
    assert_eq!(
        other,
        base.resolve(NetworkIdMode::Sequential, 1),
        "other blocks keep their model"
    );
    let quads = template_quads(&runtime, bound.model_template().unwrap());
    assert_eq!(quads.len(), 2);
    for quad in quads {
        assert_ne!(
            runtime.material(quad.material).flags & assets::MATERIAL_FLAG_ALPHA_BLEND,
            0
        );
        assert_ne!(quad.flags & assets::MODEL_QUAD_FLAG_TWO_SIDED, 0);
    }
    let base_quads = template_quads(&runtime, other.model_template().unwrap());
    assert!(base_quads.iter().all(|quad| quad.material == 1));
}

#[test]
fn a_vanilla_model_binding_masks_its_pot_contents_and_world_model() {
    let base = super::exclusions::model(
        VisualKind::Cross,
        &[(assets::MODEL_TEMPLATE_FLAG_POTTED_PLANT, 1), (0, 1)],
        1,
    );
    let lamp = json!({
        "textures": {"glow_mask": "state"},
        "parameters": {"strength": {"scalar": 0.5}}
    });
    let compiled = compile(&model_binding(lamp), &base, &keys());
    let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
    let pot = runtime
        .potted_model_template(NetworkIdMode::Sequential, 0)
        .expect("the copy keeps its pot contents");
    let world = runtime
        .resolve(NetworkIdMode::Sequential, 0)
        .model_template()
        .unwrap();
    assert_eq!(pot + 1, world);
    for quad in template_quads(&runtime, pot)
        .into_iter()
        .chain(template_quads(&runtime, world))
    {
        let material = runtime.material(quad.material);
        assert_ne!(material.glow_mask, assets::NO_MASK);
        assert_eq!(f32::from_bits(material.mask_strength), 0.5);
        assert_eq!(
            quad.flags & assets::MODEL_QUAD_FLAG_TWO_SIDED,
            0,
            "opaque is one-sided"
        );
    }
}

#[test]
fn a_vanilla_stair_binding_copies_its_whole_topology_group() {
    let stair = (assets::MODEL_TEMPLATE_FLAG_STAIR, 1);
    let base = super::exclusions::model_at(VisualKind::Model, &[stair; 5], 1, 0);
    let glass = json!({"material": {"states": ["Blending"]}});
    let compiled = compile(&model_binding(glass), &base, &keys());
    let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
    let head = runtime
        .resolve(NetworkIdMode::Sequential, 0)
        .model_template()
        .unwrap();
    for shape in head..head + assets::STAIR_TEMPLATE_COUNT {
        let template = runtime.model_templates()[shape as usize];
        assert_eq!(template.flags, assets::MODEL_TEMPLATE_FLAG_STAIR);
        for quad in template_quads(&runtime, shape) {
            assert_ne!(
                runtime.material(quad.material).flags & assets::MATERIAL_FLAG_ALPHA_BLEND,
                0
            );
        }
    }
}

#[test]
fn a_template_override_that_does_not_copy_its_span_is_rejected() {
    let base = super::exclusions::model(VisualKind::Model, &[(0, 2)], 1);
    let glass = json!({"material": {"states": ["Blending"]}});
    let mut overlay = compile(&model_binding(glass), &base, &keys()).overlay;
    let (_, head) = overlay.template_overrides[0];
    overlay.model_templates[head as usize].flags = assets::MODEL_TEMPLATE_FLAG_TORCH;
    assert!(base.with_block_overlay(2, &overlay).is_err());
}

#[test]
fn a_cutout_binding_keeps_cauldron_water_blended_and_the_overlay_valid() {
    let water = assets::MATERIAL_FLAG_ALPHA_BLEND | assets::MATERIAL_FLAG_CAULDRON_WATER;
    let cutout = json!({"material": {"defines": ["ALPHA_TEST"], "states": ["DisableCulling"]}});
    let model = |flags| super::exclusions::model_with(VisualKind::Model, &[(0, 2)], &[1], 0, flags);
    let plain = compile(&model_binding(cutout.clone()), &model(0), &keys());
    let base = model(water);
    let compiled = compile(&model_binding(cutout), &base, &keys());
    assert_eq!(
        compiled.gaps.approximated_materials,
        plain.gaps.approximated_materials + 1,
        "the kept water material counts as approximated"
    );
    let runtime = base
        .with_block_overlay(2, &compiled.overlay)
        .expect("the pack's overlay stays valid");
    let bound = runtime.resolve(NetworkIdMode::Sequential, 0);
    let template = bound.model_template().unwrap();
    assert_ne!(
        template,
        base.resolve(NetworkIdMode::Sequential, 0)
            .model_template()
            .unwrap()
    );
    let quads = template_quads(&runtime, template);
    assert_eq!(quads.len(), 2);
    for quad in quads {
        let material = runtime.material(quad.material);
        assert_eq!(material.flags, water, "the water keeps its base flags");
        assert_eq!(material.glow_mask, assets::NO_MASK);
        assert_eq!(
            quad.flags & assets::MODEL_QUAD_FLAG_TWO_SIDED,
            0,
            "and its sidedness"
        );
    }
}

#[test]
fn a_vanilla_model_whose_later_quad_fails_admits_none_of_its_materials() {
    let record = first_record();
    let document = json!({
        "format_version": "1.0.0",
        "materials": {"example:glass": {"material": {"states": ["Blending"]}}},
        "bindings": [{"block": record.name.as_ref(), "material": "example:glass"}]
    });
    let base = super::exclusions::model_with(VisualKind::Model, &[(0, 2)], &[1, 2], 0, 0);
    let compiled = compile(&bound_stack(&document), &base, &second_material_unsourced());
    assert!(
        compiled.overlay.template_overrides.is_empty(),
        "the second quad has no terrain art"
    );
    assert!(
        compiled.overlay.materials[1..]
            .iter()
            .all(|material| material.flags & assets::MATERIAL_FLAG_ALPHA_BLEND == 0),
        "the first quad's bound copy is released"
    );
}

/// The fixture's keys with material 2 naming a terrain key no stack defines.
fn second_material_unsourced() -> MaterialKeys {
    keys_with_sources(None, "absent")
}

/// The fixture's keys with the terrain keys materials 1 and 2 copy their art from replaced;
/// `None` keeps material 1's.
fn keys_with_sources(first: Option<&str>, second: &str) -> MaterialKeys {
    let keys = keys();
    let terrain = keys
        .terrain_entries()
        .map(|(key, value)| (key.into(), value.clone()))
        .collect::<Vec<_>>();
    let materials = keys
        .material_sources()
        .map(|(id, source)| {
            let mut source = source.clone();
            match (id, first) {
                (1, Some(key)) => source.key = key.into(),
                (2, _) => source.key = second.into(),
                _ => {}
            }
            (id, source)
        })
        .collect::<Vec<_>>();
    let blocks = keys.block_sources().to_vec();
    keys.with_sources(terrain, materials, blocks)
}

#[test]
fn a_released_texture_slot_takes_no_texture_set_surfaces_to_its_next_texture() {
    let record = first_record();
    let document = json!({
        "format_version": "1.0.0",
        "materials": {"example:glass": {"material": {"states": ["Blending"]}}},
        "bindings": [{"block": record.name.as_ref(), "material": "example:glass"}]
    });
    let surface = || png(16, 16, |x, _| [128 + x as u8, 128, 255, 255]);
    // Material 1 varies over a texture set and a missing raster, so admitting it fails and
    // releases the set's slot, which material 2 then takes.
    let stack = bound_stack_with(
        &document,
        &json!({}),
        json!({"copied": {"textures": {"variations": [
            {"path": "textures/copied"}, {"path": "textures/missing"}
        ]}}}),
        vec![
            (
                "textures/copied.texture_set.json",
                json!({"format_version": "1.16.100", "minecraft:texture_set": {
                    "color": "copied", "normal": "copied_normal",
                    "metalness_emissive_roughness": [0, 255, 128]
                }})
                .to_string()
                .into_bytes(),
            ),
            (
                "textures/copied.png",
                png(16, 16, |_, _| [40, 90, 140, 255]),
            ),
            ("textures/copied_normal.png", surface()),
        ],
    );
    let base = super::exclusions::model_with(VisualKind::Model, &[(0, 2)], &[1, 2], 0, 0);
    let compiled = compile(&stack, &base, &keys_with_sources(Some("copied"), "state"));
    assert!(
        compiled.overlay.enhanced.is_none(),
        "the released texture's surfaces do not follow its slot"
    );
    base.with_block_overlay(2, &compiled.overlay)
        .expect("the overlay names only its own slots");
}

#[test]
fn a_blend_binding_on_a_two_sided_cutout_keeps_the_binding() {
    let two_sided = assets::MATERIAL_FLAG_ALPHA_CUTOUT | assets::MATERIAL_FLAG_TWO_SIDED;
    let glass = json!({"material": {"states": ["Blending", "DisableCulling"]}});
    let model = |flags| super::exclusions::model_with(VisualKind::Model, &[(0, 2)], &[1], 0, flags);
    let plain = compile(&model_binding(glass.clone()), &model(0), &keys());
    let base = model(two_sided);
    let compiled = compile(&model_binding(glass), &base, &keys());
    assert_eq!(
        compiled.gaps.approximated_materials,
        plain.gaps.approximated_materials
    );
    let runtime = base.with_block_overlay(2, &compiled.overlay).unwrap();
    let template = runtime
        .resolve(NetworkIdMode::Sequential, 0)
        .model_template()
        .unwrap();
    for quad in template_quads(&runtime, template) {
        let flags = runtime.material(quad.material).flags;
        assert_eq!(
            flags & (assets::MATERIAL_FLAG_ALPHA_BLEND | assets::MATERIAL_FLAG_ALPHA_CUTOUT),
            assets::MATERIAL_FLAG_ALPHA_BLEND
        );
        assert_eq!(flags & assets::MATERIAL_FLAG_TWO_SIDED, 0);
        assert_ne!(
            quad.flags & assets::MODEL_QUAD_FLAG_TWO_SIDED,
            0,
            "the blended quad is two-sided"
        );
    }
}
