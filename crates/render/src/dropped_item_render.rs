//! Draws dropped-item and block models plus dynamic line geometry in the opaque 3D phase.
mod batching;
mod mesh_storage;
mod model_upload;
use bevy::prelude::IntoScheduleConfigs;
#[cfg(test)]
use bevy::prelude::IntoSystem;
#[cfg(test)]
use bevy::prelude::System;
use bevy::render::render_phase::AddRenderCommand;
use bevy::render::render_resource::ShaderType;
#[cfg(test)]
use bevy::render::renderer::RenderQueue;
use bevy::{
    asset::{AssetId, load_internal_asset, uuid_handle},
    core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, Opaque3d, Opaque3dBatchSetKey, Opaque3dBinKey},
    ecs::{
        query::ROQueryItem,
        system::{
            SystemParam, SystemParamItem,
            lifetimeless::{Read, SRes},
        },
    },
    mesh::VertexBufferLayout,
    prelude::{
        App, BevyError, Commands, Component, DetectChanges, Entity, FromWorld, Handle, Msaa,
        Plugin, Query, Res, ResMut, Resource, Result, Shader, World, default,
    },
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        extract_resource::ExtractResourcePlugin,
        render_phase::{
            BinnedRenderPhaseType, DrawFunctions, InputUniformIndex, PhaseItem, RenderCommand,
            RenderCommandResult, SetItemPipeline, TrackedRenderPass, ViewBinnedRenderPhases,
        },
        render_resource::{
            AddressMode, BindGroup, BindGroupEntry, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBindingType,
            BufferDescriptor, BufferId, BufferSize, BufferUsages, CachedRenderPipelineId,
            Canonical, ColorTargetState, ColorWrites, CompareFunction, DepthStencilState, Face,
            FilterMode, FragmentState, FrontFace, PipelineCache, RenderPipeline,
            RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
            Specializer, SpecializerKey, Texture, TextureSampleType, TextureView,
            TextureViewDimension, Variants, VertexAttribute, VertexFormat, VertexState,
            VertexStepMode,
        },
        renderer::RenderDevice,
        sync_world::MainEntity,
        view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms},
    },
};
#[cfg(test)]
use model_upload::PreparedModels;
#[cfg(test)]
use model_upload::build_model;
#[cfg(test)]
use render_model::{DroppedItemModel, MIN_ITEM_ATLAS_SIDE};
use std::ops::Range;
use {
    render_model::{
        DYNAMIC_LIGHT_LEVELS, ItemMeshVertex, MAX_DYNAMIC_ITEM_VERTICES,
        dropped_item::{DroppedItemBounds, DroppedItemCullView, ITEM_MESH_VERTEX_BYTES},
    },
    render_scene::DroppedItemScene,
};

const ITEM_SHADER_HANDLE: Handle<Shader> = uuid_handle!("6b7c1b0e-2f3d-4a61-9d1e-7a8f2c4e5b13");
mod glint;
pub(crate) mod terrain_items;
use terrain_items::{TerrainItemMeshGenerations, TerrainItemSessionSet};

#[cfg(all(test, feature = "publication-test-support"))]
mod terrain_tests;

#[derive(Debug, Clone, Copy, Default)]
pub struct DroppedItemRenderPlugin;

impl Plugin for DroppedItemRenderPlugin {
    fn build(&self, app: &mut App) {
        install(app);
    }

    fn finish(&self, app: &mut App) {
        install(app);
    }
}

#[derive(Resource)]
struct Installed;

fn install(app: &mut App) {
    app.init_resource::<DroppedItemScene>();
    crate::lighting::install(app);
    crate::upload_staging::install(app);
    let Some(render_app) = app.get_sub_app(RenderApp) else {
        return;
    };
    if render_app.world().contains_resource::<Installed>() {
        return;
    }
    app.add_plugins(ExtractResourcePlugin::<DroppedItemScene>::default());
    load_internal_asset!(app, ITEM_SHADER_HANDLE, "dropped_item.wesl", item_shader);
    crate::pipeline_warmup::register::<ItemPipeline>(app);
    crate::install_opaque_phase_reset(app.sub_app_mut(RenderApp));
    crate::world_passes::install(app.sub_app_mut(RenderApp));
    app.sub_app_mut(RenderApp)
        .insert_resource(Installed)
        .init_resource::<ItemPipeline>()
        .init_resource::<TerrainItemMeshGenerations>()
        .add_render_command::<Opaque3d, DrawItemCommands>()
        .add_systems(RenderStartup, init_gpu)
        .add_systems(
            Render,
            (
                terrain_items::begin_frame
                    .run_if(crate::fast_replay::full_frame)
                    .in_set(TerrainItemSessionSet)
                    .after(RenderSystems::ExtractCommands)
                    .before(RenderSystems::Queue),
                prepare_items
                    .run_if(crate::fast_replay::full_frame)
                    .in_set(RenderSystems::PrepareResources),
                prepare_bind_group
                    .in_set(RenderSystems::PrepareBindGroups)
                    .run_if(|gpu: Res<ItemGpu>| !gpu.draws.is_empty() || gpu.dynamic_count != 0),
                queue_items
                    .in_set(crate::world_passes::WorldPassSystems)
                    .in_set(RenderSystems::Queue),
            ),
        );
}

/// Resolves shared material constants before loading the dropped-item shader.
pub(crate) fn item_shader(source: &str, path: impl Into<String>) -> bevy::shader::Shader {
    crate::shader_safety::from_wesl(crate::material_shader::source(source), path)
}

/// Per-copy vertex-rate data: three affine rows, then texture placement, light levels and overlay,
/// then the item glint UV scale (zero without glint).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuItemInstance {
    rows: [[f32; 4]; 3],
    meta: [u32; 4],
    glint: [f32; 4],
}

const _: () = assert!(size_of::<GpuItemInstance>() == 80);

#[derive(Resource)]
struct ItemGpu {
    sampler: Sampler,
    environment: Buffer,
    instance_buffer: Buffer,
    instance_growth: crate::gpu_allocation::UploadRetry,
    mesh_buffer: Option<Buffer>,
    dynamic_buffer: Buffer,
    /// Vertex range of each model's mesh; empty for rejected models.
    ranges: Vec<ItemMeshRange>,
    models: std::sync::Arc<[render_model::DroppedItemModel]>,
    order: Vec<batching::CopyOrder>,
    glint_sampler: Sampler,
    /// The uploaded item glint and the pixels it holds (`None` for the transparent fallback).
    glint: Option<glint::UploadedGlint>,
    _atlas: Option<Texture>,
    atlas_view: Option<TextureView>,
    /// Waits to retry a failed upload until released atlas memory retires.
    upload: crate::gpu_allocation::UploadRetry,
    models_revision: u64,
    /// Current model slots given priority during the last resource rebuild.
    prioritized_models: Vec<bool>,
    dynamic_count: u32,
    /// This frame's dynamic vertex ranges, each with the identity-transform instance holding its
    /// light levels.
    dynamic_draws: Vec<(Range<u32>, u32)>,
    /// This frame's `(vertex range, instance index)` draws.
    draws: Vec<ItemDraw>,
    /// Reused per-frame instance staging for the instance buffer upload.
    instance_scratch: Vec<GpuItemInstance>,
    next_instances: Vec<GpuItemInstance>,
    uploaded_dynamic: Option<std::sync::Arc<[ItemMeshVertex]>>,
    /// Reused per-frame marks of the model slots current instances reference.
    current_scratch: Vec<bool>,
    /// Bit patterns last written to `environment`; equal frames skip the write.
    environment_bits: Option<[u32; 4]>,
    /// The draws and buffers hold the whole extracted scene, so they stay valid until it changes.
    prepared: bool,
    bind_group: Option<BindGroup>,
    view_buffer_id: Option<BufferId>,
    #[cfg(test)]
    upload_calls: u64,
}

/// A model's uploaded vertices and the cull mode its surface supports.
#[derive(Clone, Default)]
struct ItemMeshRange {
    layers: Range<u32>,
    cost: Option<render_model::dropped_item::ItemModelCost>,
    extent: glam::Vec3,
    vertices: Range<u32>,
    cull_back: bool,
    bounds: Option<DroppedItemBounds>,
    /// Valid geometry that fits alone but lost admission to other meshes.
    capacity_rejected: bool,
}

impl ItemMeshRange {
    /// Low half selects the first layer, high half scales local UVs to the physical array.
    fn placement(&self, side: u32) -> u32 {
        let ratio = side / self.cost.expect("only admitted models draw").side;
        self.layers.start | (ratio << u16::BITS)
    }
}

/// One ordered draw, including the cull mode allowed by its model and transform.
struct ItemDraw {
    vertices: Range<u32>,
    instance: u32,
    cull_back: bool,
    bounds: Option<DroppedItemBounds>,
}

impl ItemDraw {
    /// Removes rear faces only when this view cannot clip or enter the item's closed surface.
    fn culls_in_view(&self, view: Option<&DroppedItemCullView>) -> bool {
        self.cull_back
            && self
                .bounds
                .zip(view)
                .is_some_and(|(bounds, view)| bounds.allows_back_face_culling(view))
    }
}

/// Calls `submit(vertices, instances, culls)` once per run of consecutive draws sharing a
/// mesh range and this view's cull mode. Their instance slots are adjacent, so one instanced
/// draw rasterizes the same primitives, in the same order, as one draw per copy.
fn for_each_instanced_run(
    draws: &[ItemDraw],
    view: Option<&DroppedItemCullView>,
    mut submit: impl FnMut(Range<u32>, Range<u32>, bool),
) {
    let mut run: Option<(Range<u32>, Range<u32>, bool)> = None;
    for draw in draws {
        let culls = draw.culls_in_view(view);
        if let Some((vertices, instances, run_culls)) = &mut run
            && *vertices == draw.vertices
            && instances.end == draw.instance
            && *run_culls == culls
        {
            instances.end += 1;
            continue;
        }
        let next = (
            draw.vertices.clone(),
            draw.instance..draw.instance + 1,
            culls,
        );
        if let Some((vertices, instances, culls)) = run.replace(next) {
            submit(vertices, instances, culls);
        }
    }
    if let Some((vertices, instances, culls)) = run {
        submit(vertices, instances, culls);
    }
}

/// The prepared pipelines for a view; draw commands switch modes without regrouping instances.
#[derive(Component)]
struct ItemViewPipelines {
    two_sided: CachedRenderPipelineId,
    closed: CachedRenderPipelineId,
    cull_view: Option<DroppedItemCullView>,
}

fn init_gpu(mut commands: Commands, device: Res<RenderDevice>) {
    commands.insert_resource(ItemGpu {
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("nearest dropped item sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..default()
        }),
        environment: device.create_buffer(&BufferDescriptor {
            label: Some("dropped item environment"),
            size: 16,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        instance_growth: default(),
        instance_buffer: device.create_buffer(&BufferDescriptor {
            label: Some("dropped item instances"),
            size: (2 * DYNAMIC_LIGHT_LEVELS * size_of::<GpuItemInstance>()) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        mesh_buffer: None,
        dynamic_buffer: device.create_buffer(&BufferDescriptor {
            label: Some("bounded dropped item dynamic geometry"),
            size: (MAX_DYNAMIC_ITEM_VERTICES * ITEM_MESH_VERTEX_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        ranges: Vec::new(),
        models: default(),
        order: Vec::new(),
        glint_sampler: glint::sampler(&device),
        glint: None,
        _atlas: None,
        atlas_view: None,
        upload: crate::gpu_allocation::UploadRetry::default(),
        models_revision: u64::MAX,
        prioritized_models: Vec::new(),
        dynamic_count: 0,
        dynamic_draws: Vec::new(),
        draws: Vec::new(),
        instance_scratch: Vec::new(),
        next_instances: Vec::new(),
        uploaded_dynamic: None,
        current_scratch: Vec::new(),
        environment_bits: None,
        prepared: false,
        bind_group: None,
        view_buffer_id: None,
        #[cfg(test)]
        upload_calls: 0,
    });
}

/// Refills `current` with marks for current instance models, including retained terrain
/// candidates, at stable model slots.
fn current_models(scene: &DroppedItemScene, current: &mut Vec<bool>) {
    current.clear();
    current.resize(scene.models.len(), false);
    for instance in scene.instances.iter().chain(
        scene
            .terrain_instances
            .iter()
            .map(|candidate| &candidate.instance),
    ) {
        if let Some(required) = current.get_mut(instance.model as usize) {
            *required = true;
        }
    }
}

fn prepare_items(
    scene: Res<DroppedItemScene>,
    terrain: Res<TerrainItemMeshGenerations>,
    uploads: crate::upload_staging::FrameUploads,
    mut gpu: ResMut<ItemGpu>,
) {
    // A hidden catalog can still need prewarming or a retry after an allocation failure.
    if scene.instances.is_empty()
        && scene.dynamic.is_empty()
        && scene.terrain_instances.is_empty()
        && !scene.is_changed()
        && !gpu.upload.failed()
        && gpu.models_revision == scene.models_revision
    {
        if !gpu.draws.is_empty() || gpu.dynamic_count != 0 {
            gpu.draws.clear();
            gpu.dynamic_count = 0;
            gpu.dynamic_draws.clear();
        }
        return;
    }
    // Terrain candidates can change visibility without a new scene.
    if gpu.prepared && !scene.is_changed() && scene.terrain_instances.is_empty() {
        return;
    }
    gpu.prepared = false;
    let mut current = std::mem::take(&mut gpu.current_scratch);
    current_models(&scene, &mut current);
    let priority_changed = current != gpu.prioritized_models;
    let missing_current = current.iter().enumerate().any(|(slot, &required)| {
        required
            && gpu.ranges.get(slot).is_none_or(|range| {
                range.vertices.is_empty()
                    && (!gpu.prioritized_models.get(slot).copied().unwrap_or(false)
                        || (priority_changed && range.capacity_rejected))
            })
    });
    let failed = gpu.upload.failed();
    if gpu.models_revision != scene.models_revision
        || (failed && gpu.upload.take_ready())
        || (!failed && (gpu.atlas_view.is_none() || missing_current))
    {
        model_upload::rebuild_models(&scene, &current, &uploads.device, &uploads.queue, &mut gpu);
    }
    gpu.current_scratch = current;
    glint::upload(&scene, &uploads.device, &uploads.queue, &mut gpu);
    if scene.instances.is_empty()
        && scene.dynamic.is_empty()
        && !scene
            .terrain_instances
            .iter()
            .any(|candidate| terrain.visible(candidate))
    {
        gpu.draws.clear();
        gpu.dynamic_count = 0;
        gpu.dynamic_draws.clear();
        return;
    }
    let previous_buffer = gpu.instance_buffer.id();
    let mut instances = std::mem::take(&mut gpu.next_instances);
    instances.clear();
    let mut draws = std::mem::take(&mut gpu.draws);
    draws.clear();
    batching::collect(
        &scene,
        &terrain,
        &uploads.device,
        &mut gpu,
        &mut draws,
        &mut instances,
    );
    dynamic_light_draws(&scene, &mut instances, &mut gpu.dynamic_draws);
    batching::upload_instances(&mut gpu, &uploads, &scene, previous_buffer, &instances);
    gpu.draws = draws;
    gpu.instance_scratch = instances;
    let environment = [
        scene.daylight,
        scene.glint_scroll[0],
        scene.glint_scroll[1],
        scene.glint_scroll[2],
    ];
    let environment_bits = environment.map(f32::to_bits);
    if gpu.environment_bits != Some(environment_bits) {
        uploads.write(
            &gpu.environment,
            0,
            bytemuck::cast_slice::<f32, u8>(&environment),
        );
        gpu.environment_bits = Some(environment_bits);
        #[cfg(test)]
        {
            gpu.upload_calls += 1;
        }
    }
    gpu.prepared = !gpu.upload.failed() && !gpu.instance_growth.failed();
}

struct ItemPipelineSpecializer;

#[derive(Resource)]
struct ItemPipeline {
    variants: Variants<RenderPipeline, ItemPipelineSpecializer>,
    bind_group_layout: BindGroupLayoutDescriptor,
}

impl FromWorld for ItemPipeline {
    fn from_world(_world: &mut World) -> Self {
        let bind_group_layout = item_bind_group_layout();
        let descriptor = item_pipeline_descriptor(bind_group_layout.clone());
        Self {
            variants: Variants::new(ItemPipelineSpecializer, descriptor),
            bind_group_layout,
        }
    }
}

fn item_bind_group_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "dropped item bind group layout",
        &[
            BindGroupLayoutEntry {
                binding: 0,
                // The fragment stage reads the camera position for distance fog.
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
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 3,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(16),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 4,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 5,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
        ],
    )
}

fn item_pipeline_descriptor(layout: BindGroupLayoutDescriptor) -> RenderPipelineDescriptor {
    RenderPipelineDescriptor {
        label: Some("dropped item pipeline".into()),
        layout: vec![layout, crate::lighting::layout()],
        vertex: VertexState {
            shader: ITEM_SHADER_HANDLE,
            entry_point: Some("item_vertex".into()),
            buffers: vec![
                VertexBufferLayout {
                    array_stride: ITEM_MESH_VERTEX_BYTES as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: vec![
                        VertexAttribute {
                            format: VertexFormat::Float32x3,
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 12,
                            shader_location: 1,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x3,
                            offset: 20,
                            shader_location: 2,
                        },
                        VertexAttribute {
                            format: VertexFormat::Uint32,
                            offset: 32,
                            shader_location: 7,
                        },
                        VertexAttribute {
                            format: VertexFormat::Unorm8x4,
                            offset: 36,
                            shader_location: 8,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: std::mem::offset_of!(ItemMeshVertex, glint_scale) as u64,
                            shader_location: 10,
                        },
                    ],
                },
                VertexBufferLayout {
                    array_stride: size_of::<GpuItemInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: vec![
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 3,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 4,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 32,
                            shader_location: 5,
                        },
                        VertexAttribute {
                            format: VertexFormat::Uint32x4,
                            offset: 48,
                            shader_location: 6,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 64,
                            shader_location: 9,
                        },
                    ],
                },
            ],
            ..default()
        },
        fragment: Some(FragmentState {
            shader: ITEM_SHADER_HANDLE,
            entry_point: Some("item_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: render_scene::SCENE_COLOR_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        depth_stencil: Some(DepthStencilState {
            format: CORE_3D_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: default(),
            bias: default(),
        }),
        ..default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, SpecializerKey)]
struct ItemPipelineKey {
    msaa: Msaa,
    format: wgpu::TextureFormat,
    cull_back: bool,
    invert_culling: bool,
}

impl Specializer<RenderPipeline> for ItemPipelineSpecializer {
    type Key = ItemPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        descriptor.primitive.cull_mode = key.cull_back.then_some(Face::Back);
        descriptor.primitive.front_face = if key.invert_culling {
            FrontFace::Cw
        } else {
            FrontFace::Ccw
        };
        descriptor.multisample.count = key.msaa.samples();
        crate::alpha_coverage::apply(descriptor, true);
        descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap()
            .format = key.format;
        Ok(key)
    }
}

fn prepare_bind_group(
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    pipeline: Res<ItemPipeline>,
    view_uniforms: Res<ViewUniforms>,
    mut gpu: ResMut<ItemGpu>,
) {
    let Some(view_binding) = view_uniforms.uniforms.binding() else {
        gpu.bind_group = None;
        return;
    };
    let (Some(atlas_view), Some(glint)) = (gpu.atlas_view.as_ref(), gpu.glint.as_ref()) else {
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
    let bind_group = device.create_bind_group(
        "dropped item bind group",
        &cache.get_bind_group_layout(&pipeline.bind_group_layout),
        &[
            BindGroupEntry {
                binding: 0,
                resource: view_binding,
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(atlas_view),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(&gpu.sampler),
            },
            BindGroupEntry {
                binding: 3,
                resource: gpu.environment.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(&glint.view),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::Sampler(&gpu.glint_sampler),
            },
        ],
    );
    gpu.bind_group = Some(bind_group);
    gpu.view_buffer_id = Some(view_buffer.id());
}

/// The per-view state item queuing reads from each extracted camera.
type ItemView = (
    Entity,
    &'static MainEntity,
    &'static ExtractedView,
    &'static bevy::render::camera::ExtractedCamera,
    &'static Msaa,
    Option<&'static bevy::render::camera::TemporalJitter>,
);

#[derive(SystemParam)]
struct QueueItemParams<'w, 's> {
    pipeline_cache: Res<'w, PipelineCache>,
    pipeline: ResMut<'w, ItemPipeline>,
    scene: Res<'w, DroppedItemScene>,
    terrain: Res<'w, TerrainItemMeshGenerations>,
    phases: ResMut<'w, ViewBinnedRenderPhases<Opaque3d>>,
    draw_functions: Res<'w, DrawFunctions<Opaque3d>>,
    views: Query<'w, 's, ItemView>,
}

fn queue_items(mut commands: Commands, mut params: QueueItemParams<'_, '_>) {
    if params.scene.instances.is_empty()
        && params.scene.dynamic.is_empty()
        && !params
            .scene
            .terrain_instances
            .iter()
            .any(|candidate| params.terrain.visible(candidate))
    {
        return;
    }
    let draw_function = params.draw_functions.read().id::<DrawItemCommands>();
    for (view_entity, main_entity, view, _, msaa, jitter) in &params.views {
        let Some(phase) = params.phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Ok(pipeline_id) = params.pipeline.variants.specialize(
            &params.pipeline_cache,
            ItemPipelineKey {
                msaa: *msaa,
                format: view.target_format,
                cull_back: false,
                invert_culling: view.invert_culling,
            },
        ) else {
            continue;
        };

        let Ok(closed) = params.pipeline.variants.specialize(
            &params.pipeline_cache,
            ItemPipelineKey {
                msaa: *msaa,
                format: view.target_format,
                cull_back: closed_item_culling(*msaa),
                invert_culling: view.invert_culling,
            },
        ) else {
            continue;
        };
        let projection = || view.clip_from_view * view.world_from_view.to_matrix().inverse();
        let clip_from_world = if jitter.is_some() {
            projection()
        } else {
            view.clip_from_world.unwrap_or_else(projection)
        };
        commands.entity(view_entity).insert(ItemViewPipelines {
            two_sided: pipeline_id,
            closed,
            cull_view: DroppedItemCullView::new(
                clip_from_world,
                view.world_from_view.translation(),
            ),
        });

        phase.add(
            Opaque3dBatchSetKey {
                draw_function,
                pipeline: pipeline_id,
                material_bind_group_index: None,
                lightmap_slab: None,
                slabs: default(),
            },
            Opaque3dBinKey {
                asset_id: AssetId::<Shader>::default().untyped(),
            },
            (view_entity, *main_entity),
            InputUniformIndex::default(),
            BinnedRenderPhaseType::NonMesh,
        );
    }
}

type DrawItemCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuActors as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawItems,
    ),
>;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Retain the two vertex streams and the cull pipeline chosen for each run.
pub(crate) fn capture(
    out: &mut crate::fast_replay::draws::Capture,
    key: &Opaque3dBatchSetKey,
    f: &bevy::render::render_phase::DrawFunctionsInternal<Opaque3d>,
) -> Option<()> {
    if f.get_id::<DrawItemCommands>() != Some(key.draw_function) {
        return None;
    }
    let gpu = out.world.get_resource::<ItemGpu>()?;
    let view = out.world.get::<ItemViewPipelines>(out.entity)?;
    let normal = out.cache.get_render_pipeline(view.two_sided)?;
    let closed = out.cache.get_render_pipeline(view.closed)?;
    let groups: [&wgpu::BindGroup; 2] = [gpu.bind_group.as_ref()?, out.light?];
    let mut emit = |buffer: &Buffer, vertices, instances, culls| {
        let pipeline = if culls { closed } else { normal };
        let draw = out.push(pipeline, &groups, vertices, instances);
        draw.vertices = [
            Some(((**buffer).clone(), 0)),
            Some(((*gpu.instance_buffer).clone(), 0)),
        ];
    };
    if let Some(mesh) = &gpu.mesh_buffer {
        for_each_instanced_run(&gpu.draws, view.cull_view.as_ref(), |v, i, c| {
            emit(mesh, v, i, c)
        });
    }
    if gpu.dynamic_count != 0 {
        for (range, i) in &gpu.dynamic_draws {
            emit(&gpu.dynamic_buffer, range.clone(), *i..*i + 1, false);
        }
    }
    Some(())
}

struct DrawItems;

impl<P: PhaseItem> RenderCommand<P> for DrawItems {
    type Param = (SRes<ItemGpu>, SRes<PipelineCache>);
    type ViewQuery = (Read<ViewUniformOffset>, Read<ItemViewPipelines>);
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        view: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let (gpu, cache) = gpu;
        let (gpu, cache) = (gpu.into_inner(), cache.into_inner());
        let (view, pipelines) = view;
        let Some(two_sided) = cache.get_render_pipeline(pipelines.two_sided) else {
            return RenderCommandResult::Skip;
        };
        let closed = cache
            .get_render_pipeline(pipelines.closed)
            .unwrap_or(two_sided);
        let _zone = bevy::log::info_span!("dropped_item.draw").entered();
        let Some(bind_group) = gpu.bind_group.as_ref() else {
            return RenderCommandResult::Success;
        };
        pass.set_bind_group(0, bind_group, &[view.offset]);
        pass.set_vertex_buffer(1, gpu.instance_buffer.slice(..));
        if let Some(mesh) = gpu.mesh_buffer.as_ref() {
            pass.set_vertex_buffer(0, mesh.slice(..));
            for_each_instanced_run(
                &gpu.draws,
                pipelines.cull_view.as_ref(),
                |vertices, instances, culls| {
                    pass.set_render_pipeline(if culls { closed } else { two_sided });
                    pass.draw(vertices, instances);
                },
            );
        }
        if gpu.dynamic_count != 0 {
            pass.set_render_pipeline(two_sided);
            pass.set_vertex_buffer(0, gpu.dynamic_buffer.slice(..));
            for (vertices, instance) in &gpu.dynamic_draws {
                pass.draw(vertices.clone(), *instance..*instance + 1);
            }
        }
        RenderCommandResult::Success
    }
}

/// Splits the dynamic vertices into whole-triangle light runs. Each distinct light pair gets one
/// identity-transform instance; vertices after the last run draw at full brightness.
fn dynamic_light_draws(
    scene: &DroppedItemScene,
    instances: &mut Vec<GpuItemInstance>,
    draws: &mut Vec<(Range<u32>, u32)>,
) {
    draws.clear();
    if scene.dynamic.is_empty() {
        return;
    }
    let count = scene.dynamic.len() as u32;
    let mut light_instances = [None; DYNAMIC_LIGHT_LEVELS];
    let mut start = 0;
    let runs = scene
        .dynamic_light
        .iter()
        .map(|run| (run.end, run.block, run.sky));
    for (end, block, sky) in runs.chain(std::iter::once((count, 15, 15))) {
        let end = end.min(count) / 3 * 3;
        if end <= start {
            continue;
        }
        let [block, sky] = [block, sky].map(|level| u32::from(level.min(15)));
        let instance = *light_instances[(block * 16 + sky) as usize].get_or_insert_with(|| {
            instances.push(GpuItemInstance {
                rows: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
                meta: [0, block, sky, 0],
                glint: [0.0; 4],
            });
            instances.len() as u32 - 1
        });
        draws.push((start..end, instance));
        start = end;
    }
}

/// Alpha-to-coverage can leave samples open to rear faces at texture edges.
/// Retain two-sided drawing for those passes so their coverage stays unchanged.
fn closed_item_culling(msaa: Msaa) -> bool {
    msaa == Msaa::Off
}

impl crate::pipeline_warmup::PrewarmPipelines for ItemPipeline {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        for cull_back in [false, true]
            .into_iter()
            .filter(|&cull| !cull || closed_item_culling(view.msaa))
        {
            for invert_culling in [false, true] {
                ids.push(self.variants.specialize(
                    cache,
                    ItemPipelineKey {
                        msaa: view.msaa,
                        format: view.format,
                        cull_back,
                        invert_culling,
                    },
                )?);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "dropped_item_render/upload_tests.rs"]
mod upload_tests;

#[cfg(test)]
#[path = "dropped_item_render/priority_tests.rs"]
mod priority_tests;

#[cfg(test)]
#[path = "dropped_item_render/settled_tests.rs"]
mod settled_tests;

#[cfg(test)]
#[path = "dropped_item_render/pipeline_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "dropped_item_render/culling_raster_tests.rs"]
mod culling_raster_tests;
