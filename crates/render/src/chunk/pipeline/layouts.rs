use crate::chunk::*;
use crate::device_settings::vertex_storage_buffers;

#[cfg(test)]
mod cutout_contact_tests;
pub(in crate::chunk) mod descriptors;
mod terrain_blend;
mod terrain_cutout;

// Packed liquid corners run opposite to cube/model corners. Native's outward
// winding is preserved without reversing the index buffer shared with cubes; the
// transparent pipeline, which also draws models, flips the facing test for water instead.
const LIQUID_FRONT_FACE: bevy::render::render_resource::FrontFace =
    bevy::render::render_resource::FrontFace::Cw;

/// Vertex storage slots used by the preferred world layout.
pub fn required_vertex_storage_buffers() -> u32 {
    vertex_storage_buffers(&chunk_bind_group_layout())
}

/// Minimum storage slots used by the compact terrain layout.
pub fn minimum_vertex_storage_buffers() -> u32 {
    vertex_storage_buffers(&compact_chunk_bind_group_layout())
}

pub(in crate::chunk) struct ChunkPipelineSpecializer;

#[derive(Resource)]
pub(crate) struct ChunkPipeline {
    pub(in crate::chunk) variants: Variants<RenderPipeline, ChunkPipelineSpecializer>,
    pub(in crate::chunk) unit_variants: [Variants<RenderPipeline, ChunkPipelineSpecializer>; 4],
    pub(in crate::chunk) unit_supported: bool,
    pub(in crate::chunk) compact: bool,
    /// Whether the opaque layout binds the per-quad tint cache; see
    /// [`crate::chunk::gpu::tint_cache`].
    pub(in crate::chunk) tint_cache: bool,
    pub(in crate::chunk) solid_variants: Variants<RenderPipeline, ChunkPipelineSpecializer>,
    pub(in crate::chunk) model_variants: Variants<RenderPipeline, ChunkPipelineSpecializer>,
    /// Sorted transparent liquid and model draws, one pipeline so they never switch programs.
    pub(in crate::chunk) transparent_variants: Variants<RenderPipeline, ChunkPipelineSpecializer>,
    pub(in crate::chunk) depth_liquid_variants: Variants<RenderPipeline, ChunkPipelineSpecializer>,
    pub(in crate::chunk) bind_group_layout: BindGroupLayoutDescriptor,
    pub(in crate::chunk) transparent_bind_group_layout: BindGroupLayoutDescriptor,
}

impl FromWorld for ChunkPipeline {
    fn from_world(world: &mut World) -> Self {
        let compact = world.get_resource::<RenderDevice>().is_some_and(|device| {
            device.limits().max_storage_buffers_per_shader_stage < required_vertex_storage_buffers()
        });
        let downlevel = world
            .get_resource::<bevy::render::renderer::RenderAdapter>()
            .map(|adapter| adapter.get_downlevel_capabilities().flags);
        let tint_cache = crate::chunk::gpu::tint_cache::requested()
            && world
                .get_resource::<RenderDevice>()
                .zip(downlevel)
                .is_some_and(|(device, downlevel)| {
                    crate::chunk::gpu::tint_cache::supported(
                        compact,
                        downlevel,
                        &device.limits(),
                        required_vertex_storage_buffers(),
                    )
                });
        let [
            descriptor,
            solid_descriptor,
            model_descriptor,
            transparent_descriptor,
            depth_liquid_descriptor,
        ] = descriptors::build(compact, tint_cache);
        let bind_group_layout = descriptor.layout[0].clone();
        let transparent_bind_group_layout = transparent_descriptor.layout[0].clone();
        let unit_variants = [
            &solid_descriptor,
            &descriptor,
            &model_descriptor,
            &depth_liquid_descriptor,
        ]
        .map(|descriptor| Variants::new(ChunkPipelineSpecializer, unit_descriptor(descriptor)));
        Self {
            compact,
            tint_cache,
            unit_variants,
            unit_supported: false,
            variants: Variants::new(ChunkPipelineSpecializer, descriptor),
            solid_variants: Variants::new(ChunkPipelineSpecializer, solid_descriptor),
            model_variants: Variants::new(ChunkPipelineSpecializer, model_descriptor),
            transparent_variants: Variants::new(ChunkPipelineSpecializer, transparent_descriptor),
            depth_liquid_variants: Variants::new(ChunkPipelineSpecializer, depth_liquid_descriptor),
            bind_group_layout,
            transparent_bind_group_layout,
        }
    }
}

/// Reuses all raster state and reconstruction, changing only how the vertex addresses arrive.
fn unit_descriptor(source: &RenderPipelineDescriptor) -> RenderPipelineDescriptor {
    let mut descriptor = source.clone();
    descriptor.vertex.buffers.clear();
    descriptor.vertex.entry_point = Some("vertex_unit".into());
    descriptor.vertex.shader_defs.push("TERRAIN_UNITS".into());
    descriptor
        .fragment
        .as_mut()
        .expect("terrain fragment")
        .shader_defs
        .push("TERRAIN_UNITS".into());
    descriptor.layout.push(super::units::bind_group_layout());
    descriptor
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, SpecializerKey)]
pub(in crate::chunk) struct ChunkPipelineKey {
    pub(in crate::chunk) msaa: Msaa,
    pub(in crate::chunk) hdr: bool,
    pub(in crate::chunk) enhanced: bool,
    /// Whether this frame binds a complete per-quad tint cache (see
    /// [`crate::chunk::gpu::tint_cache::TintCacheState::covers`]). Only cube programs
    /// carry the cache definition; callers pass false for every other program.
    pub(in crate::chunk) tint_cache: bool,
}

impl Specializer<RenderPipeline> for ChunkPipelineSpecializer {
    type Key = ChunkPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        // The cached cube vertex program draws a cache miss untinted (see `chunk.wesl`), so
        // it may be selected only while a complete cache is bound: with no cache, a failed
        // allocation or quads past the cache's entries, the uncached program computes the
        // blend instead. Only cube descriptors carry the definition, so stripping it is a
        // no-op for every other program.
        if !key.tint_cache {
            let cache_def = crate::chunk::gpu::tint_cache::SHADER_DEF.into();
            descriptor
                .vertex
                .shader_defs
                .retain(|definition| definition != &cache_def);
        }
        descriptor.multisample.count = key.msaa.samples();
        let cutout = descriptor.fragment.as_ref().is_some_and(|fragment| {
            fragment.entry_point.as_deref() == Some("fragment")
                && (fragment.shader == CHUNK_SHADER_HANDLE
                    || fragment.shader == MODEL_SHADER_HANDLE)
        });
        crate::alpha_coverage::apply(descriptor, cutout);
        let native_gamma =
            super::super::transparent::gamma_pass::admitted(key.hdr, key.msaa, key.enhanced)
                && descriptor
                    .fragment
                    .as_ref()
                    .unwrap()
                    .shader_defs
                    .contains(&"NATIVE_GAMMA_BLEND".into());
        if !native_gamma {
            descriptor
                .fragment
                .as_mut()
                .unwrap()
                .shader_defs
                .retain(|definition| definition != &"NATIVE_GAMMA_BLEND".into());
        }
        descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap()
            .format = if key.hdr {
            render_scene::SCENE_HDR_FORMAT
        } else if native_gamma {
            render_scene::SCENE_COLOR_FORMAT.remove_srgb_suffix()
        } else {
            render_scene::SCENE_COLOR_FORMAT
        };
        #[cfg(feature = "enhanced")]
        if render_model::enhanced_rendering_enabled() && key.enhanced {
            descriptor
                .layout
                .push(crate::enhanced::enhanced_view_layout());
            descriptor.vertex.shader_defs.push("ENHANCED".into());
            descriptor
                .fragment
                .as_mut()
                .unwrap()
                .shader_defs
                .push("ENHANCED".into());
        }
        Ok(key)
    }
}

/// Vertex buffer 0 of every opaque terrain pipeline: per vertex, its vertex index, then the
/// first instance the builtin instance index lacks. Vertex fetch applies the draw's base vertex
/// on every backend, unlike the builtin `vertex_index` of DX12 count draws.
pub(crate) fn draw_offsets_layout() -> bevy::mesh::VertexBufferLayout {
    use bevy::{
        mesh::VertexBufferLayout,
        render::render_resource::{VertexAttribute, VertexFormat, VertexStepMode},
    };
    VertexBufferLayout {
        array_stride: crate::chunk::gpu_cull::model::OFFSET_ENTRY_BYTES,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![VertexAttribute {
            format: VertexFormat::Uint32x2,
            offset: 0,
            shader_location: 0,
        }],
    }
}

/// Omits sorted transparency refs so Metal has room for vertex offsets and buffer sizes.
pub(crate) fn opaque_chunk_bind_group_layout() -> BindGroupLayoutDescriptor {
    let mut layout = chunk_bind_group_layout();
    layout
        .entries
        .retain(|entry| entry.binding != TRANSPARENT_REFS_BINDING);
    layout
}

/// Keeps the three large streams separate and packs the remaining tables into binding two.
pub(crate) fn compact_chunk_bind_group_layout() -> BindGroupLayoutDescriptor {
    let mut layout = chunk_bind_group_layout();
    layout.entries.retain_mut(|entry| {
        if !matches!(
            entry.ty,
            BindingType::Buffer {
                ty: BufferBindingType::Storage { .. },
                ..
            }
        ) {
            return true;
        }
        if entry.binding == 2 {
            entry.visibility = ShaderStages::VERTEX_FRAGMENT;
        }
        matches!(entry.binding, 1 | 2 | 7 | 13)
    });
    layout
}

/// Shared vertex-pulling bindings used by world rendering and shadow casters.
pub(crate) fn chunk_bind_group_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "chunk vertex-pulling bind group layout",
        &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: Some(ViewUniform::min_size()),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 3,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 4,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 5,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 19,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 20,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 21,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 16,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 17,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 22,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 23,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 24,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 6,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 7,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 8,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 9,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 10,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 11,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: Some(ChunkAnimationClock::min_size()),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 12,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 13,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: TRANSPARENT_REFS_BINDING,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 15,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: Some(crate::atmosphere_render::AtmosphereUniform::min_size()),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: crate::material_shader::NATIVE_LEAF_SAMPLER_BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
            BindGroupLayoutEntry {
                binding: crate::material_shader::BIOME_QUERY_TABLES_BINDING,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(
                        (meshing::biome_lattice::BIOME_QUERY_TABLE_WORDS * 4) as u64,
                    ),
                },
                count: None,
            },
        ],
    )
}

#[cfg(test)]
mod enhanced_tests {
    use super::*;

    /// Recreates the vanilla specialization before the Enhanced extension.
    fn vanilla_descriptor(msaa: Msaa, hdr: bool) -> RenderPipelineDescriptor {
        let mut descriptor = RenderPipelineDescriptor {
            fragment: Some(FragmentState {
                targets: vec![Some(ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        };
        descriptor.multisample.count = msaa.samples();
        descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap()
            .format = if hdr {
            render_scene::SCENE_HDR_FORMAT
        } else {
            render_scene::SCENE_COLOR_FORMAT
        };
        descriptor
    }

    #[test]
    fn disabled_enhanced_keeps_vanilla_descriptor_and_shader_defs_identical() {
        for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
            for hdr in [false, true] {
                let mut before = vanilla_descriptor(Msaa::Off, false);
                ChunkPipelineSpecializer
                    .specialize(
                        ChunkPipelineKey {
                            msaa,
                            hdr,
                            enhanced: false,
                            tint_cache: false,
                        },
                        &mut before,
                    )
                    .unwrap();
                let mut after = vanilla_descriptor(Msaa::Off, false);
                ChunkPipelineSpecializer
                    .specialize(
                        ChunkPipelineKey {
                            msaa,
                            hdr,
                            enhanced: true,
                            tint_cache: false,
                        },
                        &mut after,
                    )
                    .unwrap();
                assert_eq!(format!("{before:?}"), format!("{after:?}"));
            }
        }
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    /// Capable GPUs retain the original separate storage layouts for every terrain pass.
    #[test]
    fn desktop_terrain_keeps_the_existing_storage_layout() {
        for available in [
            required_vertex_storage_buffers(),
            required_vertex_storage_buffers() + 1,
        ] {
            let (device, _) = wgpu::Device::noop(&wgpu::DeviceDescriptor {
                required_limits: wgpu::Limits {
                    max_storage_buffers_per_shader_stage: available,
                    ..default()
                },
                ..default()
            });
            let mut world = World::new();
            world.insert_resource(RenderDevice::from(device));
            world.init_resource::<ChunkPipeline>();
            let pipeline = world.resource::<ChunkPipeline>();
            assert!(!pipeline.compact);
            // Without an adapter reporting compute support the tint cache stays out.
            assert_eq!(pipeline.bind_group_layout, opaque_chunk_bind_group_layout());
            assert_eq!(
                pipeline.transparent_bind_group_layout,
                chunk_bind_group_layout()
            );
        }
    }

    #[test]
    fn compact_layout_matches_its_requirement_and_all_terrain_programs() {
        let layout = compact_chunk_bind_group_layout();
        assert_eq!(
            vertex_storage_buffers(&layout),
            minimum_vertex_storage_buffers()
        );
        assert!(minimum_vertex_storage_buffers() <= 4);
        for source in [
            include_str!("../../chunk.wesl"),
            include_str!("../../model.wesl"),
            include_str!("../../liquid.wesl"),
            include_str!("../../transparent_terrain.wesl"),
        ] {
            crate::shader_test_support::assert_binding_visibility(
                &crate::shader_source::composed(source, &["PACKED_TERRAIN"]),
                0,
                &layout,
            );
        }
    }
    #[test]
    fn review_render_storage_budget_covers_the_actual_layout() {
        let count = chunk_bind_group_layout()
            .entries
            .iter()
            .filter(|entry| {
                entry.visibility.contains(ShaderStages::VERTEX)
                    && matches!(
                        entry.ty,
                        BindingType::Buffer {
                            ty: BufferBindingType::Storage { .. },
                            ..
                        }
                    )
            })
            .count() as u32;
        assert!(
            count <= required_vertex_storage_buffers(),
            "layout needs {count} vertex storage slots"
        );
    }
}

#[cfg(test)]
#[path = "contract_tests.rs"]
mod contract_tests;

impl crate::pipeline_warmup::PrewarmPipelines for ChunkPipeline {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        let key = |tint_cache| ChunkPipelineKey {
            msaa: view.msaa,
            hdr: view.hdr,
            enhanced: view.enhanced,
            tint_cache,
        };
        for variants in [
            &mut self.variants,
            &mut self.solid_variants,
            &mut self.model_variants,
            &mut self.transparent_variants,
            &mut self.depth_liquid_variants,
        ] {
            ids.push(variants.specialize(cache, key(false))?);
        }
        if self.unit_supported && !view.enhanced {
            for variants in &mut self.unit_variants {
                ids.push(variants.specialize(cache, key(false))?);
            }
        }
        // A supported cache can still be absent or incomplete on a frame, which draws the
        // uncached program, so warm the cached cube programs too.
        if self.tint_cache {
            ids.push(self.variants.specialize(cache, key(true))?);
            ids.push(self.solid_variants.specialize(cache, key(true))?);
            if self.unit_supported && !view.enhanced {
                ids.push(self.unit_variants[0].specialize(cache, key(true))?);
                ids.push(self.unit_variants[1].specialize(cache, key(true))?);
            }
        }
        Ok(())
    }
}
