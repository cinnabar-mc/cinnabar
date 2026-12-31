//! Draws [`render_model::NametagScene`] in the transparent 3D phase, preserving each
//! record's through-geometry or depth-tested visibility and alpha blending.

use crate::queue_writes::ProfiledQueue as _;
use bevy::prelude::DetectChanges;
use bevy::prelude::IntoScheduleConfigs;
use bevy::render::render_phase::AddRenderCommand;
#[cfg(test)]
use bevy::render::render_resource::BlendState;
use bevy::render::render_resource::ShaderType;
use render_scene::NametagSceneResource;
use std::{collections::HashMap, ops::Range, sync::Arc};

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
    prelude::{
        App, BevyError, Commands, Entity, FromWorld, Handle, Msaa, Query, Res, ResMut, Resource,
        Result, Shader, World, default,
    },
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        render_phase::{
            DrawFunctionId, DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand,
            RenderCommandResult, SetItemPipeline, TrackedRenderPass, ViewSortedRenderPhases,
        },
        render_resource::{
            AddressMode, BindGroup, BindGroupEntry, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBindingType,
            BufferId, BufferInitDescriptor, BufferSize, BufferUsages, CachedRenderPipelineId,
            Canonical, ColorTargetState, ColorWrites, CompareFunction, DepthStencilState, Extent3d,
            FilterMode, FragmentState, PipelineCache, RenderPipeline, RenderPipelineDescriptor,
            Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages, Specializer,
            SpecializerKey, TexelCopyBufferLayout, TextureAspect, TextureDescriptor,
            TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
            TextureViewDescriptor, TextureViewDimension, Variants, VertexState,
        },
        renderer::{RenderDevice, RenderQueue},
        sync_world::MainEntity,
        view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms},
    },
};

use render_model::{MAX_NAMETAG_RECORDS, NAMETAG_ATLAS_SIDE, NametagAtlasRect, NametagRecord};

const NAMETAG_SHADER_HANDLE: Handle<Shader> = uuid_handle!("5d1f0c8e-2a47-4b93-9e6c-1f7a3b8d4c20");
const RECORD_BYTES: usize = std::mem::size_of::<NametagRecord>();
use shader::NAMETAG_BLEND;

#[path = "nametag_render/shader.rs"]
pub(crate) mod shader;

#[path = "nametag_render/overlay.rs"]
pub(crate) mod overlay;

#[cfg(test)]
#[path = "nametag_render/cosmetics_tests.rs"]
mod cosmetics_tests;

#[cfg(test)]
#[path = "nametag_render/batching_tests.rs"]
mod batching_tests;

#[cfg(test)]
#[path = "nametag_render/composition_tests.rs"]
mod composition_tests;

#[cfg(test)]
#[path = "nametag_render/gate_tests.rs"]
mod gate_tests;

#[cfg(test)]
#[path = "nametag_render/overlay_tests.rs"]
mod overlay_tests;

/// Depth state of a record, the only pipeline state that varies between records of one view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum NametagDepth {
    /// Neither tests nor writes depth, so plates and glyphs share one pipeline.
    Through,
    TestedPlate,
    /// Tested glyphs also write depth.
    TestedText,
}

impl NametagDepth {
    const ALL: [Self; 3] = [Self::Through, Self::TestedPlate, Self::TestedText];

    fn of(record: &NametagRecord) -> Self {
        match (record.depth_tested != 0, record.text != 0) {
            (false, _) => Self::Through,
            (true, false) => Self::TestedPlate,
            (true, true) => Self::TestedText,
        }
    }
}

#[derive(Debug, PartialEq)]
struct NametagBatch {
    records: Range<u32>,
    depth: NametagDepth,
}

/// Refills `batches` with adjacent records of equal depth state, keeping record order;
/// the vector's allocation is reused.
fn record_batches(records: &[NametagRecord], batches: &mut Vec<NametagBatch>) {
    batches.clear();
    for (index, record) in records.iter().enumerate() {
        let depth = NametagDepth::of(record);
        if let Some(last) = batches.last_mut().filter(|last| last.depth == depth) {
            last.records.end += 1;
        } else {
            batches.push(NametagBatch {
                records: index as u32..index as u32 + 1,
                depth,
            });
        }
    }
}

/// A material batch consumes one Bevy phase entry, irrespective of its glyph count.
fn phase_batch_range(index: usize) -> Range<u32> {
    index as u32..index as u32 + 1
}

pub(crate) fn install_nametag_render(app: &mut App) {
    crate::upload_staging::install(app);
    crate::pipeline_warmup::register::<NametagPipeline>(app);
    app.init_resource::<NametagSceneResource>();
    // The actor plugin installs both renderers. Isolated nametag views omit the actor source.
    app.sub_app_mut(RenderApp).add_systems(
        bevy::render::ExtractSchedule,
        crate::extraction::resources!(
            actors: render_scene::ActorRenderFrame,
            nametags: NametagSceneResource,
        ),
    );
    load_internal_asset!(
        app,
        NAMETAG_SHADER_HANDLE,
        "nametag.wesl",
        shader::from_wesl
    );
    crate::transparent_phase::install(app.sub_app_mut(RenderApp));
    crate::world_passes::install(app.sub_app_mut(RenderApp));
    app.sub_app_mut(RenderApp)
        .init_resource::<NametagPipeline>()
        .add_render_command::<Transparent3d, DrawNametags>()
        .add_systems(RenderStartup, init_nametag_gpu)
        .add_systems(
            Render,
            (
                overlay::install_graph
                    .run_if(overlay::graph_missing)
                    .in_set(RenderSystems::Prepare),
                overlay::release_disabled.in_set(RenderSystems::PrepareResources),
                (
                    prepare_nametags.in_set(RenderSystems::PrepareResources),
                    overlay::prepare
                        .in_set(RenderSystems::PrepareResources)
                        .after(bevy::core_pipeline::core_3d::prepare_core_3d_depth_textures),
                    prepare_nametag_bind_group.in_set(RenderSystems::PrepareBindGroups),
                    queue_nametags
                        .in_set(crate::world_passes::WorldPassSystems)
                        .in_set(RenderSystems::Queue),
                )
                    .run_if(nametags_due),
            ),
        );
}

/// Runs label preparation while records exist, and once more after the last one leaves so
/// the uploaded total returns to zero. Atlas changes made meanwhile are uploaded with the
/// next records, because the atlas update compares against the last uploaded atlas.
fn nametags_due(scene: Res<NametagSceneResource>, gpu: Option<Res<NametagGpu>>) -> bool {
    !scene.records.is_empty() || gpu.is_none_or(|gpu| gpu.total != 0)
}

/// Encodes label passes only when records were uploaded; none are queued otherwise.
fn nametags_uploaded(gpu: Option<Res<NametagGpu>>) -> bool {
    gpu.is_some_and(|gpu| gpu.total != 0)
}

#[derive(Resource)]
pub(crate) struct NametagGpu {
    clock_buffer: Buffer,
    retained_clock: Option<f32>,
    record_buffer: Buffer,
    atlas_view: TextureView,
    atlas_texture: bevy::render::render_resource::Texture,
    sampler: Sampler,
    atlas: Arc<[NametagAtlasRect]>,
    /// Shares the last admitted publication for byte-exact comparisons without a record copy.
    uploaded: Option<NametagSceneResource>,
    /// Instance one reads a shared billboard transform from the first record.
    shared_transform: bool,
    batches: Vec<NametagBatch>,
    total: u32,
    bind_group: Option<BindGroup>,
    view_buffer_id: Option<BufferId>,
}

fn init_nametag_gpu(mut commands: Commands, render_device: Res<RenderDevice>) {
    let record_buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("nametag records"),
        contents: &vec![0_u8; MAX_NAMETAG_RECORDS * RECORD_BYTES],
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
    });
    let atlas_texture = render_device.create_texture(&TextureDescriptor {
        label: Some("nametag text atlas"),
        size: Extent3d {
            width: NAMETAG_ATLAS_SIDE,
            height: NAMETAG_ATLAS_SIDE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let atlas_view = atlas_texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2),
        ..default()
    });
    let sampler = render_device.create_sampler(&SamplerDescriptor {
        label: Some("nametag atlas sampler"),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        ..default()
    });
    commands.insert_resource(NametagGpu {
        clock_buffer: render_device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("nametag clock"),
            contents: bytemuck::bytes_of(&[0.0_f32; 2]),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        }),
        retained_clock: None,
        record_buffer,
        atlas_view,
        atlas_texture,
        sampler,
        atlas: Arc::from([]),
        uploaded: None,
        shared_transform: false,
        batches: Vec::new(),
        total: 0,
        bind_group: None,
        view_buffer_id: None,
    });
}

/// A moving label can keep its plate and glyphs resident when they share the new
/// transform, including motion in the suffix starting at `anchor_remainder`.
/// The old transforms may already be stale outside the first record.
fn transform_only(old: &[NametagRecord], new: &[NametagRecord]) -> bool {
    use std::mem::offset_of;
    const START: usize = offset_of!(NametagRecord, text);
    const END: usize = offset_of!(NametagRecord, anchor_remainder);
    let Some(first) = new
        .first()
        .filter(|_| new.len() > 1 && old.len() == new.len())
    else {
        return false;
    };
    let first = bytemuck::bytes_of(first);
    old.iter().zip(new).all(|(old, new)| {
        let bytes = bytemuck::bytes_of(new);
        bytes[..START] == first[..START]
            && bytes[END..] == first[END..]
            && bytes[START..END] == bytemuck::bytes_of(old)[START..END]
    })
}

impl NametagGpu {
    /// A shared clock write needs no staging encoder or copy command.
    fn update_clock(&mut self, queue: &RenderQueue, tick: f32) -> bool {
        if self.total == 0 || self.bind_group.is_none() || !(0.0..=1.0).contains(&tick) {
            return false;
        }
        if self.retained_clock != Some(tick) {
            queue.write_buffer(&self.clock_buffer, 0, bytemuck::bytes_of(&[tick, 1.0]));
            self.retained_clock = Some(tick);
        }
        true
    }

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    /// Resolve the exact batch and billboard instance selected by the phase item.
    pub(crate) fn replay(&self, index: u32) -> Option<(&wgpu::BindGroup, Range<u32>, Range<u32>)> {
        let records = &self.batches.get(index as usize)?.records;
        let first = u32::from(self.shared_transform);
        let vertices = records.start * 6..records.end * 6;
        Some((self.bind_group.as_ref()?, vertices, first..first + 1))
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// The retained clock belongs to the current label publication.
pub(crate) fn clock_buffer(world: &World) -> Option<&wgpu::Buffer> {
    let gpu = world.get_resource::<NametagGpu>()?;
    (gpu.total != 0 && gpu.bind_group.is_some()).then_some(&gpu.clock_buffer)
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Advance label interpolation without running the upload schedule.
pub(crate) fn direct_update_clock(world: &mut World, tick: f32) -> bool {
    let queue = world.resource::<RenderQueue>().clone();
    let gpu = world.get_resource_mut::<NametagGpu>();
    gpu.is_some_and(|mut gpu| gpu.update_clock(&queue, tick))
}

/// Label priorities and atlas edits can republish identical records. Compare only the GPU
/// prefix and keep cell updates independent of the record upload.
fn prepare_nametags(
    fast: Option<Res<bevy::render::pipelined_rendering::FastRenderFrame>>,
    patch: Option<Res<render_scene::FastReplayPatch>>,
    scene: Res<NametagSceneResource>,
    uploads: crate::upload_staging::FrameUploads,
    mut gpu: ResMut<NametagGpu>,
) {
    if fast.is_some_and(|frame| frame.0)
        && let Some(patch) = patch
    {
        gpu.update_clock(&uploads.queue, patch.partial_tick);
        return;
    }
    #[cfg(feature = "tracy")]
    let _zone = bevy::log::info_span!("nametag.upload").entered();
    let reset = gpu.is_added() || uploads.queue.is_changed();
    if gpu.retained_clock.take().is_some() || reset {
        uploads.write(&gpu.clock_buffer, 0, bytemuck::bytes_of(&[0.0_f32; 2]));
    }
    if scene.is_changed() || reset {
        let total = scene.records.len().min(MAX_NAMETAG_RECORDS);
        let records = &scene.records[..total];
        let bytes = bytemuck::cast_slice::<NametagRecord, u8>(records);
        let old = gpu.uploaded.as_ref().filter(|_| !reset);
        if old.is_none_or(|old| bytemuck::cast_slice::<NametagRecord, u8>(&old.records) != bytes) {
            let shared = old.is_some_and(|old| transform_only(&old.records, records));
            gpu.shared_transform = shared;
            gpu.total = total as u32;
            if !shared {
                record_batches(records, &mut gpu.batches);
            }
            if total > 0 {
                let upload = if shared {
                    &bytes[..RECORD_BYTES]
                } else {
                    bytes
                };
                uploads.write(&gpu.record_buffer, 0, upload);
            }
        }
        gpu.uploaded = (total != 0 && scene.records.len() == total)
            .then(|| NametagSceneResource::clone(&scene));
    }
    if Arc::ptr_eq(&scene.atlas, &gpu.atlas) {
        return;
    }
    for rectangle in NametagAtlasRect::updates(&scene.atlas, &gpu.atlas) {
        let [x, y, width, height] = rectangle.cell;
        uploads.queue.profiled_write_texture(
            bevy::render::render_resource::TexelCopyTextureInfo {
                texture: &gpu.atlas_texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: TextureAspect::All,
            },
            &rectangle.rgba8,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    gpu.atlas = Arc::clone(&scene.atlas);
}

struct NametagPipelineSpecializer;

#[derive(Resource)]
struct NametagPipeline {
    variants: Variants<RenderPipeline, NametagPipelineSpecializer>,
    composites: HashMap<(TextureFormat, bool), CachedRenderPipelineId>,
    bind_group_layout: BindGroupLayoutDescriptor,
}

impl FromWorld for NametagPipeline {
    fn from_world(_world: &mut World) -> Self {
        let bind_group_layout = BindGroupLayoutDescriptor::new(
            "nametag bind group layout",
            &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX,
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
                        min_binding_size: BufferSize::new(RECORD_BYTES as u64),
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
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(8),
                    },
                    count: None,
                },
            ],
        );
        let descriptor = RenderPipelineDescriptor {
            label: Some("nametag pipeline".into()),
            layout: vec![bind_group_layout.clone()],
            vertex: VertexState {
                shader: NAMETAG_SHADER_HANDLE,
                entry_point: Some("nametag_vertex".into()),
                buffers: Vec::new(),
                ..default()
            },
            fragment: Some(FragmentState {
                shader: NAMETAG_SHADER_HANDLE,
                entry_point: Some("nametag_fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: Some(NAMETAG_BLEND),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Always),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        };
        Self {
            variants: Variants::new(NametagPipelineSpecializer, descriptor),
            composites: default(),
            bind_group_layout,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, SpecializerKey)]
struct NametagPipelineKey {
    msaa: Msaa,
    format: wgpu::TextureFormat,
    gamma_blend: bool,
    depth: NametagDepth,
}

impl Specializer<RenderPipeline> for NametagPipelineSpecializer {
    type Key = NametagPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        descriptor.multisample.count = key.msaa.samples();
        descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap()
            .format = key.format;
        if key.gamma_blend {
            let fragment = descriptor.fragment.as_mut().unwrap();
            let target = fragment.targets[0].as_mut().unwrap();
            target.format = target.format.remove_srgb_suffix();
            fragment.shader_defs.push("NAMETAG_GAMMA_BLEND".into());
        }
        // Reverse-Z: nearer fragments carry larger depth.
        let depth = descriptor.depth_stencil.as_mut().unwrap();
        depth.depth_compare = Some(match key.depth {
            NametagDepth::Through => CompareFunction::Always,
            NametagDepth::TestedPlate | NametagDepth::TestedText => CompareFunction::GreaterEqual,
        });
        depth.depth_write_enabled = Some(key.depth == NametagDepth::TestedText);
        depth.bias = default();
        descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap()
            .blend = Some(NAMETAG_BLEND);
        Ok(key)
    }
}

fn prepare_nametag_bind_group(
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<NametagPipeline>,
    view_uniforms: Res<ViewUniforms>,
    mut gpu: ResMut<NametagGpu>,
) {
    let Some(view_binding) = view_uniforms.uniforms.binding() else {
        gpu.bind_group = None;
        return;
    };
    let view_buffer = view_uniforms
        .uniforms
        .buffer()
        .expect("a dynamic view binding always owns a GPU buffer");
    if gpu.bind_group.is_some() && gpu.view_buffer_id == Some(view_buffer.id()) {
        return;
    }
    let bind_group = render_device.create_bind_group(
        "nametag bind group",
        &pipeline_cache.get_bind_group_layout(&pipeline.bind_group_layout),
        &[
            BindGroupEntry {
                binding: 0,
                resource: view_binding,
            },
            BindGroupEntry {
                binding: 1,
                resource: gpu.record_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(&gpu.atlas_view),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Sampler(&gpu.sampler),
            },
            BindGroupEntry {
                binding: 4,
                resource: gpu.clock_buffer.as_entire_binding(),
            },
        ],
    );
    gpu.bind_group = Some(bind_group);
    gpu.view_buffer_id = Some(view_buffer.id());
}

/// Camera identity and settings used to queue ordered world text.
type NametagQueueView = (
    Entity,
    &'static MainEntity,
    &'static ExtractedView,
    &'static bevy::render::camera::ExtractedCamera,
    &'static Msaa,
    Option<&'static render_scene::shaderpack::ShaderPackRendering>,
);

fn queue_nametags(
    pipeline_cache: Res<PipelineCache>,
    mut pipeline: ResMut<NametagPipeline>,
    gpu: Res<NametagGpu>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    views: Query<NametagQueueView>,
) {
    if gpu.total == 0 {
        return;
    }
    let draw_function = draw_functions.read().id::<DrawNametags>();
    // Preserve complete back-to-front labels and their individual passes after world alpha.
    // At this magnitude one float ULP is 64; 128 avoids losing the batch ordering.
    for (view_entity, main_entity, view, extracted_camera, msaa, pack) in &views {
        let overlay = pack.is_some();
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let format = if overlay {
            render_scene::SCENE_COLOR_FORMAT
        } else {
            view.target_format
        };
        let gamma_blend =
            overlay || crate::chunk::transparent::gamma_pass::admitted(extracted_camera.hdr, *msaa);
        let mut ids = [None; NametagDepth::ALL.len()];
        for (index, batch) in gpu.batches.iter().enumerate() {
            let Some(pipeline_id) = *ids[batch.depth as usize].get_or_insert_with(|| {
                pipeline
                    .variants
                    .specialize(
                        &pipeline_cache,
                        NametagPipelineKey {
                            msaa: *msaa,
                            format,
                            gamma_blend,
                            depth: batch.depth,
                        },
                    )
                    .ok()
            }) else {
                continue;
            };
            crate::transparent_phase::add(
                phase,
                Transparent3d {
                    sorting_info:
                        bevy::core_pipeline::core_3d::TransparentSortingInfo3d::AlwaysOnTop,
                    entity: (view_entity, *main_entity),
                    pipeline: pipeline_id,
                    draw_function,
                    distance: 1.0e9 + index as f32 * 128.0,
                    // One phase entry per material batch; its records live in NametagGpu.
                    batch_range: phase_batch_range(index),
                    extra_index: PhaseItemExtraIndex::None,
                    indexed: false,
                },
            );
        }
    }
}

type DrawNametags = (SetItemPipeline, SetNametagBindGroup<0>, DrawNametagRange);

pub(crate) fn draw_function(world: &World) -> Option<DrawFunctionId> {
    world
        .get_resource::<DrawFunctions<Transparent3d>>()?
        .read()
        .get_id::<DrawNametags>()
}

/// Enabled world filters postpone name text until the filtered scene is ready.
pub(crate) fn deferred_by_world_filter(
    enabled: bool,
    nametag: Option<DrawFunctionId>,
    draw: DrawFunctionId,
) -> bool {
    enabled && nametag == Some(draw)
}

struct SetNametagBindGroup<const I: usize>;

impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetNametagBindGroup<I> {
    type Param = SRes<NametagGpu>;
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

struct DrawNametagRange;

impl<P: PhaseItem> RenderCommand<P> for DrawNametagRange {
    type Param = SRes<NametagGpu>;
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
        let Some(batch) = gpu.batches.get(item.batch_range().start as usize) else {
            return RenderCommandResult::Skip;
        };
        let records = &batch.records;
        let first = u32::from(gpu.shared_transform);
        pass.draw(records.start * 6..records.end * 6, first..first + 1);
        RenderCommandResult::Success
    }
}

impl crate::pipeline_warmup::PrewarmPipelines for NametagPipeline {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        if view.shader_pack {
            ids.push(self.composite(cache, view.format, view.msaa));
        }
        let ordinary = (
            view.msaa,
            view.format,
            crate::chunk::transparent::gamma_pass::admitted(
                !view.format.has_srgb_suffix(),
                view.msaa,
            ),
        );
        let overlay_mode = (view.msaa, render_scene::SCENE_COLOR_FORMAT, true);
        let warm_overlay = view.shader_pack && ordinary != overlay_mode;
        for (msaa, format, gamma_blend) in
            std::iter::once(ordinary).chain(warm_overlay.then_some(overlay_mode))
        {
            for depth in NametagDepth::ALL {
                ids.push(self.variants.specialize(
                    cache,
                    NametagPipelineKey {
                        msaa,
                        format,
                        gamma_blend,
                        depth,
                    },
                )?);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use render_model::NAMETAG_BLOCKS_PER_FONT_PIXEL;

    // Storage layout and shared geometry, with no glyph-to-plate separation.
    #[test]
    fn shader_mirrors_the_record_layout_scale_and_lift() {
        let source = include_str!("nametag.wesl");
        assert_eq!(std::mem::offset_of!(NametagRecord, anchor_motion), 96);
        assert_eq!(std::mem::size_of::<NametagRecord>(), 112);
        assert!(source.contains("BLOCKS_PER_FONT_PIXEL: f32 = NAMETAG_SCALE_VALUE;"));
        assert!(source.contains("record.line_lift"));
        assert!(!source.contains("TEXT_LIFT_BLOCKS"));
    }

    #[test]
    fn encoded_blending_selects_the_matching_attachment_and_shader() {
        for format in render_scene::SCENE_FORMATS {
            for msaa in [Msaa::Off, Msaa::Sample4] {
                let gamma_blend = crate::chunk::transparent::gamma_pass::admitted(
                    !format.has_srgb_suffix(),
                    msaa,
                );
                for depth in NametagDepth::ALL {
                    let mut descriptor = RenderPipelineDescriptor {
                        fragment: Some(FragmentState {
                            targets: vec![Some(ColorTargetState {
                                format: render_scene::SCENE_COLOR_FORMAT,
                                blend: Some(BlendState::ALPHA_BLENDING),
                                write_mask: ColorWrites::ALL,
                            })],
                            ..default()
                        }),
                        depth_stencil: Some(DepthStencilState {
                            format: CORE_3D_DEPTH_FORMAT,
                            depth_write_enabled: Some(false),
                            depth_compare: Some(CompareFunction::Always),
                            stencil: default(),
                            bias: default(),
                        }),
                        ..default()
                    };
                    NametagPipelineSpecializer
                        .specialize(
                            NametagPipelineKey {
                                msaa,
                                format,
                                gamma_blend,
                                depth,
                            },
                            &mut descriptor,
                        )
                        .unwrap();
                    let fragment = descriptor.fragment.unwrap();
                    let target = fragment.targets[0].as_ref().unwrap();
                    let base = format;
                    assert_eq!(
                        target.format,
                        if gamma_blend {
                            base.remove_srgb_suffix()
                        } else {
                            base
                        }
                    );
                    assert_eq!(target.blend, Some(NAMETAG_BLEND));
                    assert_eq!(
                        fragment.shader_defs.contains(&"NAMETAG_GAMMA_BLEND".into()),
                        gamma_blend
                    );
                }
            }
        }
    }

    #[test]
    fn java_label_passes_write_depth_only_for_tested_text_without_bias() {
        for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
            for depth_tested in [false, true] {
                for text in [false, true] {
                    let mut descriptor = RenderPipelineDescriptor {
                        fragment: Some(FragmentState {
                            targets: vec![Some(ColorTargetState {
                                format: render_scene::SCENE_COLOR_FORMAT,
                                blend: Some(BlendState::ALPHA_BLENDING),
                                write_mask: ColorWrites::ALL,
                            })],
                            ..default()
                        }),
                        depth_stencil: Some(DepthStencilState {
                            format: CORE_3D_DEPTH_FORMAT,
                            depth_write_enabled: Some(false),
                            depth_compare: Some(CompareFunction::Always),
                            stencil: default(),
                            bias: default(),
                        }),
                        ..default()
                    };
                    NametagPipelineSpecializer
                        .specialize(
                            NametagPipelineKey {
                                msaa,
                                format: render_scene::SCENE_COLOR_FORMAT,
                                gamma_blend: false,
                                depth: NametagDepth::of(&NametagRecord {
                                    depth_tested: u32::from(depth_tested),
                                    text: u32::from(text),
                                    ..default()
                                }),
                            },
                            &mut descriptor,
                        )
                        .unwrap();
                    let depth = descriptor.depth_stencil.unwrap();
                    assert_eq!(depth.depth_write_enabled, Some(text && depth_tested));
                    assert_eq!(
                        depth.depth_compare,
                        Some(if depth_tested {
                            CompareFunction::GreaterEqual
                        } else {
                            CompareFunction::Always
                        })
                    );
                    assert_eq!(depth.bias.constant, 0);
                    assert_eq!(depth.bias.slope_scale, 0.0);
                    assert_eq!(depth.bias.clamp, 0.0);
                }
            }
        }
    }

    #[test]
    fn screen_alignment_keeps_world_scale_anchor_and_multiline_lift() {
        use bevy::math::{EulerRot, Quat, Vec3};
        let record = NametagRecord {
            anchor: [1.0, 2.5, -5.0],
            rect: [0.0, 0.0, 1.0, 1.0],
            ..default()
        };
        for rotation in [
            Quat::IDENTITY,
            Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            Quat::from_euler(EulerRot::YXZ, 0.7, -0.4, 0.3),
        ] {
            let corners = record
                .world_corners(rotation)
                .unwrap()
                .map(Vec3::from_array);
            assert_eq!(corners[0].to_array(), record.anchor);
            assert!(
                ((corners[1] - corners[0]).length() - NAMETAG_BLOCKS_PER_FONT_PIXEL).abs() < 1e-6
            );
            assert!(
                ((corners[3] - corners[0]).length() - NAMETAG_BLOCKS_PER_FONT_PIXEL).abs() < 1e-6
            );
            let lifted = NametagRecord {
                line_lift: 0.25,
                ..record
            }
            .world_corners(rotation)
            .unwrap()
            .map(Vec3::from_array);
            for (single, multi) in corners.into_iter().zip(lifted) {
                assert!((multi - single - Vec3::Y * 0.25).length() < 1e-6);
            }
        }
    }

    /// Mirrors the shader's view-uniform columns without the CPU's quaternion rotation.
    fn shader_world_corners(
        record: &NametagRecord,
        world_from_view: bevy::math::Mat4,
    ) -> [bevy::math::Vec3; 4] {
        use bevy::math::Vec3;
        let anchor = Vec3::from_array(record.anchor);
        let right = world_from_view.x_axis.truncate().normalize();
        let up = world_from_view.y_axis.truncate().normalize();
        let [x0, y0, x1, y1] = record.rect;
        [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| {
            anchor
                + Vec3::Y * record.line_lift
                + (right * x - up * y) * NAMETAG_BLOCKS_PER_FONT_PIXEL
        })
    }

    #[test]
    fn cpu_screen_alignment_matches_the_shader_for_camera_rotations_and_tag_positions() {
        use bevy::math::{EulerRot, Mat4, Quat, Vec3};
        let record = NametagRecord {
            anchor: [1.0, 2.5, -5.0],
            rect: [-21.0, -1.0, 21.0, 9.0],
            line_lift: 0.25,
            ..default()
        };
        for rotation in [
            Quat::IDENTITY,
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Quat::from_rotation_y(std::f32::consts::PI),
            Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            Quat::from_euler(EulerRot::YXZ, 0.7, -0.4, 0.3),
            Quat::from_euler(EulerRot::YXZ, -2.1, 1.2, -0.6),
        ] {
            for eye in [Vec3::ZERO, Vec3::new(3.0, 2.0, -1.0)] {
                for scale in [Vec3::ONE, Vec3::new(2.0, 3.0, 4.0)] {
                    let world_from_view =
                        Mat4::from_scale_rotation_translation(scale, rotation, eye);
                    for offset in [
                        Vec3::ZERO,
                        Vec3::new(0.0, 0.0, -5.0),
                        Vec3::new(4.75, 0.0, -5.0),
                        Vec3::new(-4.75, 4.75, -5.0),
                        Vec3::new(4.75, -4.75, -5.0),
                    ] {
                        let tag = NametagRecord {
                            anchor: (eye + rotation * offset).to_array(),
                            ..record
                        };
                        let cpu = tag.world_corners(rotation).unwrap().map(Vec3::from_array);
                        for (cpu, shader) in cpu
                            .into_iter()
                            .zip(shader_world_corners(&tag, world_from_view))
                        {
                            assert!(
                                (cpu - shader).length() < 1e-6,
                                "rotation {rotation:?}, eye {eye:?}, scale {scale:?}, offset {offset:?}: CPU {cpu:?}, shader {shader:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
