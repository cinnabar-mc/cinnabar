use super::*;

#[test]
fn liquid_vertex_shader_avoids_dynamic_constant_array_access() {
    let source = crate::shader_source::composed(include_str!("../../liquid.wesl"), &[]);
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    for (_, function) in module.functions.iter() {
        for (_, expression) in function.expressions.iter() {
            if let naga::Expression::Access { base, .. } = *expression
                && let naga::Expression::Constant(constant) = function.expressions[base]
            {
                assert!(
                    !matches!(
                        module.types[module.constants[constant].ty].inner,
                        naga::TypeInner::Array { .. }
                    ),
                    "runtime access to a constant array in {:?}",
                    function.name,
                );
            }
        }
    }
}

#[test]
fn cutout_cube_offset_does_not_move_adjacent_opaque_models_or_liquids() {
    let (mut app, _) = crate::queue_review_support::app();
    let mut cache = app.world_mut().remove_resource::<PipelineCache>().unwrap();
    let mut pipelines = ChunkPipeline::from_world(&mut World::new());
    for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
        for hdr in [false, true] {
            let key = ChunkPipelineKey {
                msaa,
                hdr,
                enhanced: false,
                tint_cache: false,
            };
            for (variants, cutout) in [
                (&mut pipelines.variants, true),
                (&mut pipelines.solid_variants, false),
                (&mut pipelines.model_variants, false),
                (&mut pipelines.depth_liquid_variants, false),
                (&mut pipelines.transparent_variants, false),
            ]
            .into_iter()
            .chain(
                pipelines
                    .unit_variants
                    .iter_mut()
                    .enumerate()
                    .map(|(index, variants)| (variants, index == 1)),
            ) {
                let id = variants.specialize(&cache, key).unwrap();
                let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, id);
                let depth = descriptor.depth_stencil.as_ref().unwrap();
                assert_eq!(depth.bias.constant, 0);
                assert_eq!(depth.bias.clamp, 0.0);
                if cutout {
                    assert!(
                        depth.bias.slope_scale < 0.0,
                        "reverse-Z cutout offset recedes"
                    );
                } else {
                    assert_eq!(depth.bias.slope_scale, 0.0);
                }
            }
        }
    }
}

#[test]
fn vanilla_base_pipeline_construction_matches_baseline() {
    let (mut app, _) = crate::queue_review_support::app();
    let mut cache = app.world_mut().remove_resource::<PipelineCache>().unwrap();
    let mut pipelines = ChunkPipeline::from_world(&mut World::new());
    for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
        for hdr in [false, true] {
            let key = ChunkPipelineKey {
                msaa,
                hdr,
                enhanced: false,
                tint_cache: false,
            };
            for (variants, shader, source, blended) in [
                (
                    &mut pipelines.variants,
                    CHUNK_SHADER_HANDLE,
                    include_str!("../../chunk.wesl"),
                    false,
                ),
                (
                    &mut pipelines.model_variants,
                    MODEL_SHADER_HANDLE,
                    include_str!("../../model.wesl"),
                    false,
                ),
                (
                    &mut pipelines.transparent_variants,
                    TRANSPARENT_SHADER_HANDLE,
                    include_str!("../../transparent_terrain.wesl"),
                    true,
                ),
                (
                    &mut pipelines.depth_liquid_variants,
                    LIQUID_SHADER_HANDLE,
                    include_str!("../../liquid.wesl"),
                    false,
                ),
            ] {
                let id = variants.specialize(&cache, key).unwrap();
                let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, id);
                assert_eq!(descriptor.multisample.count, msaa.samples());
                assert_eq!(
                    descriptor.multisample.alpha_to_coverage_enabled,
                    msaa.samples() > 1 && !blended && shader != LIQUID_SHADER_HANDLE
                );
                assert_eq!(descriptor.primitive.cull_mode, None);
                assert_eq!(
                    descriptor.primitive.front_face,
                    if shader == LIQUID_SHADER_HANDLE {
                        bevy::render::render_resource::FrontFace::Cw
                    } else {
                        bevy::render::render_resource::FrontFace::Ccw
                    }
                );
                assert_eq!(descriptor.vertex.shader, shader);
                let fragment_state = descriptor.fragment.as_ref().unwrap();
                assert_eq!(fragment_state.shader, shader);
                // The transparent shader composes the liquid and model modules; only the
                // composer can resolve their shared names.
                let module = if shader == TRANSPARENT_SHADER_HANDLE {
                    crate::shader_source::composed(source, &[])
                } else {
                    crate::shader_source::standalone(source, &[])
                };
                let module = naga::front::wgsl::parse_str(&module).unwrap();
                for (stage, name) in [
                    (
                        naga::ShaderStage::Vertex,
                        descriptor.vertex.entry_point.as_deref(),
                    ),
                    (
                        naga::ShaderStage::Fragment,
                        fragment_state.entry_point.as_deref(),
                    ),
                ] {
                    let candidates = module
                        .entry_points
                        .iter()
                        .filter(|entry| entry.stage == stage);
                    assert_eq!(
                        candidates
                            .filter(|entry| name.is_none_or(|name| entry.name == name))
                            .count(),
                        1,
                        "the selected entry point must exist and be unambiguous"
                    );
                }
                let colour = fragment_state.targets[0].as_ref().unwrap();
                assert_eq!(
                    colour.format,
                    if hdr {
                        render_scene::SCENE_HDR_FORMAT
                    } else if blended {
                        render_scene::SCENE_COLOR_FORMAT.remove_srgb_suffix()
                    } else {
                        render_scene::SCENE_COLOR_FORMAT
                    }
                );
                assert_eq!(
                    fragment_state
                        .shader_defs
                        .contains(&"NATIVE_GAMMA_BLEND".into()),
                    blended && !hdr
                );
                assert_eq!(colour.blend, blended.then_some(BlendState::ALPHA_BLENDING));
                assert_eq!(
                    colour.write_mask,
                    if blended {
                        ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE
                    } else {
                        ColorWrites::ALL
                    }
                );
                let depth = descriptor.depth_stencil.as_ref().unwrap();
                assert_eq!(depth.format, CORE_3D_DEPTH_FORMAT);
                assert_eq!(depth.depth_compare, Some(CompareFunction::GreaterEqual));
                assert_eq!(depth.depth_write_enabled, Some(true));
                for definition in descriptor
                    .vertex
                    .shader_defs
                    .iter()
                    .chain(&fragment_state.shader_defs)
                {
                    let name = match definition {
                        bevy::shader::ShaderDefVal::Bool(name, _)
                        | bevy::shader::ShaderDefVal::Int(name, _)
                        | bevy::shader::ShaderDefVal::UInt(name, _) => name,
                    };
                    assert!(
                        name != "ENHANCED" && name != "ENHANCED_SHADOW",
                        "vanilla specialization must keep Enhanced lighting disabled"
                    );
                }
            }
        }
    }
}

#[test]
fn world_bindings_are_visible_to_the_stages_that_use_them() {
    let layout = opaque_chunk_bind_group_layout();
    for source in [
        include_str!("../../chunk.wesl"),
        include_str!("../../model.wesl"),
        include_str!("../../liquid.wesl"),
    ] {
        crate::shader_test_support::assert_binding_visibility(
            &crate::shader_source::standalone(source, &[]),
            0,
            &layout,
        );
    }
    crate::shader_test_support::assert_binding_visibility(
        &crate::shader_source::composed(include_str!("../../transparent_terrain.wesl"), &[]),
        0,
        &chunk_bind_group_layout(),
    );
}

/// Fog is one colour per frame, so no terrain fragment may load the linear value to encode it.
#[test]
fn ordinary_terrain_reads_the_prepared_encoded_fog() {
    for (name, source) in [
        ("cube", include_str!("../../chunk.wesl")),
        ("model", include_str!("../../model.wesl")),
        ("liquid", include_str!("../../liquid.wesl")),
        (
            "transparent",
            include_str!("../../transparent_terrain.wesl"),
        ),
    ] {
        for definitions in [
            &[][..],
            &["NATIVE_GAMMA_BLEND"][..],
            &["ALPHA_TO_COVERAGE"][..],
            &["PACKED_TERRAIN"][..],
        ] {
            let source = crate::shader_source::composed(source, definitions);
            let module = naga::front::wgsl::parse_str(&source).unwrap();
            let slot = naga::ResourceBinding {
                group: 0,
                binding: 15,
            };
            let (atmosphere, variable) = module
                .global_variables
                .iter()
                .find(|(_, variable)| variable.binding == Some(slot))
                .expect("terrain binds the atmosphere uniform");
            let naga::TypeInner::Struct { members, span } = &module.types[variable.ty].inner else {
                panic!("{name}: the atmosphere uniform is a struct");
            };
            assert_eq!(
                u64::from(*span),
                crate::atmosphere_render::AtmosphereUniform::min_size().get(),
                "{name} {definitions:?} declares the whole uploaded uniform"
            );
            // A colour swizzle loads the whole member; reading only `.w` does not.
            let loads_colour = |field: &str| {
                let field = members
                    .iter()
                    .position(|member| member.name.as_deref() == Some(field))
                    .expect("atmosphere field") as u32;
                module
                    .functions
                    .iter()
                    .map(|(_, function)| function)
                    .chain(module.entry_points.iter().map(|entry| &entry.function))
                    .any(|function| {
                        function.expressions.iter().any(|(_, expression)| {
                            let naga::Expression::Load { pointer } = *expression else {
                                return false;
                            };
                            let naga::Expression::AccessIndex { base, index } =
                                function.expressions[pointer]
                            else {
                                return false;
                            };
                            index == field
                                && matches!(
                                    function.expressions[base],
                                    naga::Expression::GlobalVariable(global) if global == atmosphere
                                )
                        })
                    })
            };
            assert!(loads_colour("fog_gamma"), "{name} {definitions:?}");
            assert!(!loads_colour("fog_color_start"), "{name} {definitions:?}");
        }
    }
}

/// Whether `function` or anything it calls can discard.
fn discards(module: &naga::Module, block: &naga::Block) -> bool {
    block.iter().any(|statement| match statement {
        naga::Statement::Kill => true,
        naga::Statement::Block(inner) => discards(module, inner),
        naga::Statement::If { accept, reject, .. } => {
            discards(module, accept) || discards(module, reject)
        }
        naga::Statement::Switch { cases, .. } => {
            cases.iter().any(|case| discards(module, &case.body))
        }
        naga::Statement::Loop {
            body, continuing, ..
        } => discards(module, body) || discards(module, continuing),
        naga::Statement::Call { function, .. } => {
            discards(module, &module.functions[*function].body)
        }
        _ => false,
    })
}

#[test]
fn solid_cube_pipeline_culls_back_faces_without_fragment_discards() {
    let (mut app, _) = crate::queue_review_support::app();
    let mut cache = app.world_mut().remove_resource::<PipelineCache>().unwrap();
    let mut pipelines = ChunkPipeline::from_world(&mut World::new());
    let source = crate::shader_source::standalone(include_str!("../../chunk.wesl"), &[]);
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    let entry = |name: &str| {
        let entry = module.entry_points.iter().find(|entry| entry.name == name);
        &entry.expect("fragment entry exists").function.body
    };
    assert!(
        discards(&module, entry("fragment")),
        "cutout keeps its gates"
    );
    assert!(!discards(&module, entry("fragment_solid")));
    for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
        for hdr in [false, true] {
            let key = ChunkPipelineKey {
                msaa,
                hdr,
                enhanced: false,
                tint_cache: false,
            };
            let solid = pipelines.solid_variants.specialize(&cache, key).unwrap();
            let solid = crate::queue_review_support::queued_descriptor(&mut cache, solid).clone();
            let cutout = pipelines.variants.specialize(&cache, key).unwrap();
            let cutout = crate::queue_review_support::queued_descriptor(&mut cache, cutout);
            assert_eq!(
                solid.primitive.cull_mode,
                Some(bevy::render::render_resource::Face::Back)
            );
            assert_eq!(cutout.primitive.cull_mode, None);
            let fragment = solid.fragment.as_ref().unwrap();
            assert_eq!(fragment.entry_point.as_deref(), Some("fragment_solid"));
            // Solid cubes retain their own culling and full sample coverage.
            let mut expected = cutout.clone();
            expected.label = solid.label.clone();
            expected.primitive.cull_mode = solid.primitive.cull_mode;
            expected.depth_stencil.as_mut().unwrap().bias = default();
            expected.fragment.as_mut().unwrap().entry_point = fragment.entry_point.clone();
            expected.multisample.alpha_to_coverage_enabled = false;
            // Coverage specializes both stages, so solid drops the definition from each.
            expected
                .vertex
                .shader_defs
                .retain(|definition| definition != &crate::alpha_coverage::SHADER_DEF.into());
            expected
                .fragment
                .as_mut()
                .unwrap()
                .shader_defs
                .retain(|definition| definition != &crate::alpha_coverage::SHADER_DEF.into());
            assert_eq!(format!("{solid:?}"), format!("{expected:?}"));
        }
    }
}

#[test]
fn cutout_pipeline_warmup_covers_every_sample_count() {
    use crate::pipeline_warmup::{PrewarmPipelines, WarmView};
    let (app, _) = crate::queue_review_support::app();
    let cache = app.world().resource::<PipelineCache>();
    let mut pipelines = ChunkPipeline::from_world(&mut World::new());
    for unit_supported in [false, true] {
        pipelines.unit_supported = unit_supported;
        for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
            for hdr in [false, true] {
                let mut ids = Vec::new();
                pipelines
                    .prewarm(
                        cache,
                        WarmView {
                            msaa,
                            hdr,
                            enhanced: false,
                            shader_pack: false,
                            output: None,
                        },
                        &mut ids,
                    )
                    .unwrap();
                let key = ChunkPipelineKey {
                    msaa,
                    hdr,
                    enhanced: false,
                    tint_cache: false,
                };
                for variants in [&mut pipelines.variants, &mut pipelines.model_variants] {
                    assert!(ids.contains(&variants.specialize(cache, key).unwrap()));
                }
                for variants in &mut pipelines.unit_variants {
                    assert_eq!(
                        ids.contains(&variants.specialize(cache, key).unwrap()),
                        unit_supported
                    );
                }
            }
        }
    }
}

/// The tint-cache bit keeps the cached cube program only while a complete cache is bound;
/// programs that never read the cache never gain its definition.
#[test]
fn tint_cache_key_selects_the_cached_cube_program_only_when_bound() {
    let (mut app, _) = crate::queue_review_support::app();
    let mut cache = app.world_mut().remove_resource::<PipelineCache>().unwrap();
    let def = crate::chunk::gpu::tint_cache::SHADER_DEF;
    let key = |tint_cache| ChunkPipelineKey {
        msaa: Msaa::Off,
        hdr: false,
        enhanced: false,
        tint_cache,
    };
    let cached_descriptors = descriptors::build(false, true);
    for index in [0, 1] {
        let mut variants =
            Variants::new(ChunkPipelineSpecializer, cached_descriptors[index].clone());
        let cached = variants.specialize(&cache, key(true)).unwrap();
        let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, cached);
        assert!(
            descriptor.vertex.shader_defs.contains(&def.into()),
            "a bound cache keeps the cached cube program"
        );
        let uncached = variants.specialize(&cache, key(false)).unwrap();
        let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, uncached);
        assert!(
            !descriptor.vertex.shader_defs.contains(&def.into()),
            "without a complete cache the cube program computes the blend"
        );
    }
    let mut model = Variants::new(ChunkPipelineSpecializer, cached_descriptors[2].clone());
    for bound in [true, false] {
        let id = model.specialize(&cache, key(bound)).unwrap();
        let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, id);
        assert!(
            !descriptor.vertex.shader_defs.contains(&def.into()),
            "programs that never read the cache never gain its definition"
        );
    }
    let mut uncached_cube = Variants::new(
        ChunkPipelineSpecializer,
        descriptors::build(false, false)[0].clone(),
    );
    let id = uncached_cube.specialize(&cache, key(true)).unwrap();
    let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, id);
    assert!(
        !descriptor.vertex.shader_defs.contains(&def.into()),
        "a descriptor built without the cache has no cached program to select"
    );
}
