use crate::material_shader;
use crate::shader_source;

#[test]
fn native_leaf_face_policy_uses_the_carrier_flag() {
    let material = material_shader::source(include_str!("../../src/material.wesl"));
    assert!(material.contains(&format!(
        "const TWO_SIDED: u32 = {}u;",
        assets::MATERIAL_FLAG_TWO_SIDED
    )));
    assert!(material.contains("return front || (flags & TWO_SIDED) != 0u;"));
    let chunk = include_str!("../../src/chunk.wesl");
    assert_eq!(
        chunk.matches("@builtin(front_facing) front: bool").count(),
        1
    );
    assert_eq!(
        chunk
            .matches("if (!material_face_is_visible(in.material_flags, front)) { discard; }")
            .count(),
        1
    );
    // Installed native RenderChunk AlphaTest passes (1.26.51.01 Metal) test
    // alpha at .5. SeasonsOn writes opaque alpha; SeasonsOff preserves the
    // sampled alpha. This test does not claim native MSAA/A2C coverage parity.
    // Deep leaves have no cutout flag.
    let source = shader_source::standalone(chunk, &[]);
    assert_eq!(
        shader_source::alpha_discard_threshold(&source, "fragment"),
        Some(0.5)
    );
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn native_leaf_colour_is_world_material_gated() {
    let material = material_shader::source(include_str!("../../src/material.wesl"));
    assert!(material.contains(&format!(
        "const NATIVE_LEAF_COLOUR: u32 = {}u;",
        assets::MATERIAL_FLAG_NATIVE_LEAF_COLOUR
    )));
    assert!(material.contains("return (flags & NATIVE_LEAF_COLOUR) != 0u;"));
    let chunk = include_str!("../../src/chunk.wesl");
    let ordinary = shader_source::preprocess(chunk, &[]);
    assert!(ordinary.contains("let native_colour = native_masked_cube_colour("));
    assert!(ordinary.contains("out.native_light_levels = terrain_light_levels(light_sample);"));
    assert!(ordinary.contains("if (tint_kind != 0u)"));
    assert!(ordinary.contains("textureSampleGrad(native_leaf_textures_page_0"));
    assert!(ordinary.contains("textureSampleGrad(native_leaf_textures_page_1"));
    assert!(!ordinary.contains("tint_to_gamma(vec4(texture_gamma"));
}

#[test]
fn alternate_atlas_views_and_native_sampler_fit_baseline_limits() {
    let baseline = wgpu::Limits::default();
    assert!(material_shader::chunk_atlas_views_fit(&baseline));
    let required = material_shader::CHUNK_SAMPLED_TEXTURE_BINDINGS;
    let mut limits = baseline;
    limits.max_sampled_textures_per_shader_stage = required - 1;
    assert!(!material_shader::chunk_atlas_views_fit(&limits));
    limits.max_sampled_textures_per_shader_stage = required;
    assert!(material_shader::chunk_atlas_views_fit(&limits));
    limits.max_bindings_per_bind_group = material_shader::BIOME_QUERY_TABLES_BINDING;
    assert!(!material_shader::chunk_atlas_views_fit(&limits));
    limits.max_bindings_per_bind_group += 1;
    assert!(material_shader::chunk_atlas_views_fit(&limits));
    limits.max_samplers_per_shader_stage = material_shader::CHUNK_SAMPLER_COUNT - 1;
    assert!(!material_shader::chunk_atlas_views_fit(&limits));
    let sampler = material_shader::native_leaf_sampler_descriptor();
    assert_eq!(sampler.min_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.mag_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.mipmap_filter, wgpu::MipmapFilterMode::Linear);
    assert_eq!(sampler.address_mode_u, wgpu::AddressMode::ClampToEdge);
    assert_eq!(sampler.address_mode_v, wgpu::AddressMode::ClampToEdge);
    assert_eq!(sampler.address_mode_w, wgpu::AddressMode::ClampToEdge);
}
