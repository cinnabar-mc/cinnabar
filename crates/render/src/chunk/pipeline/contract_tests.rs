use super::*;

/// Only transparent water needs the biome lattice and distance fade.
#[test]
fn depth_writing_liquids_skip_water_vertex_work() {
    for compact in [false, true] {
        let [.., transparent, depth] = descriptors::build(compact, false);
        let liquid = include_str!("../../liquid.wesl");
        for (descriptor, source, water) in [
            (unit_descriptor(&depth), liquid, false),
            (depth, liquid, false),
            (
                transparent,
                include_str!("../../transparent_terrain.wesl"),
                true,
            ),
        ] {
            let vertex = &descriptor.vertex;
            let definitions: Vec<&str> = vertex
                .shader_defs
                .iter()
                .filter_map(|def| match def {
                    bevy::shader::ShaderDefVal::Bool(name, true) => Some(name.as_ref()),
                    _ => None,
                })
                .collect();
            let source = crate::shader_source::composed(source, &definitions);
            let module = naga::front::wgsl::parse_str(&source).unwrap();
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
            let reads = |entry: &str, group, binding| {
                let index = module
                    .entry_points
                    .iter()
                    .position(|ep| ep.name == entry)
                    .unwrap();
                module.global_variables.iter().any(|(handle, global)| {
                    global.binding == Some(naga::ResourceBinding { group, binding })
                        && !info.get_entry_point(index)[handle].is_empty()
                })
            };
            let name = vertex.entry_point.as_deref().unwrap();
            for binding in [7, crate::material_shader::BIOME_QUERY_TABLES_BINDING, 15] {
                assert_eq!(
                    reads(name, 0, binding),
                    water,
                    "{name} {definitions:?} binding {binding}"
                );
            }
            if !water {
                let fragment = descriptor.fragment.as_ref().unwrap();
                assert_eq!(vertex.shader_defs, fragment.shader_defs);
                assert!(!reads(name, 1, 0), "lighting uses the fragment lightmap");
                assert!(reads(name, 0, 11), "animation clock");
                let fragment = fragment.entry_point.as_deref().unwrap();
                assert!(
                    module
                        .entry_points
                        .iter()
                        .filter(|ep| ep.stage == naga::ShaderStage::Fragment)
                        .map(|ep| ep.name.as_str())
                        .eq([fragment]),
                    "the depth-writing module should omit the transparent fragment"
                );
                assert!(reads(fragment, 1, 0), "lightmap");
                assert!(reads(fragment, 0, 15), "fog");
            }
        }
    }
}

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
        for format in render_scene::SCENE_FORMATS {
            let key = ChunkPipelineKey {
                msaa,
                format,
                tint_cache: false,
            };
            for (variants, cutout) in [
                (&mut pipelines.variants, true),
                (&mut pipelines.solid_variants, false),
                (&mut pipelines.model_variants, false),
                (&mut pipelines.depth_liquid_variants, false),
                (&mut pipelines.transparent_variants, false),
                (&mut pipelines.mixed_variants, false),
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
        for format in render_scene::SCENE_FORMATS {
            let key = ChunkPipelineKey {
                msaa,
                format,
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
                    &mut pipelines.mixed_variants,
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
                    let def = descriptors::ORDERED_FACES_DEF;
                    let ordered = descriptor.vertex.shader_defs.contains(&def.into());
                    crate::shader_source::composed(
                        source,
                        if ordered {
                            std::slice::from_ref(&def)
                        } else {
                            &[]
                        },
                    )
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
                    if blended {
                        format.remove_srgb_suffix()
                    } else {
                        format
                    }
                );
                assert_eq!(
                    fragment_state
                        .shader_defs
                        .contains(&"NATIVE_GAMMA_BLEND".into()),
                    blended && format.has_srgb_suffix()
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
    use crate::shader_test_support::{loads_uniform_field, uniform_span};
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
            assert_eq!(
                uniform_span(&module, 0, 15),
                crate::atmosphere_render::AtmosphereUniform::min_size().get(),
                "{name} {definitions:?} declares the whole uploaded uniform"
            );
            assert!(
                loads_uniform_field(&module, 0, 15, "fog_gamma"),
                "{name} {definitions:?}"
            );
            assert!(
                !loads_uniform_field(&module, 0, 15, "fog_color_start"),
                "{name} {definitions:?}"
            );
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
        for format in render_scene::SCENE_FORMATS {
            let key = ChunkPipelineKey {
                msaa,
                format,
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
            for format in render_scene::SCENE_FORMATS {
                let mut ids = Vec::new();
                pipelines
                    .prewarm(
                        cache,
                        WarmView {
                            msaa,
                            format,
                            shader_pack: false,
                            output: None,
                        },
                        &mut ids,
                    )
                    .unwrap();
                let key = ChunkPipelineKey {
                    msaa,
                    format,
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

/// Only a bound cache enables reads, even when some entries still need baking.
#[test]
fn tint_cache_key_selects_cached_terrain_only_when_bound() {
    let (mut app, _) = crate::queue_review_support::app();
    let mut cache = app.world_mut().remove_resource::<PipelineCache>().unwrap();
    let def = crate::chunk::gpu::tint_cache::SHADER_DEF;
    let key = |tint_cache| ChunkPipelineKey {
        msaa: Msaa::Off,
        format: render_scene::SCENE_COLOR_FORMAT,
        tint_cache,
    };
    let cached_descriptors = descriptors::build(false, true);
    for index in [0, 1, 2] {
        let mut variants =
            Variants::new(ChunkPipelineSpecializer, cached_descriptors[index].clone());
        let cached = variants.specialize(&cache, key(true)).unwrap();
        let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, cached);
        assert!(
            descriptor.vertex.shader_defs.contains(&def.into()),
            "a bound cache keeps the cached terrain program"
        );
        let uncached = variants.specialize(&cache, key(false)).unwrap();
        let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, uncached);
        assert!(
            !descriptor.vertex.shader_defs.contains(&def.into()),
            "without a cache binding the terrain program computes the blend"
        );
    }
    let mut liquid = Variants::new(ChunkPipelineSpecializer, cached_descriptors[4].clone());
    for bound in [true, false] {
        let id = liquid.specialize(&cache, key(bound)).unwrap();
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

/// The mask of a `value & MASK != 0` condition.
fn tested_bits(
    module: &naga::Module,
    function: &naga::Function,
    condition: naga::Handle<naga::Expression>,
) -> Option<u32> {
    use naga::{BinaryOperator, Expression, Literal};
    let literal = |expression: naga::Handle<Expression>| match function.expressions[expression] {
        Expression::Literal(Literal::U32(value)) => Some(value),
        Expression::Constant(constant) => {
            match module.global_expressions[module.constants[constant].init] {
                Expression::Literal(Literal::U32(value)) => Some(value),
                _ => None,
            }
        }
        _ => None,
    };
    let Expression::Binary {
        op: BinaryOperator::NotEqual,
        left,
        right,
    } = function.expressions[condition]
    else {
        return None;
    };
    let Expression::Binary {
        op: BinaryOperator::And,
        right: mask,
        ..
    } = function.expressions[left]
    else {
        return None;
    };
    literal(mask).filter(|_| literal(right) == Some(0))
}

/// Whether `expression` asks for the size of a texture array, as every atlas page is.
fn queries_page_size(
    module: &naga::Module,
    function: &naga::Function,
    expression: naga::Handle<naga::Expression>,
) -> bool {
    let naga::Expression::ImageQuery {
        image,
        query: naga::ImageQuery::Size { .. },
    } = function.expressions[expression]
    else {
        return false;
    };
    let ty = match function.expressions[image] {
        naga::Expression::FunctionArgument(index) => function.arguments[index as usize].ty,
        naga::Expression::GlobalVariable(global) => module.global_variables[global].ty,
        ref other => panic!("unsupported image operand {other:?}"),
    };
    matches!(
        module.types[ty].inner,
        naga::TypeInner::Image { arrayed: true, .. }
    )
}

/// Collects the bit test guarding each page-size query that `block` or its callees run;
/// `None` marks a query no bit test guards. The multisampled footprint's own query is exempt.
fn page_size_query_guards(
    module: &naga::Module,
    function: &naga::Function,
    block: &naga::Block,
    guard: Option<u32>,
    guards: &mut Vec<Option<u32>>,
) {
    for statement in block.iter() {
        match statement {
            naga::Statement::Emit(range) => {
                for expression in range.clone() {
                    if queries_page_size(module, function, expression) {
                        guards.push(guard);
                    }
                }
            }
            naga::Statement::Block(inner) => {
                page_size_query_guards(module, function, inner, guard, guards);
            }
            naga::Statement::If {
                condition,
                accept,
                reject,
            } => {
                let accepted = tested_bits(module, function, *condition).or(guard);
                page_size_query_guards(module, function, accept, accepted, guards);
                page_size_query_guards(module, function, reject, guard, guards);
            }
            naga::Statement::Switch { cases, .. } => {
                for case in cases {
                    page_size_query_guards(module, function, &case.body, guard, guards);
                }
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                page_size_query_guards(module, function, body, guard, guards);
                page_size_query_guards(module, function, continuing, guard, guards);
            }
            naga::Statement::Call { function, .. } => {
                let callee = &module.functions[*function];
                // The multisampled cutout footprint measures its contour in page texels.
                if callee
                    .name
                    .as_deref()
                    .is_some_and(|name| name.ends_with("cutout_alpha_array"))
                {
                    continue;
                }
                page_size_query_guards(module, callee, &callee.body, guard, guards);
            }
            _ => {}
        }
    }
}

/// Compare clamped corners and fractional levels with the four-texel terrain lookup.
#[test]
fn terrain_lightmap_matches_bilinear_sampling_at_edges_and_interior() {
    let Some(gpu) = crate::gpu_snapshot::Gpu::for_fixture("terrain lightmap interpolation") else {
        return;
    };
    let table: [[f32; 4]; 256] = std::array::from_fn(|index| {
        let level = index as f32 / 255.0;
        [level, 1.0 - level, level * level, 1.0]
    });
    let lightmap = gpu.lightmap(bytemuck::cast_slice(&table));
    let mut source = crate::shader_source::standalone(include_str!("../../lighting.wesl"), &[])
        .replace("@group(1) @binding(0)", "@group(0) @binding(0)");
    source.push_str(
        r#"
@group(0) @binding(1) var<storage, read_write> results: array<vec4<u32>>;
@compute @workgroup_size(1)
fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
    let levels = vec2(f32(id.x % 64u), f32(id.x / 64u)) * 0.25;
    let p = clamp(levels * (16.0 / 15.0) - vec2(0.5), vec2(0.0), vec2(15.0));
    let lo = vec2<u32>(floor(p));
    let hi = min(lo + vec2(1u), vec2(15u));
    let f = p - vec2<f32>(lo);
    let expected = mix(
        mix(native_light_texel(lo.x + 16u * lo.y), native_light_texel(hi.x + 16u * lo.y), f.x),
        mix(native_light_texel(lo.x + 16u * hi.y), native_light_texel(hi.x + 16u * hi.y), f.x),
        f.y,
    );
    let actual = terrain_light_colour(levels);
    results[id.x] = vec4(vec3<u32>(actual != expected), 1u);
}
"#,
    );
    let results = gpu.compute_readback(
        &source,
        &[wgpu::BindGroupEntry {
            binding: 0,
            resource: lightmap.as_entire_binding(),
        }],
        1,
        64 * 64,
        64 * 64,
    );
    for (index, result) in results.into_iter().enumerate() {
        assert_eq!(
            result,
            [0, 0, 0, 1],
            "quarter levels ({}, {})",
            index % 64,
            index / 64
        );
    }
}

/// Every cube fragment samples, so textures that fill their page must not pay for a size query.
#[test]
fn cube_fragments_query_texture_sizes_only_for_rescaled_references() {
    assert_guarded_page_queries("cube", include_str!("../../chunk.wesl"));
}

/// Model and liquid sampling share the same full-page shortcut on all terrain paths.
#[test]
fn model_and_liquid_fragments_only_query_sizes_for_rescaled_references() {
    for (name, shader) in [
        ("model", include_str!("../../model.wesl")),
        ("liquid", include_str!("../../liquid.wesl")),
        (
            "transparent",
            include_str!("../../transparent_terrain.wesl"),
        ),
    ] {
        assert_guarded_page_queries(name, shader);
    }
}

/// Checks each reachable size query against full-page and rescaled GPU references.
fn assert_guarded_page_queries(name: &str, shader: &str) {
    use crate::material_shader::gpu_grid_texture_ref;
    let page_size = assets::TILE_SIZE;
    for definitions in [
        &[][..],
        &["PACKED_TERRAIN"][..],
        &["TERRAIN_UNITS"][..],
        &[crate::alpha_coverage::SHADER_DEF][..],
    ] {
        let source = crate::shader_source::composed(shader, definitions);
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        for entry in &module.entry_points {
            if entry.stage != naga::ShaderStage::Fragment {
                continue;
            }
            let label = format!("{name} {definitions:?} {}", entry.name);
            let mut guards = Vec::new();
            page_size_query_guards(
                &module,
                &entry.function,
                &entry.function.body,
                None,
                &mut guards,
            );
            assert!(!guards.is_empty(), "{label} still rescales pack textures");
            for guard in guards {
                let mask = guard.unwrap_or_else(|| panic!("{label} always queries a size"));
                for page in 0..assets::MAX_TEXTURE_PAGES as u32 {
                    for layer in [0, assets::TEXTURE_LAYER_MASK] {
                        let reference = assets::TextureRef::new(page, layer).unwrap();
                        let encode =
                            |size, grid| gpu_grid_texture_ref(reference, size, page_size, grid);
                        assert_eq!(encode([page_size; 2], 0) & mask, 0, "{label}");
                        for rescaled in [
                            encode([1, page_size], 0),
                            encode([page_size, assets::MAX_TILE_SIZE], 0),
                            encode([page_size; 2], 1),
                            encode([page_size; 2], assets::TERRAIN_QUAD_SHIFT_MASK as u8),
                        ] {
                            assert_ne!(rescaled & mask, 0, "{label} {rescaled:#x}");
                        }
                    }
                }
            }
        }
    }
}

/// Renders every page through the cube sampler and coverage helper, repeating and minifying.
fn cube_reference_pixels(
    gpu: &crate::gpu_snapshot::Gpu,
    atlas: &wgpu::TextureView,
    references: &[u32],
) -> Vec<u8> {
    use crate::material_shader::{NATIVE_LEAF_SAMPLER_BINDING, NATIVE_LEAF_TEXTURE_BINDINGS};
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        ..crate::material_shader::native_leaf_sampler_descriptor()
    });
    let mut bindings: Vec<_> = NATIVE_LEAF_TEXTURE_BINDINGS
        .into_iter()
        .map(|binding| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(atlas),
        })
        .collect();
    for binding in [6, NATIVE_LEAF_SAMPLER_BINDING] {
        bindings.push(wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::Sampler(&sampler),
        });
    }
    let source = format!(
        r#"{}
@vertex fn reference_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {{
    let uv = vec2(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4(uv * 2.0 - vec2(1.0), 0.5, 1.0);
}}
@fragment fn reference_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {{
    let references = array({});
    let reference = references[(u32(position.x) / 32u) % {}u];
    // Three repeats per cell keep pixel centres off texel edges.
    let uv = fract(position.xy / 32.0) * 3.0 - vec2(0.5);
    let gradient = f32(u32(position.y) / 64u) * 0.25;
    let dx = vec2(gradient, 0.0);
    let dy = vec2(0.0, gradient);
    let sampled = sample_material_texture_ref(reference, uv, dx, dy, 0u);
    let cutout = cube_alpha_footprint(reference, uv, dx, dy, sampled, 0u);
    return vec4(sampled.rg, cutout.coverage, 1.0);
}}
"#,
        crate::shader_source::standalone(
            include_str!("../../chunk.wesl"),
            &[crate::alpha_coverage::SHADER_DEF],
        ),
        references
            .iter()
            .map(|reference| format!("{reference}u"))
            .collect::<Vec<_>>()
            .join(", "),
        references.len(),
    );
    gpu.render(
        &source,
        "reference_vertex",
        &[crate::gpu_snapshot::Draw {
            fragment: "reference_fragment",
            vertices: 0..3,
            bindings: &bindings,
            blend: None,
            write_depth: true,
        }],
    )
}

/// Skipping the size query must address the texels and mips that rescaling by one does.
#[test]
fn page_filling_cube_textures_sample_like_explicitly_sized_ones() {
    use crate::material_shader::gpu_grid_texture_ref;
    use wgpu::util::DeviceExt;
    let Some(gpu) = crate::gpu_snapshot::Gpu::for_fixture("page-filling cube textures") else {
        return;
    };
    let side = assets::TILE_SIZE;
    let base: Vec<_> = (0..side * side)
        .flat_map(|pixel| {
            let (x, y) = (pixel % side, pixel / side);
            let alpha = if (x / 3 + y / 3).is_multiple_of(2) {
                255
            } else {
                0
            };
            [(x * 16) as u8, (y * 16) as u8, 0, alpha]
        })
        .collect();
    let texels: Vec<_> = assets::build_legacy_terrain_mip_chain(&base, side)
        .unwrap()
        .iter()
        .flat_map(|mip| mip.rgba8.to_vec())
        .collect();
    let atlas = gpu
        .device
        .create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("page-filling texture"),
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                mip_level_count: assets::MIP_COUNT,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                texture_binding_view_dimension: None,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &texels,
        )
        .create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
    // A page size of zero makes the encoder spell out dimensions that equal the page's.
    let references = |page_size| -> Vec<_> {
        (0..assets::MAX_TEXTURE_PAGES as u32)
            .map(|page| {
                let reference = assets::TextureRef::new(page, 0).unwrap();
                gpu_grid_texture_ref(reference, [side; 2], page_size, 0)
            })
            .collect()
    };
    let (filling, sized) = (references(side), references(0));
    assert!(
        filling
            .iter()
            .zip(&sized)
            .all(|(left, right)| left != right)
    );
    let actual = cube_reference_pixels(&gpu, &atlas, &filling);
    let expected = cube_reference_pixels(&gpu, &atlas, &sized);
    let pixels = actual.as_chunks::<4>().0;
    assert!(
        pixels.iter().any(|pixel| pixel != &pixels[0]),
        "the fixture draws a varied texture"
    );
    for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert!(
            actual.abs_diff(*expected) <= 1,
            "byte {index}: {actual} instead of {expected}"
        );
    }
}

#[test]
fn solid_model_units_keep_cube_winding_and_omit_discard_and_alpha_coverage() {
    use crate::chunk::pipeline::units::{MODEL_CUTOUT, MODEL_SOLID};
    let (mut app, _) = crate::queue_review_support::app();
    let mut cache = app.world_mut().remove_resource::<PipelineCache>().unwrap();
    let mut pipelines = ChunkPipeline::from_world(&mut World::new());
    for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
        let key = ChunkPipelineKey {
            msaa,
            format: render_scene::SCENE_COLOR_FORMAT,
            tint_cache: false,
        };
        let mut descriptor = |i: usize| {
            let id = pipelines.unit_variants[i].specialize(&cache, key).unwrap();
            crate::queue_review_support::queued_descriptor(&mut cache, id).clone()
        };
        let solid = descriptor(MODEL_SOLID);
        let cutout = descriptor(MODEL_CUTOUT);
        assert_eq!(solid.primitive, descriptor(0).primitive);
        assert_eq!(
            solid.primitive.cull_mode,
            Some(bevy::render::render_resource::Face::Back)
        );
        assert_eq!(cutout.primitive.cull_mode, None);
        assert!(!solid.multisample.alpha_to_coverage_enabled);
        assert_eq!(
            cutout.multisample.alpha_to_coverage_enabled,
            msaa.samples() > 1
        );
        assert_eq!(solid.depth_stencil, cutout.depth_stencil);
        assert_eq!(
            solid.fragment.unwrap().entry_point.as_deref(),
            Some("fragment_solid")
        );
    }
    let source =
        crate::shader_source::standalone(include_str!("../../model.wesl"), &["TERRAIN_UNITS"]);
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    for (entry, expected) in [("fragment_solid", false), ("fragment", true)] {
        let function = &module
            .entry_points
            .iter()
            .find(|item| item.name == entry)
            .unwrap()
            .function;
        assert_eq!(discards(&module, &function.body), expected);
    }
}
