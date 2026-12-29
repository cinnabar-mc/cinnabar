//! RenderChunk interpolates light coordinates, then samples the byte lightmap.

use crate::gpu_snapshot;
use crate::material_shader;
use crate::shader_source;

use gpu_snapshot::{Draw, Gpu};

const WITNESS_BINDING: u32 = 28;

/// Samples the byte-quantized reference table at interpolated terrain light levels.
fn native_sample(table: &[[f32; 4]], levels: [f32; 2]) -> [f32; 3] {
    let side = table.len().isqrt();
    let coordinate = levels
        .map(|level| (level * side as f32 / (side - 1) as f32 - 0.5).clamp(0.0, (side - 1) as f32));
    filtered_sample(table, coordinate)
}

/// Bilinear reference in texel space, where integer coordinates are texel centers.
fn filtered_sample(table: &[[f32; 4]], coordinate: [f32; 2]) -> [f32; 3] {
    let side = table.len().isqrt();
    let lower = coordinate.map(|value| value.floor() as usize);
    let upper = lower.map(|value| (value + 1).min(side - 1));
    let fraction = std::array::from_fn::<_, 2, _>(|axis| coordinate[axis] - lower[axis] as f32);
    std::array::from_fn(|channel| {
        let byte = |block: usize, sky: usize| {
            (table[sky * side + block][channel].clamp(0.0, 1.0) * 255.0).floor() / 255.0
        };
        let lerp = |a, b, t| a + (b - a) * t;
        lerp(
            lerp(
                byte(lower[0], lower[1]),
                byte(upper[0], lower[1]),
                fraction[0],
            ),
            lerp(
                byte(lower[0], upper[1]),
                byte(upper[0], upper[1]),
                fraction[0],
            ),
            fraction[1],
        )
    })
}

/// Quarter-texel weights on multiples of 16 yield exact bytes even for a four-way blend.
#[test]
fn fractional_terrain_light_matches_exactly_representable_bilinear_products() {
    let Some(gpu) = Gpu::for_fixture("exact fractional lightmap") else {
        return;
    };
    let table: [[f32; 4]; 256] = std::array::from_fn(|index| {
        let (x, y) = (index & 15, index >> 4);
        [16 * x, 16 * y, 16 * (x & 1) * (y & 1), 255].map(|byte| byte as f32 / 255.0)
    });
    let view = gpu.lightmap(bytemuck::cast_slice(&table));
    let mut source = shader_source::standalone(include_str!("../../src/lighting.wesl"), &[])
        .replace("@group(1) @binding(0)", "@group(0) @binding(0)");
    source.push_str(
        r#"
@vertex fn probe_vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - vec2(1.0), 0.5, 1.0);
}
@fragment fn probe_fragment(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let texel = terrain_light_levels(u32(p.x)) + vec2(0.25, 0.75);
    return vec4(terrain_light_colour((texel + vec2(0.5)) * (15.0 / 16.0)), 1.0);
}
"#,
    );
    let pixels = gpu.render(
        &source,
        "probe_vertex",
        &[Draw {
            fragment: "probe_fragment",
            vertices: 0..3,
            bindings: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
            blend: None,
            write_depth: false,
        }],
    );
    for index in 0..table.len() {
        let texel = [(index & 15) as f32 + 0.25, (index >> 4) as f32 + 0.75];
        let expected = filtered_sample(&table, texel.map(|v| v.min(15.0)));
        assert_eq!(
            pixels[4 * index..4 * index + 3],
            expected.map(|c| (c * 255.0).round() as u8),
            "{texel:?}"
        );
    }
}

/// Every column is a packed light pair. Rows probe exact centers, actor half steps,
/// terrain endpoints and fractional interpolants, including the clamped borders.
#[test]
fn filtered_lightmap_matches_the_reference_in_each_dimension_and_effect() {
    use render_model::{LightmapInputs, lightmap_sky_darken};
    use render_scene::{AtmosphereFrame, SkyKind};

    let Some(gpu) = Gpu::for_fixture("filtered world lightmap") else {
        return;
    };
    let mut source = shader_source::standalone(include_str!("../../src/lighting.wesl"), &[])
        .replace("@group(1) @binding(0)", "@group(0) @binding(0)");
    source.push_str(
        r#"
@vertex fn probe_vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - vec2(1.0), 0.5, 1.0);
}
@fragment fn probe_fragment(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let sample = u32(p.x);
    let row = u32(p.y);
    if (row == 0u) { return vec4(native_light_texel(sample), 1.0); }
    if (row == 1u) { return vec4(actor_light_colour(sample), 1.0); }
    let offset = vec2(f32((row - 2u) & 3u), f32(((row - 2u) >> 2u) & 3u)) * 0.25;
    return vec4(terrain_light_colour(terrain_light_levels(sample) + offset), 1.0);
}
"#,
    );
    for (sky, ticks, flash) in [
        (SkyKind::Overworld, 6_000.0, 0.0),
        (SkyKind::Overworld, 18_000.0, 0.0),
        (SkyKind::Overworld, 18_000.0, 1.0),
        (SkyKind::Nether, 12_000.0, 0.0),
        (SkyKind::End, 18_000.0, 0.0),
    ] {
        let frame = AtmosphereFrame::from_bedrock_time(ticks, 0.0, 0.0)
            .with_sky_kind(sky)
            .with_lightning_flash(flash);
        let base = LightmapInputs {
            sky_darken: lightmap_sky_darken(
                frame.celestial_angle(),
                frame.rain_level(),
                frame.lightning_flash(),
            ),
            sunrise: frame.sunrise_band(),
            lightning: frame.lightning_flash() > 0.0,
            ambient_adjustment: true,
            ..Default::default()
        };
        for inputs in [
            base,
            LightmapInputs {
                night_vision: 1.0,
                brightness: 0.5,
                ..base
            },
            LightmapInputs {
                brightness: 0.85,
                darkness: 0.35,
                darkness_pulse: 0.2,
                ..base
            },
        ] {
            let table = inputs.build();
            let view = gpu.lightmap(bytemuck::cast_slice(&table));
            let pixels = gpu.render(
                &source,
                "probe_vertex",
                &[Draw {
                    fragment: "probe_fragment",
                    vertices: 0..3,
                    bindings: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                    blend: None,
                    write_depth: false,
                }],
            );
            for (index, entry) in table.iter().enumerate() {
                let levels = [(index & 15) as f32, (index >> 4) as f32];
                assert_eq!(
                    pixels[4 * index..4 * index + 4],
                    entry.map(|value| (value * 255.0).floor() as u8),
                    "{sky:?}, {levels:?} center"
                );
                for row in 1..18 {
                    let expected = if row == 1 {
                        filtered_sample(&table, levels.map(|level| (level - 0.5).max(0.0)))
                    } else {
                        let offset = [((row - 2) % 4) as f32 * 0.25, ((row - 2) / 4) as f32 * 0.25];
                        native_sample(&table, [levels[0] + offset[0], levels[1] + offset[1]])
                    };
                    let start = (row * gpu_snapshot::SNAPSHOT_SIDE as usize + index) * 4;
                    // Hardware may round between the two filter axes before attachment conversion.
                    for (actual, channel) in pixels[start..start + 3].iter().zip(expected) {
                        assert!(
                            actual.abs_diff((channel * 255.0).round() as u8) <= 1,
                            "{sky:?}, {levels:?}, row {row}: {actual} vs {}",
                            channel * 255.0
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn terrain_fragments_sample_interpolated_levels_not_interpolated_light_rgb() {
    let Some(gpu) = Gpu::for_fixture("terrain light coordinate witness") else {
        return;
    };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("terrain light coordinate witness"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &[255; 4],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        texture.size(),
    );
    let atlas = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = gpu.device.create_sampler(&Default::default());
    let view = gpu.buffer(&[0.0; 104], wgpu::BufferUsages::UNIFORM);
    let records = gpu.buffer(&[0.0], wgpu::BufferUsages::STORAGE);
    let tints = gpu.buffer(
        &[0.0; 8 + assets::seasonal_foliage::SEASONAL_FOLIAGE_COUNT * 4],
        wgpu::BufferUsages::STORAGE,
    );
    let query_tables = gpu.words(
        &meshing::biome_lattice::query_table_words(),
        wgpu::BufferUsages::UNIFORM,
    );
    let mut atmosphere = [0.0; 40];
    atmosphere[20] = 100.0;
    let atmosphere = gpu.buffer(&atmosphere, wgpu::BufferUsages::UNIFORM);
    let mut table = render_model::LightmapInputs::default().build();
    let side = table.len().isqrt();
    // Deliberately nonlinear RGB distinguishes coordinate lookup from the
    // former vertex-colour shortcut even when both corner pixels agree.
    for (index, entry) in table.iter_mut().enumerate() {
        let block = (index % side) as f32 / (side - 1) as f32;
        let sky = (index / side) as f32 / (side - 1) as f32;
        *entry = [
            0.07 + 0.8 * sky.powi(3),
            0.05 + 0.8 * block.powi(2),
            0.03 + 0.8 * sky * block,
            1.0,
        ];
    }
    let lightmap = gpu.lightmap(bytemuck::cast_slice(&table));
    let mut failures = Vec::new();
    for (kind, shader, fragments) in [
        (
            "model",
            include_str!("../../src/model.wesl"),
            &["fragment", "fragment_blend"][..],
        ),
        (
            "cube",
            include_str!("../../src/chunk.wesl"),
            &["fragment"][..],
        ),
    ] {
        let vertex = if kind == "model" {
            MODEL_VERTEX
        } else {
            CUBE_VERTEX
        };
        let source = format!(
            "{}\n{VERTEX}\n{vertex}",
            shader_source::standalone(shader, &[])
        )
        .replace("@group(1) @binding(0)", "@group(0) @binding(27)")
        .replace("WITNESS_BINDING", &WITNESS_BINDING.to_string());
        for (lower, upper) in [
            ([0.0, 13.0], [0.0, 15.0]),
            ([0.0, 0.0], [15.0, 15.0]),
            ([3.0, 12.0], [13.0, 2.0]),
            ([0.0, 0.0], [0.0, 0.0]),
            ([15.0, 15.0], [15.0, 15.0]),
        ] {
            let case = gpu.buffer(
                &[lower[0], lower[1], 0.0, 0.0, upper[0], upper[1], 0.0, 0.0],
                wgpu::BufferUsages::STORAGE,
            );
            let mut bindings = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: view.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: material_shader::NATIVE_LEAF_TEXTURE_BINDINGS[0],
                    resource: wgpu::BindingResource::TextureView(&atlas),
                },
                wgpu::BindGroupEntry {
                    binding: material_shader::NATIVE_LEAF_TEXTURE_BINDINGS[1],
                    resource: wgpu::BindingResource::TextureView(&atlas),
                },
                wgpu::BindGroupEntry {
                    binding: material_shader::NATIVE_LEAF_TEXTURE_BINDINGS[2],
                    resource: wgpu::BindingResource::TextureView(&atlas),
                },
                wgpu::BindGroupEntry {
                    binding: material_shader::NATIVE_LEAF_TEXTURE_BINDINGS[3],
                    resource: wgpu::BindingResource::TextureView(&atlas),
                },
                wgpu::BindGroupEntry {
                    binding: material_shader::NATIVE_LEAF_TEXTURE_BINDINGS[4],
                    resource: wgpu::BindingResource::TextureView(&atlas),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: atmosphere.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: WITNESS_BINDING,
                    resource: case.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 27,
                    resource: wgpu::BindingResource::TextureView(&lightmap),
                },
            ];
            if kind == "model" {
                bindings.push(wgpu::BindGroupEntry {
                    binding: material_shader::NATIVE_LEAF_SAMPLER_BINDING,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                });
            }
            if kind == "cube" {
                bindings.extend([
                    wgpu::BindGroupEntry {
                        binding: material_shader::BIOME_QUERY_TABLES_BINDING,
                        resource: query_tables.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: records.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: tints.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: material_shader::NATIVE_LEAF_SAMPLER_BINDING,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                ]);
            }
            for &fragment in fragments {
                let pixels = gpu.render_srgb(
                    &source,
                    "terrain_witness_vertex",
                    &[Draw {
                        fragment,
                        vertices: 0..6,
                        bindings: &bindings,
                        blend: None,
                        write_depth: true,
                    }],
                );
                for x in [0, 32, 64, 128, 192, 255] {
                    let fraction = (x as f32 + 0.5) / 256.0;
                    let levels = std::array::from_fn(|axis| {
                        lower[axis] + (upper[axis] - lower[axis]) * fraction
                    });
                    let expected = native_sample(&table, levels);
                    let offset = (128 * 256 + x) * 4;
                    for channel in 0..3 {
                        let native = expected[channel] * 255.0;
                        let actual = pixels[offset + channel];
                        if (f32::from(actual) - native).abs() > 1.5 {
                            failures.push(format!("{kind}/{fragment} {lower:?}->{upper:?} x{x} c{channel}: got{actual}, native{native:.3}"));
                        }
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const VERTEX: &str = r#"
struct TerrainWitness { lower: vec4<f32>, upper: vec4<f32> }
@group(0) @binding(WITNESS_BINDING) var<storage, read> terrain_witness: TerrainWitness;
fn witness_corner(index: u32) -> vec2<f32> {
    return array(vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0))[index];
}
fn witness_sample(corner: vec2<f32>) -> u32 {
    let levels = mix(terrain_witness.lower.xy, terrain_witness.upper.xy, corner.x);
    return u32(levels.x) | (u32(levels.y) << 4u);
}
"#;

const MODEL_VERTEX: &str = r#"
@vertex fn terrain_witness_vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    let corner = witness_corner(index);
    var out = invisible_vertex();
    out.clip_position = vec4(corner * 2.0 - vec2(1.0), 0.5, 1.0);
    out.uv = vec2(0.5);
    out.native_light_levels = terrain_light_levels(witness_sample(corner));
    out.native_ao_face = 1.0;
    out.tint_gamma = vec3(1.0);
    out.visibility = model_visibility(MODEL_VISIBLE | MODEL_TWO_SIDED, vec3(0u));
    return out;
}
"#;

const CUBE_VERTEX: &str = r#"
@vertex fn terrain_witness_vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    let corner = witness_corner(index);
    var out: VertexOutput;
    out.clip_position = vec4(corner * 2.0 - vec2(1.0), 0.5, 1.0);
    out.uv = vec2(0.5);
    out.native_light_levels = terrain_light_levels(witness_sample(corner));
    out.native_ao_face = 1.0;
    return out;
}
"#;
