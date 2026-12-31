//! GPU particle atlas and instance uploads, with depth-writing, blended and additive draws.

use crate::queue_writes::ProfiledQueue as _;
use crate::shaderpack::effects::textures::SharedAtlasRelease;
use bevy::prelude::IntoScheduleConfigs;
use bevy::render::render_phase::AddRenderCommand;
use bevy::render::render_resource::ShaderType;
use render_scene::{ParticleGpuFrame, ParticleSimulation};

use std::{ops::Range, sync::Arc};

#[cfg(test)]
use bevy::prelude::Mut;
use bevy::{
    asset::{load_internal_asset, uuid_handle},
    core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, Transparent3d},
    ecs::{
        query::ROQueryItem,
        system::{
            SystemParamItem,
            lifetimeless::{Read, SRes},
        },
    },
    math::FloatOrd,
    platform::collections::HashMap,
    prelude::{
        App, BevyError, Commands, Entity, FromWorld, Handle, Msaa, Plugin, Query, Res, ResMut,
        Resource, Result, Shader, Vec3, Vec3A, World, default,
    },
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        extract_resource::ExtractResourcePlugin,
        render_phase::{
            DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand, RenderCommandResult,
            SetItemPipeline, SortedPhaseItem, SortedRenderPhase, TrackedRenderPass,
            ViewRangefinder3d, ViewSortedRenderPhases,
        },
        render_resource::{
            AddressMode, BindGroup, BindGroupEntry, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingResource, BindingType, BlendComponent, BlendFactor,
            BlendOperation, BlendState, Buffer, BufferBindingType, BufferDescriptor, BufferId,
            BufferSize, BufferUsages, Canonical, ColorTargetState, ColorWrites, CompareFunction,
            DepthStencilState, Extent3d, FilterMode, FragmentState, Origin3d, PipelineCache,
            RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType,
            SamplerDescriptor, ShaderStages, Specializer, SpecializerKey, TexelCopyBufferLayout,
            TexelCopyTextureInfo, Texture, TextureDescriptor, TextureDimension, TextureFormat,
            TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor,
            TextureViewDimension, Variants, VertexState,
        },
        renderer::{RenderDevice, RenderQueue},
        sync_world::MainEntity,
        view::{ExtractedView, RetainedViewEntity, ViewUniform, ViewUniformOffset, ViewUniforms},
    },
};

use particles::{ParticleBlend, ParticleInstance};

const PARTICLE_SHADER_HANDLE: Handle<Shader> = uuid_handle!("6b2f9c3e-4d1a-4e8b-9a57-3c0f1d7a2b64");
const INSTANCE_BYTES: u64 = std::mem::size_of::<ParticleInstance>() as u64;
const MIN_CAPACITY: usize = 256;
const MERGE_RETAINED_CAPACITY_FACTOR: usize = 4;

#[path = "particle_render/atlas.rs"]
mod atlas;

#[path = "particle_render/instance_upload.rs"]
mod instance_upload;

#[cfg(test)]
#[path = "particle_render/atlas_fault_tests.rs"]
mod atlas_fault_tests;

#[cfg(all(test, target_os = "macos"))]
#[path = "particle_render/upload_tests.rs"]
mod upload_tests;

#[cfg(test)]
#[path = "particle_render/tests.rs"]
pub(crate) mod tests;

#[derive(Debug, Clone, Copy, Default)]
pub struct ParticleRenderPlugin;

impl Plugin for ParticleRenderPlugin {
    fn build(&self, app: &mut App) {
        crate::upload_staging::install(app);
        crate::lighting::install(app);
        app.init_resource::<ParticleSimulation>()
            .init_resource::<ParticleGpuFrame>()
            .add_plugins(ExtractResourcePlugin::<ParticleGpuFrame>::default());
        load_internal_asset!(
            app,
            PARTICLE_SHADER_HANDLE,
            "particles.wesl",
            crate::shader_safety::from_wesl
        );
        crate::pipeline_warmup::register::<ParticlePipeline>(app);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        crate::transparent_phase::install(render_app);
        crate::world_passes::install(render_app);
        render_app
            .init_resource::<ParticlePipeline>()
            .init_resource::<ParticlePhase>()
            .add_render_command::<Transparent3d, DrawParticles<{ ParticleMode::Opaque as u8 }>>()
            .add_render_command::<Transparent3d, DrawParticles<{ ParticleMode::Blend as u8 }>>()
            .add_render_command::<Transparent3d, DrawParticles<{ ParticleMode::Add as u8 }>>()
            .add_systems(RenderStartup, init_particle_gpu)
            .configure_sets(Render, ParticleSystems.run_if(has_particle_work))
            .add_systems(
                Render,
                (
                    prepare_particle_resources
                        .run_if(crate::fast_replay::full_frame)
                        .in_set(RenderSystems::PrepareResources),
                    prepare_particle_bind_group.in_set(RenderSystems::PrepareBindGroups),
                    queue_particles
                        .in_set(crate::world_passes::WorldPassSystems)
                        .in_set(RenderSystems::Queue),
                )
                    .in_set(ParticleSystems),
            );
    }
}

/// The particle systems: instance and atlas uploads, the bind group, and pending view draws.
#[derive(bevy::ecs::schedule::SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct ParticleSystems;

/// Whether the particle systems have anything to do. At rest there are no instances, no view
/// still holds pending draws for the transparent sort to merge, the instance buffer has been
/// released after its retention, and the atlas holds the frame's base and every patch with no
/// retry waiting. Then preparing changes nothing, there is no buffer to bind, and queueing adds
/// no draw.
fn has_particle_work(
    frame: Res<ParticleGpuFrame>,
    gpu: Option<Res<ParticleGpu>>,
    pending: Res<ParticlePhase>,
    raw_views: Option<Res<crate::actor::gpu::ArtworkRawViews>>,
) -> bool {
    let Some(gpu) = gpu else {
        return true;
    };
    frame.instance_count() != 0
        || pending.0.values().any(ParticleViewDraws::has_pending)
        || gpu.capacity != 0
        || gpu.buffer.is_some()
        || !atlas::settled(
            &frame,
            &gpu,
            crate::actor::gpu::ArtworkRawViews::current(raw_views),
        )
}

#[derive(Resource)]
pub(crate) struct ParticleGpu {
    sampler: Sampler,
    texture_view: Option<TextureView>,
    texture: Option<Texture>,
    /// The raw-view setting `texture` was created with.
    texture_raw_views: crate::actor::gpu::ArtworkRawViews,
    base: Option<Arc<[u8]>>,
    uploaded_seq: u64,
    buffer: Option<Buffer>,
    capacity: usize,
    instance_upload: instance_upload::InstanceUpload,
    opaque_range: Range<u32>,
    blend_range: Range<u32>,
    add_range: Range<u32>,
    bind_group: Option<BindGroup>,
    bound: (Option<BufferId>, Option<BufferId>, u64),
    atlas: atlas::AtlasUpload,
}

impl ParticleGpu {
    /// The uploaded particle atlas with its dynamic tiles, which shader-pack particle draws
    /// read through a gamma-byte view rather than a copy of their own; `None` until it is
    /// recreated to allow that view.
    pub(crate) fn atlas_texture(&self) -> Option<&Texture> {
        self.texture.as_ref().filter(|_| self.texture_raw_views.0)
    }
}

fn init_particle_gpu(mut commands: Commands, render_device: Res<RenderDevice>) {
    let sampler = render_device.create_sampler(&SamplerDescriptor {
        label: Some("particle atlas sampler"),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        address_mode_w: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..default()
    });
    commands.insert_resource(ParticleGpu {
        sampler,
        texture_view: None,
        texture: None,
        texture_raw_views: default(),
        base: None,
        uploaded_seq: 0,
        buffer: None,
        capacity: 0,
        instance_upload: default(),
        opaque_range: 0..0,
        blend_range: 0..0,
        add_range: 0..0,
        bind_group: None,
        bound: (None, None, 0),
        atlas: atlas::AtlasUpload::default(),
    });
}

pub(crate) fn prepare_particle_resources(
    frame: Res<ParticleGpuFrame>,
    uploads: crate::upload_staging::FrameUploads,
    mut gpu: ResMut<ParticleGpu>,
    raw_views: Option<Res<crate::actor::gpu::ArtworkRawViews>>,
    mut shared_atlases: SharedAtlasRelease,
) {
    let raw_views = crate::actor::gpu::ArtworkRawViews::current(raw_views);
    atlas::prepare(
        &frame,
        &uploads.device,
        &uploads.queue,
        &mut gpu,
        raw_views,
        &mut shared_atlases,
    );

    let (opaque, blend, add) = (frame.opaque.len(), frame.blend.len(), frame.add.len());
    gpu.opaque_range = 0..opaque as u32;
    gpu.blend_range = opaque as u32..(opaque + blend) as u32;
    gpu.add_range = (opaque + blend) as u32..(opaque + blend + add) as u32;
    let total = opaque + blend + add;
    let previous_capacity = gpu.capacity;
    let capacity = gpu.instance_upload.capacity.target(
        previous_capacity,
        total,
        if total == 0 { 0 } else { MIN_CAPACITY },
    );
    if total == 0 {
        if capacity == 0 {
            gpu.buffer = None;
            gpu.capacity = 0;
            gpu.bind_group = None;
        }
        gpu.instance_upload.accept(&frame);
        return;
    }
    let replaced = capacity != gpu.capacity || gpu.buffer.is_none();
    if replaced {
        gpu.buffer = Some(uploads.device.create_buffer(&BufferDescriptor {
            label: Some("particle instances"),
            size: capacity as u64 * INSTANCE_BYTES,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        gpu.capacity = capacity;
        gpu.bind_group = None;
    }
    let changed = gpu.instance_upload.changes(&frame, replaced);
    if let Some(buffer) = gpu
        .buffer
        .as_ref()
        .filter(|_| changed.iter().any(|changed| *changed))
    {
        #[cfg(feature = "tracy")]
        let _span = bevy::log::info_span!(
            "particles.instance_write",
            instances = total,
            bytes = (usize::from(changed[0]) * opaque
                + usize::from(changed[1]) * blend
                + usize::from(changed[2]) * add) as u64
                * INSTANCE_BYTES
        )
        .entered();
        uploads.write_batch(&[
            (
                buffer,
                0,
                if changed[0] {
                    bytemuck::cast_slice(&frame.opaque[..])
                } else {
                    &[]
                },
            ),
            (
                buffer,
                opaque as u64 * INSTANCE_BYTES,
                if changed[1] {
                    bytemuck::cast_slice(&frame.blend[..])
                } else {
                    &[]
                },
            ),
            (
                buffer,
                (opaque + blend) as u64 * INSTANCE_BYTES,
                if changed[2] {
                    bytemuck::cast_slice(&frame.add[..])
                } else {
                    &[]
                },
            ),
        ]);
    }
    gpu.instance_upload.accept(&frame);
}

struct ParticleSpecializer;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ParticleMode {
    Opaque,
    Blend,
    Add,
}

#[derive(Resource)]
struct ParticlePipeline {
    variants: Variants<RenderPipeline, ParticleSpecializer>,
    bind_group_layout: BindGroupLayoutDescriptor,
}

impl FromWorld for ParticlePipeline {
    fn from_world(_world: &mut World) -> Self {
        let bind_group_layout = BindGroupLayoutDescriptor::new(
            "particle bind group layout",
            &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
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
                        min_binding_size: BufferSize::new(INSTANCE_BYTES),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        );
        let descriptor = RenderPipelineDescriptor {
            label: Some("particle pipeline".into()),
            layout: vec![bind_group_layout.clone(), crate::lighting::layout()],
            vertex: VertexState {
                shader: PARTICLE_SHADER_HANDLE,
                entry_point: Some("particle_vertex".into()),
                buffers: Vec::new(),
                ..default()
            },
            fragment: Some(FragmentState {
                shader: PARTICLE_SHADER_HANDLE,
                entry_point: Some("particle_fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::COLOR,
                })],
                ..default()
            }),
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::GreaterEqual),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        };
        Self {
            variants: Variants::new(ParticleSpecializer, descriptor),
            bind_group_layout,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, SpecializerKey)]
struct ParticlePipelineKey {
    msaa: Msaa,
    format: wgpu::TextureFormat,
    material: ParticleMode,
    /// A pack-chosen blend mode, drawn from the additive list.
    custom: Option<ParticleBlend>,
}

impl Specializer<RenderPipeline> for ParticleSpecializer {
    type Key = ParticlePipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        descriptor.multisample.count = key.msaa.samples();
        descriptor
            .depth_stencil
            .as_mut()
            .unwrap()
            .depth_write_enabled = Some(key.material == ParticleMode::Opaque);
        let target = descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap();
        target.format = key.format;
        target.blend = match key.material {
            ParticleMode::Opaque => None,
            ParticleMode::Add => Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::SrcAlpha,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            }),
            ParticleMode::Blend => Some(BlendState::ALPHA_BLENDING),
        };
        if let Some(blend) = key.custom {
            target.blend = custom_blend_state(blend);
        }
        Ok(key)
    }
}

/// Applies the factors to color as authored and leaves the scene's alpha alone.
fn custom_blend_state(blend: ParticleBlend) -> Option<BlendState> {
    use render_api::render_state as api;
    crate::actor::material::blend_state(&api::RenderState {
        blend: Some(api::BlendState {
            color: api::BlendComponent {
                source: blend.source.factor(),
                destination: blend.destination.factor(),
                operation: api::BlendOperation::Add,
            },
            alpha: api::BlendComponent {
                source: api::BlendFactor::Zero,
                destination: api::BlendFactor::One,
                operation: api::BlendOperation::Add,
            },
        }),
        ..Default::default()
    })
}

fn prepare_particle_bind_group(
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<ParticlePipeline>,
    view_uniforms: Res<ViewUniforms>,
    mut gpu: ResMut<ParticleGpu>,
) {
    let (Some(view_binding), Some(view_buffer)) = (
        view_uniforms.uniforms.binding(),
        view_uniforms.uniforms.buffer(),
    ) else {
        gpu.bind_group = None;
        return;
    };
    let (Some(buffer), Some(texture_view)) = (gpu.buffer.as_ref(), gpu.texture_view.as_ref())
    else {
        gpu.bind_group = None;
        return;
    };
    let key = (
        Some(view_buffer.id()),
        Some(buffer.id()),
        gpu.uploaded_seq.min(1),
    );
    if gpu.bind_group.is_some() && gpu.bound == key {
        return;
    }
    let bind_group = render_device.create_bind_group(
        "particle bind group",
        &pipeline_cache.get_bind_group_layout(&pipeline.bind_group_layout),
        &[
            BindGroupEntry {
                binding: 0,
                resource: view_binding,
            },
            BindGroupEntry {
                binding: 1,
                resource: buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(texture_view),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Sampler(&gpu.sampler),
            },
        ],
    );
    gpu.bind_group = Some(bind_group);
    gpu.bound = key;
}

/// Queues compact translucent streams at their target-view depths from the extracted frame.
#[allow(
    clippy::too_many_arguments,
    reason = "a queue system's render-world inputs"
)]
fn queue_particles(
    pipeline_cache: Res<PipelineCache>,
    mut pipeline: ResMut<ParticlePipeline>,
    frame: Res<ParticleGpuFrame>,
    mut pending: ResMut<ParticlePhase>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    views: Query<(
        Entity,
        &MainEntity,
        &ExtractedView,
        &bevy::render::camera::ExtractedCamera,
        &Msaa,
    )>,
    pack: render_scene::shaderpack::ShaderPackDrawnEffects,
) {
    for draws in pending.0.values_mut() {
        draws.clear_frame();
    }
    if frame.opaque.is_empty() && frame.blend.is_empty() && frame.add.is_empty() {
        return;
    }
    let functions = draw_functions.read();
    let draws = [
        functions.id::<DrawParticles<{ ParticleMode::Opaque as u8 }>>(),
        functions.id::<DrawParticles<{ ParticleMode::Blend as u8 }>>(),
        functions.id::<DrawParticles<{ ParticleMode::Add as u8 }>>(),
    ];
    drop(functions);
    for (view_entity, main_entity, view, _, msaa) in &views {
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let mut offset = 0;
        let additive = frame.additive_count();
        let lists = [
            (ParticleMode::Opaque, None, &frame.opaque[..], draws[0]),
            (ParticleMode::Blend, None, &frame.blend[..], draws[1]),
            (ParticleMode::Add, None, &frame.add[..additive], draws[2]),
        ];
        let mut custom = &frame.add[additive..];
        let custom_lists = frame.custom_blends.iter().map(|&(blend, count)| {
            let (run, rest) = custom.split_at((count as usize).min(custom.len()));
            custom = rest;
            (ParticleMode::Add, Some(blend), run, draws[2])
        });
        for (material, custom, instances, draw_function) in lists.into_iter().chain(custom_lists) {
            let first = offset;
            offset += instances.len() as u32;
            // Shader packs draw no custom blend, so those runs always stay native.
            let replaced = custom.is_none()
                && pack.replaces(view_entity, |drawn| match material {
                    ParticleMode::Opaque => drawn.particles_opaque,
                    ParticleMode::Blend => drawn.particles_translucent,
                    ParticleMode::Add => drawn.particles_additive,
                });
            if instances.is_empty() || replaced {
                continue;
            }
            let Ok(pipeline) = pipeline.variants.specialize(
                &pipeline_cache,
                ParticlePipelineKey {
                    msaa: *msaa,
                    format: view.target_format,
                    material,
                    custom,
                },
            ) else {
                continue;
            };
            let item = |distance, extra_index| Transparent3d {
                sorting_info: bevy::core_pipeline::core_3d::TransparentSortingInfo3d::AlwaysOnTop,
                entity: (view_entity, *main_entity),
                pipeline,
                draw_function,
                distance,
                batch_range: 0..1,
                extra_index,
                indexed: false,
            };
            if material == ParticleMode::Opaque {
                // Depth-writing sprites must precede translucent terrain and surface overlays.
                crate::transparent_phase::add(
                    phase,
                    item(f32::NEG_INFINITY, PhaseItemExtraIndex::None),
                );
                continue;
            }
            let eye = view.world_from_view.translation();
            let rangefinder = eye_rangefinder(view);
            let streams = pending.0.entry(view.retained_view_entity).or_default();
            streams.push(
                phase.items.len(),
                item(0.0, PhaseItemExtraIndex::None),
                instances.iter().enumerate().map(|(index, instance)| {
                    let center = Vec3::from_slice(&instance.center_light[..3]);
                    let remainder = Vec3::from_array(instance.center_remainder());
                    (
                        FloatOrd(rangefinder.distance(&(center - eye + remainder))),
                        first + index as u32,
                    )
                }),
            );
        }
        if let Some(streams) = pending.0.get_mut(&view.retained_view_entity) {
            streams.streams.truncate(streams.active);
        }
    }
}

/// Measures view-space depths of positions relative to the eye. Far from the origin, products
/// with absolute positions round away more than the distance between two particles.
fn eye_rangefinder(view: &ExtractedView) -> ViewRangefinder3d {
    let mut world_from_view = view.world_from_view.affine();
    world_from_view.translation = Vec3A::ZERO;
    ViewRangefinder3d::from_world_from_view(&world_from_view)
}

/// Per-view particle streams and merge storage retained while the view queues particles.
#[derive(Resource, Default)]
pub(crate) struct ParticlePhase(pub(crate) HashMap<RetainedViewEntity, ParticleViewDraws>);

impl ParticlePhase {
    /// Drops storage for absent or idle particle views, bounding the retained view table as well.
    pub(crate) fn retain_views(&mut self, phases: &ViewSortedRenderPhases<Transparent3d>) {
        self.0
            .retain(|view, draws| phases.contains_key(view) && draws.has_pending());
        if self.0.capacity() > self.0.len().saturating_mul(MERGE_RETAINED_CAPACITY_FACTOR) {
            self.0.shrink_to_fit();
        }
    }
}

/// Compact instance order and the draw state shared by one material list.
#[derive(Default)]
struct ParticleStream {
    insertion: usize,
    template: Option<Transparent3d>,
    instances: Vec<(FloatOrd, u32)>,
    next: usize,
}

#[derive(Default)]
pub(crate) struct ParticleViewDraws {
    streams: Vec<ParticleStream>,
    active: usize,
    order: ParticleMergeOrder,
}

/// Reusable source order and destination permutation; phase keys stay in their original map.
#[derive(Default)]
struct ParticleMergeOrder {
    source: Vec<usize>,
    destinations: Vec<usize>,
    emitted: usize,
}

impl ParticleViewDraws {
    /// Reports whether this view has fresh streams awaiting the shared phase merge.
    pub(crate) fn has_pending(&self) -> bool {
        self.active != 0
    }

    /// Expires authored draw state without discarding the view's reusable instance storage.
    fn clear_frame(&mut self) {
        self.active = 0;
        for stream in &mut self.streams {
            stream.template = None;
            stream.instances.clear();
            stream.next = 0;
        }
    }

    /// Refills a material slot and orders it by target-view depth with original index ties.
    fn push(
        &mut self,
        insertion: usize,
        template: Transparent3d,
        instances: impl Iterator<Item = (FloatOrd, u32)>,
    ) {
        if self.active == self.streams.len() {
            self.streams.push(ParticleStream::default());
        }
        let stream = &mut self.streams[self.active];
        stream.instances.clear();
        stream.instances.extend(instances);
        bound_merge_scratch(&mut stream.instances);
        if stream.instances.is_empty() {
            self.streams.truncate(self.active);
            return;
        }
        if !stream.instances.is_sorted_by_key(|instance| instance.0) {
            // GPU indices preserve stable material-list ties without allocating sort scratch.
            stream.instances.sort_unstable();
        }
        stream.insertion = insertion;
        stream.template = Some(template);
        stream.next = 0;
        self.active += 1;
    }

    /// Merges compatible instance runs and applies their order without rebuilding the phase map.
    pub(crate) fn merge(&mut self, phase: &mut SortedRenderPhase<Transparent3d>) {
        self.order.begin(phase);
        let mut next_key = u32::try_from(phase.items.len())
            .expect("transparent phase exceeds entity index capacity");
        let mut source_cursor = 0;
        let mut run: Option<(usize, Transparent3d)> = None;
        loop {
            // Stream order breaks equal-depth ties in the original material queue order.
            let next = self.streams[..self.active]
                .iter()
                .enumerate()
                .filter_map(|(index, stream)| {
                    stream
                        .instances
                        .get(stream.next)
                        .map(|&(depth, _)| (depth, stream.insertion, index))
                })
                .min();
            let Some((depth, insertion, stream_index)) = next else {
                break;
            };
            if let Some(&index) = self.order.source.get(source_cursor) {
                let (_, item) = phase.items.get_index(index).unwrap();
                if item.sort_key() < depth || (item.sort_key() == depth && index < insertion) {
                    self.order.flush_run(phase, &mut run, &mut next_key);
                    self.order.record_source(index);
                    source_cursor += 1;
                    continue;
                }
            }
            let stream = &mut self.streams[stream_index];
            let (_, index) = stream.instances[stream.next];
            stream.next += 1;
            let template = stream.template.as_ref().unwrap();
            // Separate custom lists can meet after sorting. Their GPU state and the
            // contiguous instance interval determine whether they can share a draw.
            if let Some((previous, item)) = &mut run
                && (*previous == stream_index
                    || (item.pipeline == template.pipeline
                        && item.draw_function == template.draw_function
                        && item.entity == template.entity
                        && item.indexed == template.indexed))
                && let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } =
                    &mut item.extra_index
                && range.end == index
            {
                range.end = index + 1;
                continue;
            }
            self.order.flush_run(phase, &mut run, &mut next_key);
            run = Some((
                stream_index,
                Transparent3d {
                    sorting_info: template.sorting_info,
                    distance: depth.0,
                    entity: template.entity,
                    pipeline: template.pipeline,
                    draw_function: template.draw_function,
                    batch_range: 0..1,
                    extra_index: PhaseItemExtraIndex::IndirectParametersIndex {
                        range: index..index + 1,
                        batch_set_index: None,
                    },
                    indexed: template.indexed,
                },
            ));
        }
        self.order.flush_run(phase, &mut run, &mut next_key);
        while let Some(&index) = self.order.source.get(source_cursor) {
            self.order.record_source(index);
            source_cursor += 1;
        }
        self.order.finish(phase);
        self.clear_frame();
    }
}

impl ParticleMergeOrder {
    /// Sorts source indices with stable queue ties while leaving all keys reserved in the map.
    fn begin(&mut self, phase: &SortedRenderPhase<Transparent3d>) {
        self.source.clear();
        self.source.extend(0..phase.items.len());
        self.source.sort_unstable_by_key(|&index| {
            (phase.items.get_index(index).unwrap().1.sort_key(), index)
        });
        bound_merge_scratch(&mut self.source);
        self.destinations.clear();
        self.destinations.resize(phase.items.len(), 0);
        self.emitted = 0;
    }

    /// Assigns the next merged position to an existing source entry.
    fn record_source(&mut self, index: usize) {
        self.destinations[index] = self.emitted;
        self.emitted += 1;
    }

    /// Appends a completed run and records its destination without displacing any source key.
    fn flush_run(
        &mut self,
        phase: &mut SortedRenderPhase<Transparent3d>,
        run: &mut Option<(usize, Transparent3d)>,
        next_key: &mut u32,
    ) {
        if let Some((_, item)) = run.take() {
            crate::transparent_phase::add_with_cursor(phase, item, next_key);
            self.destinations.push(self.emitted);
            self.emitted += 1;
        }
    }

    /// Applies the permutation in place, then expires ordering data while retaining bounded space.
    fn finish(&mut self, phase: &mut SortedRenderPhase<Transparent3d>) {
        for index in 0..self.destinations.len() {
            while self.destinations[index] != index {
                let destination = self.destinations[index];
                phase.items.swap_indices(index, destination);
                self.destinations.swap(index, destination);
            }
        }
        bound_merge_scratch(&mut self.destinations);
        if phase.items.capacity()
            > phase
                .items
                .len()
                .saturating_mul(MERGE_RETAINED_CAPACITY_FACTOR)
        {
            phase.items.shrink_to_fit();
        }
        self.source.clear();
        self.destinations.clear();
        self.emitted = 0;
    }
}

/// Releases excess scratch after a workload shrinks, retaining at most four times its live length.
fn bound_merge_scratch<T>(scratch: &mut Vec<T>) {
    if scratch.capacity() > scratch.len().saturating_mul(MERGE_RETAINED_CAPACITY_FACTOR) {
        scratch.shrink_to_fit();
    }
}

type DrawParticles<const MATERIAL: u8> = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuParticles as usize },
    (
        SetItemPipeline,
        SetParticleBindGroup<0>,
        crate::lighting::SetWorldLightmap,
        DrawParticleRange<MATERIAL>,
    ),
>;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Material ranges are already sorted and uploaded before the phase is visited.
pub(crate) fn replay<'a>(
    world: &'a World,
    item: &Transparent3d,
    f: &bevy::render::render_phase::DrawFunctionsInternal<Transparent3d>,
) -> Option<(&'a wgpu::BindGroup, Range<u32>)> {
    let gpu = world.get_resource::<ParticleGpu>()?;
    let id = Some(item.draw_function);
    let range = if id == f.get_id::<DrawParticles<{ ParticleMode::Opaque as u8 }>>() {
        &gpu.opaque_range
    } else {
        let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index else {
            return None;
        };
        let admitted = if id == f.get_id::<DrawParticles<{ ParticleMode::Add as u8 }>>() {
            &gpu.add_range
        } else if id == f.get_id::<DrawParticles<{ ParticleMode::Blend as u8 }>>() {
            &gpu.blend_range
        } else {
            return None;
        };
        (range.start >= admitted.start && range.end <= admitted.end).then_some(range)?
    };
    (!range.is_empty()).then_some((gpu.bind_group.as_ref()?, range.clone()))
}

struct SetParticleBindGroup<const I: usize>;

impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetParticleBindGroup<I> {
    type Param = SRes<ParticleGpu>;
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        view_offset: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(bind_group) = &gpu.into_inner().bind_group else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(I, bind_group, &[view_offset.offset]);
        RenderCommandResult::Success
    }
}

struct DrawParticleRange<const MATERIAL: u8>;

impl<P: PhaseItem, const MATERIAL: u8> RenderCommand<P> for DrawParticleRange<MATERIAL> {
    type Param = SRes<ParticleGpu>;
    type ViewQuery = ();
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        _view: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let gpu = gpu.into_inner();
        let range = if MATERIAL == ParticleMode::Opaque as u8 {
            gpu.opaque_range.clone()
        } else {
            let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = item.extra_index()
            else {
                return RenderCommandResult::Skip;
            };
            let admitted = if MATERIAL == ParticleMode::Add as u8 {
                &gpu.add_range
            } else {
                &gpu.blend_range
            };
            if range.start < admitted.start || range.end > admitted.end {
                return RenderCommandResult::Skip;
            }
            range.clone()
        };
        if range.is_empty() {
            return RenderCommandResult::Skip;
        }
        pass.draw(0..6, range);
        RenderCommandResult::Success
    }
}

impl crate::pipeline_warmup::PrewarmPipelines for ParticlePipeline {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        for material in [ParticleMode::Opaque, ParticleMode::Blend, ParticleMode::Add] {
            ids.push(self.variants.specialize(
                cache,
                ParticlePipelineKey {
                    msaa: view.msaa,
                    format: view.format,
                    material,
                    custom: None,
                },
            )?);
        }
        Ok(())
    }
}
