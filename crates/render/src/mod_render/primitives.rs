//! Mod world primitives: one premultiplied, depth-tested, non-writing draw per view, after
//! the world's own transparent geometry. Block highlights use a separate through-world draw.

use crate::upload_staging::FrameUploads;
use bevy::render::render_phase::AddRenderCommand;
use bevy::render::render_resource::ShaderType;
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
    prelude::*,
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        render_phase::{
            DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand, RenderCommandResult,
            SetItemPipeline, TrackedRenderPass, ViewSortedRenderPhases,
        },
        render_resource::{
            BindGroup, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
            BindingType, BlendState, Buffer, BufferBindingType, BufferDescriptor, BufferId,
            BufferSize, BufferUsages, Canonical, ColorTargetState, ColorWrites, CompareFunction,
            DepthStencilState, FragmentState, PipelineCache, RenderPipeline,
            RenderPipelineDescriptor, ShaderStages, Specializer, SpecializerKey, Variants,
            VertexState,
        },
        renderer::RenderDevice,
        sync_world::MainEntity,
        view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms},
    },
};
use mod_render::geometry::ModVertex;
use render_scene::ModRenderScene;
use std::sync::Arc;

pub(crate) mod bundles;

const PRIMITIVE_SHADER: Handle<Shader> = uuid_handle!("8e1f4b6c-2d7a-4c93-b5e0-7a19c3d84f26");
const VERTEX_BYTES: u64 = std::mem::size_of::<ModVertex>() as u64;
const FRAME_BYTES: u64 = std::mem::size_of::<[f32; 4]>() as u64;
/// After the world's own transparent geometry, before the camera overlay at `f32::MAX`.
pub(crate) const PRIMITIVE_DISTANCE: f32 = f32::MAX / 2.0;

pub(super) fn install(app: &mut App) {
    crate::pipeline_warmup::register::<PrimitivePipeline>(app);
    crate::world_projection::install_shader(app);
    load_internal_asset!(
        app,
        PRIMITIVE_SHADER,
        "primitives.wesl",
        crate::shader_safety::from_wesl
    );
    crate::transparent_phase::install(app.sub_app_mut(RenderApp));
    crate::world_passes::install(app.sub_app_mut(RenderApp));
    app.sub_app_mut(RenderApp)
        .init_resource::<PrimitivePipeline>()
        .init_resource::<bundles::BundleGpu>()
        .add_render_command::<Transparent3d, DrawPrimitiveCommands>()
        .add_render_command::<Transparent3d, DrawBlockHighlightCommands>()
        .add_systems(RenderStartup, init_gpu)
        .configure_sets(Render, PrimitiveSystems.run_if(has_primitive_work))
        .add_systems(
            Render,
            (
                prepare.in_set(RenderSystems::PrepareResources),
                prepare_bind_group.in_set(RenderSystems::PrepareBindGroups),
                queue
                    .in_set(crate::world_passes::WorldPassSystems)
                    .in_set(RenderSystems::Queue),
            )
                .in_set(PrimitiveSystems),
        );
}

/// The primitive systems: guest, debug, block-highlight and bundle geometry uploads and draws.
#[derive(bevy::ecs::schedule::SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct PrimitiveSystems;

/// Whether the primitive systems have anything to do: geometry or bundles in the scene, storage
/// of removed bundles to retire, counts from the last geometry to clear, or storage not yet
/// allocated. Otherwise preparing writes nothing, binding has nothing new to bind, and queueing
/// adds no item.
pub(crate) fn has_primitive_work(
    scene: Option<Res<ModRenderScene>>,
    gpu: Option<Res<PrimitiveGpu>>,
    bundles: Option<Res<bundles::BundleGpu>>,
) -> bool {
    let (Some(scene), Some(gpu)) = (scene, gpu) else {
        return false;
    };
    !scene.vertices.is_empty()
        || !scene.debug_vertices.is_empty()
        || !scene.block_vertices.is_empty()
        || !scene.bundle_vertices.is_empty()
        || bundles.is_some_and(|bundles| !bundles.0.is_empty())
        || gpu.vertex_count != 0
        || gpu.block_count != 0
        || gpu.vertices.is_none()
}

#[derive(Resource)]
pub(crate) struct PrimitiveGpu {
    bind_group: Option<BindGroup>,
    vertices: Option<mod_render::GpuAllocation<Buffer>>,
    capacity: u64,
    uploaded: Arc<[ModVertex]>,
    uploaded_debug: Arc<[ModVertex]>,
    uploaded_blocks: Arc<[ModVertex]>,
    block_count: u32,
    pub(crate) vertex_count: u32,
    frame: mod_render::GpuAllocation<Buffer>,
    uploaded_time: Option<[u32; 2]>,
    view_buffer_id: Option<BufferId>,
}

fn vertex_descriptor(vertices: u64) -> BufferDescriptor<'static> {
    BufferDescriptor {
        label: Some("mod primitive vertices"),
        size: vertices.max(6) * VERTEX_BYTES,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }
}

/// Creates the shared host primitive buffer independently of signed bundle allocations.
pub(crate) fn init_gpu(mut commands: Commands, device: Res<RenderDevice>) {
    commands.init_resource::<bundles::BundleGpu>();
    if let Some(gpu) = PrimitiveGpu::new(&device, None) {
        commands.insert_resource(gpu);
    }
}

impl PrimitiveGpu {
    /// Allocates vertex capacity and the animation uniform through their owner's ledger.
    fn new(device: &RenderDevice, ledger: Option<&mod_render::GpuLedger>) -> Option<Self> {
        Some(Self {
            vertices: Some(mod_render::GpuAllocation::new(
                ledger,
                vertex_descriptor(6).size,
                || crate::gpu_allocation::buffer(device, &vertex_descriptor(6)),
            )?),
            capacity: 6,
            uploaded: Arc::from([]),
            uploaded_debug: Arc::from([]),
            uploaded_blocks: Arc::from([]),
            block_count: 0,
            vertex_count: 0,
            uploaded_time: None,
            frame: mod_render::GpuAllocation::new(ledger, FRAME_BYTES, || {
                crate::gpu_allocation::buffer(
                    device,
                    &BufferDescriptor {
                        label: Some("mod primitive frame"),
                        size: FRAME_BYTES,
                        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    },
                )
            })?,
            bind_group: None,
            view_buffer_id: None,
        })
    }
}

fn prepare(
    scene: Option<Res<ModRenderScene>>,
    time: Res<Time>,
    uploads: FrameUploads,
    mut gpu: ResMut<PrimitiveGpu>,
    mut bundles: ResMut<bundles::BundleGpu>,
) {
    let Some(scene) = scene else { return };
    let time = [time.elapsed_secs_wrapped(), time.delta_secs()];
    upload(
        &mut gpu,
        &scene.vertices,
        [&scene.debug_vertices, &scene.block_vertices],
        time,
        &uploads,
        None,
    );
    bundles.prepare(&scene, time, &uploads);
}

/// Updates one owner's primitive storage without releasing capacity when its scene shrinks.
fn upload(
    gpu: &mut PrimitiveGpu,
    vertices: &Arc<[ModVertex]>,
    [debug_vertices, block_vertices]: [&Arc<[ModVertex]>; 2],
    time: [f32; 2],
    uploads: &FrameUploads,
    ledger: Option<&mod_render::GpuLedger>,
) {
    let needed = (vertices.len() + debug_vertices.len() + block_vertices.len()) as u64;
    let grew = needed > gpu.capacity || gpu.vertices.is_none();
    if grew {
        let capacity = vertex_capacity(needed, debug_vertices.len());
        gpu.bind_group = None;
        if !super::buffers::replace(
            &mut gpu.vertices,
            &vertex_descriptor(capacity),
            ledger,
            &uploads.device,
            &uploads.queue,
        ) {
            if gpu.vertices.is_none() {
                gpu.capacity = 0;
                gpu.vertex_count = 0;
                gpu.block_count = 0;
            }
            return;
        }
        gpu.capacity = capacity;
    }
    let storage = gpu.vertices.as_ref().expect("admitted primitive storage");
    let previous_primitive_count = gpu.uploaded.len() + gpu.uploaded_debug.len();
    let guest_changed = grew || !Arc::ptr_eq(&gpu.uploaded, vertices);
    let debug_changed = suffix_upload_changed(
        &gpu.uploaded_debug,
        debug_vertices,
        gpu.uploaded.len(),
        vertices.len(),
        grew,
    );
    let primitive_count = vertices.len() + debug_vertices.len();
    let blocks_changed = suffix_upload_changed(
        &gpu.uploaded_blocks,
        block_vertices,
        previous_primitive_count,
        primitive_count,
        grew,
    );
    let time_bits = time.map(f32::to_bits);
    let frame_changed = needed > 0 && gpu.uploaded_time != Some(time_bits);
    let frame = [time[0], time[1], 0.0, 0.0];
    uploads.write_batch(&[
        (
            storage,
            0,
            if guest_changed {
                bytemuck::cast_slice(vertices)
            } else {
                &[]
            },
        ),
        (
            storage,
            vertices.len() as u64 * VERTEX_BYTES,
            if debug_changed {
                bytemuck::cast_slice(debug_vertices)
            } else {
                &[]
            },
        ),
        (
            storage,
            primitive_count as u64 * VERTEX_BYTES,
            if blocks_changed {
                bytemuck::cast_slice(block_vertices)
            } else {
                &[]
            },
        ),
        (
            &gpu.frame,
            0,
            if frame_changed {
                bytemuck::bytes_of(&frame)
            } else {
                &[]
            },
        ),
    ]);
    if guest_changed {
        gpu.uploaded = Arc::clone(vertices);
    }
    if debug_changed {
        gpu.uploaded_debug = Arc::clone(debug_vertices);
    }
    if blocks_changed {
        gpu.uploaded_blocks = Arc::clone(block_vertices);
    }
    if frame_changed {
        gpu.uploaded_time = Some(time_bits);
    }
    gpu.vertex_count = primitive_count as u32;
    gpu.block_count = block_vertices.len() as u32;
}

/// Reserves room for admitted mod output, block highlights and the host's debug geometry.
fn vertex_capacity(needed: u64, debug_vertices: usize) -> u64 {
    needed.next_power_of_two().min(
        (mod_render::geometry::MAX_VERTICES
            + mod_api::MAX_BLOCK_HIGHLIGHTS * super::block_highlights::MAX_VERTICES_PER_BLOCK
            + debug_vertices) as u64,
    )
}

/// Uploads a suffix again when its geometry, offset or backing storage changes.
fn suffix_upload_changed(
    previous: &Arc<[ModVertex]>,
    next: &Arc<[ModVertex]>,
    previous_offset: usize,
    next_offset: usize,
    grew: bool,
) -> bool {
    grew || previous_offset != next_offset || !Arc::ptr_eq(previous, next)
}

#[cfg(test)]
mod upload_tests {
    use super::*;

    /// The primitive systems run until the last geometry's counts are cleared, then stop; at rest
    /// a prepare leaves the uploaded state as it is.
    #[test]
    fn primitive_systems_idle_once_the_last_geometry_is_cleared() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut app, _) = crate::queue_review_support::app();
        app.init_resource::<Time>();
        app.world_mut().run_system_once(init_gpu).unwrap();
        app.insert_resource(ModRenderScene::default());
        let has_work = |app: &mut App| app.world_mut().run_system_once(has_primitive_work).unwrap();
        assert!(!has_work(&mut app));
        app.world_mut()
            .resource_mut::<ModRenderScene>()
            .set_debug_vertices(vec![ModVertex::default(); 6].into());
        assert!(has_work(&mut app));
        app.world_mut().run_system_once(prepare).unwrap();
        assert_eq!(app.world().resource::<PrimitiveGpu>().vertex_count, 6);
        app.world_mut()
            .resource_mut::<ModRenderScene>()
            .set_debug_vertices(Arc::from([]));
        assert!(
            has_work(&mut app),
            "the uploaded counts still need clearing"
        );
        app.world_mut().run_system_once(prepare).unwrap();
        assert!(!has_work(&mut app));
        let rest = |gpu: &PrimitiveGpu| {
            (
                gpu.capacity,
                gpu.vertex_count,
                gpu.block_count,
                gpu.bind_group.is_some(),
            )
        };
        let before = rest(app.world().resource::<PrimitiveGpu>());
        app.world_mut().run_system_once(prepare).unwrap();
        assert_eq!(rest(app.world().resource::<PrimitiveGpu>()), before);
        assert!(!has_work(&mut app));
    }

    #[test]
    fn debug_geometry_fits_beside_maximum_mod_output_and_block_highlights() {
        let maximum = mod_render::geometry::MAX_VERTICES
            + mod_api::MAX_BLOCK_HIGHLIGHTS
                * super::super::block_highlights::MAX_VERTICES_PER_BLOCK;
        for debug_vertices in [0, 6, 65_538] {
            let needed = (maximum + debug_vertices) as u64;
            assert_eq!(vertex_capacity(needed, debug_vertices), needed);
        }
    }

    #[test]
    fn host_debug_vertices_upload_beside_primitives_and_block_highlights() {
        let (mut app, _) = crate::queue_review_support::app();
        let staging =
            crate::upload_staging::BufferUploadStaging::new(app.world().resource::<RenderDevice>());
        app.insert_resource(staging);
        let mut state = bevy::ecs::system::SystemState::<FrameUploads>::new(app.world_mut());
        let uploads = state.get(app.world()).unwrap();
        let device = &*uploads.device;
        let mut gpu = PrimitiveGpu::new(device, None).unwrap();
        let vertices: Arc<[ModVertex]> = vec![ModVertex::default(); 6].into();
        let debug: Arc<[ModVertex]> = vec![ModVertex::default(); 12].into();
        let blocks: Arc<[ModVertex]> = vec![ModVertex::default(); 36].into();
        upload(
            &mut gpu,
            &vertices,
            [&debug, &blocks],
            [0.; 2],
            &uploads,
            None,
        );
        assert_eq!(gpu.vertex_count as usize, vertices.len() + debug.len());
        assert_eq!(gpu.block_count as usize, blocks.len());
        assert!(Arc::ptr_eq(&gpu.uploaded_debug, &debug));
        let staging = app
            .world()
            .resource::<crate::upload_staging::BufferUploadStaging>();
        let first = staging.stats();
        assert_eq!(first.staged_writes, 4);
        assert_eq!(first.batches, 1);
        upload(
            &mut gpu,
            &vertices,
            [&debug, &blocks],
            [0.; 2],
            &uploads,
            None,
        );
        assert_eq!(staging.stats(), first);
        let empty = Arc::from([]);
        upload(
            &mut gpu,
            &vertices,
            [&empty, &blocks],
            [0.; 2],
            &uploads,
            None,
        );
        assert_eq!(gpu.vertex_count as usize, vertices.len());
        assert_eq!(gpu.block_count as usize, blocks.len());
        assert!(gpu.uploaded_debug.is_empty());
    }

    #[test]
    fn unchanged_blocks_skip_upload_but_prefix_resize_moves_their_suffix() {
        let vertices: Arc<[ModVertex]> = vec![ModVertex::default(); 36].into();
        assert!(!suffix_upload_changed(
            &vertices, &vertices, 108, 108, false
        ));
        assert!(suffix_upload_changed(&vertices, &vertices, 108, 114, false));
        assert!(suffix_upload_changed(&vertices, &vertices, 108, 108, true));
        let moved: Arc<[ModVertex]> = vec![ModVertex::default(); 36].into();
        assert!(suffix_upload_changed(&vertices, &moved, 108, 108, false));
    }
}

struct PrimitiveSpecializer;

#[derive(Resource)]
pub(crate) struct PrimitivePipeline {
    variants: Variants<RenderPipeline, PrimitiveSpecializer>,
    pub(crate) layout: BindGroupLayoutDescriptor,
}

impl FromWorld for PrimitivePipeline {
    fn from_world(_world: &mut World) -> Self {
        let layout = BindGroupLayoutDescriptor::new(
            "mod primitive layout",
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
                        min_binding_size: BufferSize::new(VERTEX_BYTES),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(FRAME_BYTES),
                    },
                    count: None,
                },
            ],
        );
        let descriptor = RenderPipelineDescriptor {
            label: Some("mod primitive pipeline".into()),
            layout: vec![layout.clone()],
            vertex: VertexState {
                shader: PRIMITIVE_SHADER,
                entry_point: Some("mod_primitive_vertex".into()),
                buffers: Vec::new(),
                ..default()
            },
            fragment: Some(FragmentState {
                shader: PRIMITIVE_SHADER,
                entry_point: Some("mod_primitive_fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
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
            variants: Variants::new(PrimitiveSpecializer, descriptor),
            layout,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, SpecializerKey)]
pub(crate) struct PrimitiveKey {
    pub(crate) msaa: Msaa,
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) through_world: bool,
}

impl Specializer<RenderPipeline> for PrimitiveSpecializer {
    type Key = PrimitiveKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        descriptor.multisample.count = key.msaa.samples();
        descriptor.label = Some(if key.through_world {
            "block highlights pipeline".into()
        } else {
            "mod primitive pipeline".into()
        });
        descriptor.depth_stencil.as_mut().unwrap().depth_compare = Some(if key.through_world {
            CompareFunction::Always
        } else {
            CompareFunction::GreaterEqual
        });
        descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap()
            .format = key.format;
        Ok(key)
    }
}

impl PrimitivePipeline {
    pub(crate) fn specialize(
        &mut self,
        cache: &PipelineCache,
        key: PrimitiveKey,
    ) -> Result<bevy::render::render_resource::CachedRenderPipelineId, BevyError> {
        self.variants.specialize(cache, key)
    }
}

fn prepare_bind_group(
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    pipeline: Res<PrimitivePipeline>,
    view_uniforms: Res<ViewUniforms>,
    mut gpu: ResMut<PrimitiveGpu>,
    mut bundles: ResMut<bundles::BundleGpu>,
) {
    bind(&device, &cache, &pipeline, &view_uniforms, &mut gpu);
    for (_, bundle) in &mut bundles.0 {
        if let Some(bundle) = bundle {
            bind(&device, &cache, &pipeline, &view_uniforms, bundle);
        }
    }
}

/// Rebuilds a primitive binding only after one of its buffers changes.
fn bind(
    device: &RenderDevice,
    cache: &PipelineCache,
    pipeline: &PrimitivePipeline,
    view_uniforms: &ViewUniforms,
    gpu: &mut PrimitiveGpu,
) {
    let Some(vertices) = gpu.vertices.as_ref() else {
        gpu.bind_group = None;
        return;
    };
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
    gpu.bind_group = Some(device.create_bind_group(
        "mod primitive bind group",
        &cache.get_bind_group_layout(&pipeline.layout),
        &[
            BindGroupEntry {
                binding: 0,
                resource: view_binding,
            },
            BindGroupEntry {
                binding: 1,
                resource: vertices.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: gpu.frame.as_entire_binding(),
            },
        ],
    ));
    gpu.view_buffer_id = Some(view_buffer.id());
}

pub(crate) fn queue(
    cache: Res<PipelineCache>,
    mut pipeline: ResMut<PrimitivePipeline>,
    scene: Option<Res<ModRenderScene>>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    views: Query<(
        Entity,
        &MainEntity,
        &ExtractedView,
        &bevy::render::camera::ExtractedCamera,
        &Msaa,
    )>,
) {
    // Queue precedes upload, so this frame's scene decides; the draw reads the upload.
    let Some(scene) = scene else { return };
    let regular = !scene.vertices.is_empty() || !scene.debug_vertices.is_empty();
    let highlights = !scene.block_vertices.is_empty();
    let draw_functions = draw_functions.read();
    for (view_entity, main_entity, view, _, msaa) in &views {
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        for (draw_index, through_world) in std::iter::once((0, false))
            .chain(std::iter::once((0, true)))
            .chain(
                scene
                    .bundle_vertices
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, vertices))| !vertices.is_empty())
                    .map(|(index, _)| (index + 1, false)),
            )
        {
            if draw_index == 0 && !(if through_world { highlights } else { regular }) {
                continue;
            }
            let Ok(pipeline_id) = pipeline.specialize(
                &cache,
                PrimitiveKey {
                    msaa: *msaa,
                    format: view.target_format,
                    through_world,
                },
            ) else {
                continue;
            };
            crate::transparent_phase::add(
                phase,
                Transparent3d {
                    sorting_info:
                        bevy::core_pipeline::core_3d::TransparentSortingInfo3d::AlwaysOnTop,
                    entity: (view_entity, *main_entity),
                    pipeline: pipeline_id,
                    draw_function: if through_world {
                        draw_functions.id::<DrawBlockHighlightCommands>()
                    } else {
                        draw_functions.id::<DrawPrimitiveCommands>()
                    },
                    distance: PRIMITIVE_DISTANCE
                        + if through_world {
                            PRIMITIVE_DISTANCE * 0.1
                        } else {
                            0.0
                        },
                    batch_range: draw_index as u32..draw_index as u32 + 1,
                    extra_index: PhaseItemExtraIndex::None,
                    indexed: false,
                },
            );
        }
    }
}

pub(crate) type DrawPrimitiveCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuModPrimitives as usize },
    (SetItemPipeline, SetPrimitiveBindGroup, DrawPrimitives),
>;

pub(crate) type DrawBlockHighlightCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuModPrimitives as usize },
    (SetItemPipeline, SetPrimitiveBindGroup, DrawBlockHighlights),
>;

pub(crate) struct SetPrimitiveBindGroup;

impl<P: PhaseItem> RenderCommand<P> for SetPrimitiveBindGroup {
    type Param = (SRes<PrimitiveGpu>, SRes<bundles::BundleGpu>);
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        view_offset: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(gpu) = bundles::select(
            gpu.0.into_inner(),
            gpu.1.into_inner(),
            item.batch_range().start,
        ) else {
            return RenderCommandResult::Skip;
        };
        let Some(bind_group) = &gpu.bind_group else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, bind_group, &[view_offset.offset]);
        RenderCommandResult::Success
    }
}

pub(crate) struct DrawPrimitives;

impl<P: PhaseItem> RenderCommand<P> for DrawPrimitives {
    type Param = (SRes<PrimitiveGpu>, SRes<bundles::BundleGpu>);
    type ViewQuery = ();
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        _view: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(gpu) = bundles::select(
            gpu.0.into_inner(),
            gpu.1.into_inner(),
            item.batch_range().start,
        ) else {
            return RenderCommandResult::Skip;
        };
        let count = gpu.vertex_count;
        if count == 0 {
            return RenderCommandResult::Skip;
        }
        pass.draw(0..count, 0..1);
        RenderCommandResult::Success
    }
}

pub(crate) struct DrawBlockHighlights;

impl<P: PhaseItem> RenderCommand<P> for DrawBlockHighlights {
    type Param = SRes<PrimitiveGpu>;
    type ViewQuery = ();
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        _view: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let gpu = gpu.into_inner();
        if gpu.block_count == 0 {
            return RenderCommandResult::Skip;
        }
        pass.draw(gpu.vertex_count..gpu.vertex_count + gpu.block_count, 0..1);
        RenderCommandResult::Success
    }
}

impl crate::pipeline_warmup::PrewarmPipelines for PrimitivePipeline {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        for through_world in [false, true] {
            ids.push(self.variants.specialize(
                cache,
                PrimitiveKey {
                    msaa: view.msaa,
                    format: view.format,
                    through_world,
                },
            )?);
        }
        Ok(())
    }
}
