//! Mod post passes: each enabled pass reads the previous scene colour and writes the next,
//! after post-processing and before the HUD, timed per pass slot.

use crate::queue_writes::ProfiledQueue as _;
use bevy::prelude::IntoScheduleConfigs;
use bevy::prelude::Vec4Swizzles;
use bevy::tasks::Task;
use bevy::{
    core_pipeline::{Core3d, Core3dSystems},
    prelude::{
        Commands, Entity, Local, Msaa, Query, Res, ResMut, Resource, SubApp, SystemSet, Time,
        UVec2, World, default,
    },
    render::{
        Render, RenderStartup, RenderSystems,
        render_resource::{
            AddressMode, BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBindingType,
            BufferDescriptor, BufferSize, BufferUsages, CachedRenderPipelineId, ColorTargetState,
            ColorWrites, Extent3d, FilterMode, LoadOp, Operations, PipelineCache,
            RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, Sampler,
            SamplerBindingType, SamplerDescriptor, ShaderStages, StoreOp, Texture,
            TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
            TextureView, TextureViewDimension, TextureViewId,
        },
        renderer::{RenderContext, RenderDevice, RenderQueue},
        view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
    },
};
use mod_render::shader::{FRAGMENT_ENTRY, FRAME_UNIFORM_BYTES, VERTEX_ENTRY};
use render_scene::{ModRenderScene, SampleCountPreflight};
use std::{collections::HashMap, sync::Mutex};
use {crate::scene_sampling::ResolvedDepth, render_scene::RuntimeStage};

#[derive(Debug, Clone, Hash, Eq, PartialEq, SystemSet)]
pub struct ModPassLabel;

/// Mirrors `ModFrame` in the sandbox prelude.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct FrameUniform {
    pub(crate) clip_from_world: [[f32; 4]; 4],
    pub(crate) world_from_clip: [[f32; 4]; 4],
    pub(crate) eye: [f32; 4],
    pub(crate) resolution: [f32; 4],
    pub(crate) time: [f32; 4],
    pub(crate) params: [f32; mod_api::MAX_PASS_PARAMS],
}

#[derive(Resource)]
pub(crate) struct PassGpu {
    /// The scene alternates between two main textures, so each pass reuses two bind groups.
    bind_groups: Mutex<HashMap<BindGroupKey, MaskedBinding>>,
    /// Indexed by whether the pass reads depth.
    layouts: HashMap<(bool, usize), BindGroupLayoutDescriptor>,
    sampler: Sampler,
    _dummy_depth: Texture,
    dummy_depth_view: TextureView,
    /// Owned rather than in Bevy's append-only cache, so dropping an entry frees it.
    pub(crate) pipelines: HashMap<(u64, TextureFormat), PipelineState>,
    uniforms: HashMap<(Entity, u64), mod_render::GpuAllocation<Buffer>>,
    resolve: Option<CachedRenderPipelineId>,
    resolve_pending: bool,
    resolved_depth: HashMap<Entity, ResolvedDepth>,
}

struct MaskedBinding {
    binding: BindGroup,
    _masks: Vec<mod_render::GpuAllocation<()>>,
}

pub(crate) enum PipelineState {
    Creating(Task<Option<RenderPipeline>>),
    Ready(RenderPipeline),
    Failed,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct BindGroupKey {
    view: Entity,
    revision: u64,
    source: TextureViewId,
    depth: Option<TextureViewId>,
    masks: Vec<TextureViewId>,
}

impl crate::pipeline_warmup::PrewarmPipelines for PassGpu {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), bevy::prelude::BevyError> {
        if view.msaa != Msaa::Off {
            ids.push(self.ensure_resolve(cache));
        }
        Ok(())
    }
}

impl crate::pipeline_warmup::PendingPipelines for PassGpu {
    fn pending(&self) -> bool {
        self.resolve_pending
            || self
                .pipelines
                .values()
                .any(|state| matches!(state, PipelineState::Creating(_)))
    }
}

impl PassGpu {
    /// Early depth passes and world warmup share one multisample resolver.
    fn ensure_resolve(&mut self, cache: &PipelineCache) -> CachedRenderPipelineId {
        *self
            .resolve
            .get_or_insert_with(|| crate::scene_sampling::queue_resolve(cache, true))
    }

    /// No work remains to retire after the last pass leaves.
    fn at_rest(&self) -> bool {
        self.pipelines.is_empty()
            && self.uniforms.is_empty()
            && !self.resolve_pending
            && self.resolved_depth.is_empty()
            && self
                .bind_groups
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
    }

    /// Drops pipelines whose pass revision is no longer in the scene.
    pub(crate) fn retain_pipelines(&mut self, scene: &ModRenderScene) {
        let current = |revision: u64| scene.passes.iter().any(|p| p.revision == revision);
        self.pipelines.retain(|(revision, _), _| current(*revision));
    }

    /// Starts compiling `pass` for `format` once, and adopts finished compiles.
    pub(crate) fn ensure_pipeline(
        &mut self,
        device: &RenderDevice,
        cache: &PipelineCache,
        pass: &mod_render::Pass,
        format: TextureFormat,
    ) {
        let state = self
            .pipelines
            .entry((pass.revision, format))
            .or_insert_with(|| {
                let layout =
                    cache.get_bind_group_layout(&self.layouts[&(pass.depth, pass.masks.len())]);
                compile(device.clone(), layout, pass.shader.clone(), format)
            });
        if let PipelineState::Creating(task) = state
            && let Some(result) = bevy::tasks::futures::check_ready(task)
        {
            *state = result.map_or(PipelineState::Failed, PipelineState::Ready);
        }
    }

    pub(crate) fn pipeline(&self, revision: u64, format: TextureFormat) -> Option<&RenderPipeline> {
        match self.pipelines.get(&(revision, format)) {
            Some(PipelineState::Ready(pipeline)) => Some(pipeline),
            _ => None,
        }
    }
}

/// A pass owns its compile so removal can reclaim even a pending variant.
fn compile(
    device: RenderDevice,
    layout: BindGroupLayout,
    shader: std::sync::Arc<str>,
    format: TextureFormat,
) -> PipelineState {
    PipelineState::Creating(crate::pipeline_warmup::compile_on_worker(move || {
        create_pipeline(&device, &layout, &shader, format)
    }))
}

/// Builds a checked pipeline; validation errors are logged rather than reaching the device.
pub(crate) fn create_pipeline(
    device: &RenderDevice,
    layout: &BindGroupLayout,
    shader: &str,
    format: TextureFormat,
) -> Option<RenderPipeline> {
    crate::gpu_allocation::fallible(device, "mod post pass", 0, || {
        let module = device.create_and_validate_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mod post pass"),
            source: wgpu::ShaderSource::Wgsl(shader.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mod post pass"),
            bind_group_layouts: &[Some(layout)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mod post pass"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(VERTEX_ENTRY),
                compilation_options: default(),
                buffers: &[],
            },
            primitive: default(),
            depth_stencil: None,
            multisample: default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(FRAGMENT_ENTRY),
                compilation_options: default(),
                targets: &[Some(color_target(format))],
            }),
            multiview_mask: None,
            cache: None,
        })
    })
}

/// Each pass replaces the scene colour outright.
pub(crate) fn color_target(format: TextureFormat) -> ColorTargetState {
    ColorTargetState {
        format,
        blend: None,
        write_mask: ColorWrites::ALL,
    }
}

/// Describes the unmasked post-pass layout for shader and raster fixtures.
#[cfg(test)]
pub(crate) fn layout(depth: bool) -> BindGroupLayoutDescriptor {
    masked_layout(depth, 0)
}

/// Describes only the mask slots declared and validated for this pass's owner.
pub(crate) fn masked_layout(depth: bool, masks: usize) -> BindGroupLayoutDescriptor {
    let mut entries = vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(FRAME_UNIFORM_BYTES as u64),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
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
    ];
    if depth {
        entries.push(BindGroupLayoutEntry {
            binding: 3,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
    }
    for index in 0..masks {
        entries.push(BindGroupLayoutEntry {
            binding: 4 + index as u32,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
    }
    BindGroupLayoutDescriptor::new(
        if depth {
            "mod pass layout with depth"
        } else {
            "mod pass layout"
        },
        &entries,
    )
}

pub(super) fn install(render_app: &mut SubApp) {
    render_app.add_systems(RenderStartup, init_gpu).add_systems(
        Render,
        prepare
            .in_set(RenderSystems::PrepareResources)
            .after(bevy::render::view::prepare_view_targets)
            .after(bevy::core_pipeline::core_3d::prepare_core_3d_depth_textures)
            .run_if(has_pass_work),
    );
    install_graph(render_app.world_mut());
}

pub(crate) fn init_gpu(
    mut commands: Commands,
    device: Res<RenderDevice>,
    mut cache: ResMut<PipelineCache>,
) {
    crate::scene_sampling::install_resolve_shader(&mut cache);
    let dummy_depth = device.create_texture(&TextureDescriptor {
        label: Some("mod pass absent depth"),
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Depth32Float,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    commands.insert_resource(PassGpu {
        layouts: [false, true]
            .into_iter()
            .flat_map(|depth| {
                (0..=mod_api::drawing::MAX_MASKS)
                    .map(move |count| ((depth, count), masked_layout(depth, count)))
            })
            .collect(),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("mod pass scene sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        dummy_depth_view: dummy_depth.create_view(&default()),
        _dummy_depth: dummy_depth,
        pipelines: HashMap::new(),
        uniforms: HashMap::new(),
        resolve: None,
        resolve_pending: false,
        resolved_depth: HashMap::new(),
        bind_groups: Mutex::new(HashMap::new()),
    });
}

/// Packs one pass's view and parameters into the prelude's uniform layout.
pub(crate) fn frame_uniform(
    view: &ExtractedView,
    seconds: f32,
    delta: f32,
    slot: usize,
    params: [f32; mod_api::MAX_PASS_PARAMS],
) -> FrameUniform {
    let clip_from_world = view
        .clip_from_world
        .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
    let size = view.viewport.zw().max(UVec2::ONE).as_vec2();
    FrameUniform {
        clip_from_world: clip_from_world.to_cols_array_2d(),
        world_from_clip: clip_from_world.inverse().to_cols_array_2d(),
        eye: view.world_from_view.translation().extend(1.0).to_array(),
        resolution: [size.x, size.y, 1.0 / size.x, 1.0 / size.y],
        time: [seconds, delta, slot as f32, 0.0],
        params,
    }
}

/// Whether pass preparation has anything to do: passes in the scene, or state of removed passes
/// to retire. Otherwise it compiles nothing, writes no uniform and releases nothing.
fn has_pass_work(scene: Option<Res<ModRenderScene>>, gpu: Option<Res<PassGpu>>) -> bool {
    let (Some(scene), Some(gpu)) = (scene, gpu) else {
        return false;
    };
    !scene.passes.is_empty() || !gpu.at_rest()
}

/// Whether the pass node has a pass to draw; without one it returns before recording anything.
fn has_passes(scene: Option<Res<ModRenderScene>>) -> bool {
    scene.is_some_and(|scene| !scene.passes.is_empty())
}

fn prepare(
    scene: Option<Res<ModRenderScene>>,
    (time, preflight): (Res<Time>, Res<SampleCountPreflight>),
    (device, queue, cache): (Res<RenderDevice>, Res<RenderQueue>, Res<PipelineCache>),
    gpu: Option<ResMut<PassGpu>>,
    masks: Option<Res<crate::actor_render::masks::MaskGpu>>,
    views: Query<(
        Entity,
        &ExtractedView,
        &ViewTarget,
        Option<&ViewDepthStencilTexture>,
    )>,
    mut failed: Local<crate::gpu_allocation::FailedRequests<TextureViewId>>,
) {
    let (Some(scene), Some(mut gpu)) = (scene, gpu) else {
        return;
    };
    failed.retain(|view| views.contains(view));
    let gpu = &mut *gpu;
    let current = |revision: u64| scene.passes.iter().any(|p| p.revision == revision);
    gpu.retain_pipelines(&scene);
    let depth_stage = scene
        .passes
        .iter()
        .position(|pass| pass.enabled && pass.depth)
        .map(|slot| RuntimeStage::GPU_MOD_PASSES[slot.min(RuntimeStage::GPU_MOD_PASSES.len() - 1)]);
    gpu.resolved_depth.retain(|entity, _| {
        depth_stage.is_some()
            && views
                .get(*entity)
                .is_ok_and(|(_, _, _, depth)| depth.is_some_and(multisample_depth))
    });
    // The requested sample count may need the resolver before any view uses MSAA.
    let mut needs_resolve = preflight
        .requested()
        .is_some_and(|request| request.samples != Msaa::Off);
    if let Some(stage) = depth_stage {
        for (entity, _, _, depth) in &views {
            let Some(depth) = depth.filter(|depth| multisample_depth(depth)) else {
                continue;
            };
            needs_resolve = true;
            if gpu
                .resolved_depth
                .get(&entity)
                .is_none_or(|resolved| !resolved.matches(depth))
            {
                let Some(pipeline) = cache.get_render_pipeline(gpu.ensure_resolve(&cache)) else {
                    gpu.resolved_depth.remove(&entity);
                    continue;
                };
                let source = crate::scene_sampling::view_depth(depth).id();
                match failed.attempt(entity, source, || {
                    ResolvedDepth::with_pipeline(&device, depth, stage, pipeline)
                }) {
                    Some(resolved) => gpu.resolved_depth.insert(entity, resolved),
                    None => gpu.resolved_depth.remove(&entity),
                };
            } else if let Some(resolved) = gpu.resolved_depth.get_mut(&entity) {
                resolved.set_stage(stage);
            }
        }
    }
    gpu.resolve_pending = depth_stage.is_some()
        && needs_resolve
        && crate::pipeline_warmup::cache_pending(&cache, gpu.ensure_resolve(&cache));
    let retired: Vec<_> = gpu
        .uniforms
        .extract_if(|(view, revision), _| !(views.contains(*view) && current(*revision)))
        .map(|(_, uniform)| uniform)
        .collect();
    if !retired.is_empty() {
        crate::device_poll::on_frame_complete(&queue, move || drop(retired));
    }
    let resolved_depth = &gpu.resolved_depth;
    let dummy_depth = gpu.dummy_depth_view.id();
    gpu.bind_groups
        .get_mut()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|key, _| {
            current(key.revision)
                && key.masks.iter().all(|id| {
                    masks.as_ref().is_some_and(|masks| {
                        masks
                            .targets
                            .iter()
                            .any(|((view, _), target)| *view == key.view && target.view.id() == *id)
                    })
                })
                && views.get(key.view).is_ok_and(|(_, _, target, depth)| {
                    let current_depth = resolved_depth
                        .get(&key.view)
                        .map(|depth| depth.view.id())
                        .or_else(|| {
                            depth
                                .filter(|depth| {
                                    depth.texture().sample_count() == 1
                                        && depth
                                            .texture()
                                            .usage()
                                            .contains(TextureUsages::TEXTURE_BINDING)
                                })
                                .map(|depth| crate::scene_sampling::view_depth(depth).id())
                        })
                        .unwrap_or(dummy_depth);
                    (key.source == target.main_texture_view().id()
                        || key.source == target.main_texture_other_view().id())
                        && key.depth.is_none_or(|depth| depth == current_depth)
                })
        });
    for (entity, view, target, _) in &views {
        let format = target.main_texture_format();
        // Disabled passes compile too, so enabling one never compiles on first sight.
        for pass in &scene.passes {
            gpu.ensure_pipeline(&device, &cache, pass, format);
        }
        for (slot, pass) in scene.passes.iter().enumerate() {
            if !pass.enabled {
                continue;
            }
            let uniform = frame_uniform(
                view,
                time.elapsed_secs_wrapped(),
                time.delta_secs(),
                slot,
                pass.params,
            );
            let key = (entity, pass.revision);
            if let std::collections::hash_map::Entry::Vacant(entry) = gpu.uniforms.entry(key) {
                let Some(buffer) = mod_render::GpuAllocation::new(
                    mod_render::GpuReservation::ledger_for_pass(
                        &scene.gpu_reservations,
                        pass.revision,
                    ),
                    FRAME_UNIFORM_BYTES as u64,
                    || {
                        crate::gpu_allocation::buffer(
                            &device,
                            &BufferDescriptor {
                                label: Some("mod pass frame"),
                                size: FRAME_UNIFORM_BYTES as u64,
                                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                                mapped_at_creation: false,
                            },
                        )
                    },
                ) else {
                    continue;
                };
                entry.insert(buffer);
            }
            let buffer = &gpu.uniforms[&key];
            queue.profiled_write_buffer(buffer, 0, bytemuck::bytes_of(&uniform));
        }
    }
}

/// Multisampled depth is sampled into a separate target before a mod consumes it.
fn multisample_depth(depth: &ViewDepthStencilTexture) -> bool {
    depth.texture().sample_count() > 1
        && depth
            .texture()
            .usage()
            .contains(TextureUsages::TEXTURE_BINDING)
}

pub(crate) fn install_graph(world: &mut World) {
    if world.contains_resource::<ModPassInstalled>() {
        return;
    }
    let installed = world
        .try_schedule_scope(Core3d, |_, schedule| {
            schedule.add_systems(
                crate::gpu_timing::profiled(mod_passes, None, "ModPassLabel")
                    .run_if(has_passes)
                    .in_set(ModPassLabel)
                    .after(Core3dSystems::PostProcess)
                    .before(crate::ui_render::UiOverlayLabel),
            );
        })
        .is_ok();
    if installed {
        world.insert_resource(ModPassInstalled);
    }
}

#[derive(Resource)]
struct ModPassInstalled;

type ModQuery = (
    &'static ViewTarget,
    Option<&'static ViewDepthStencilTexture>,
);

/// Applies enabled mod passes in their authored order before the HUD.
pub(crate) fn mod_passes(
    world: &World,
    query: bevy::render::renderer::ViewQuery<ModQuery>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    let view_entity = query.entity();
    let (target, depth) = query.into_inner();
    let context = &mut context;
    let (Some(scene), Some(gpu), Some(cache)) = (
        world.get_resource::<ModRenderScene>(),
        world.get_resource::<PassGpu>(),
        world.get_resource::<PipelineCache>(),
    ) else {
        return Ok(());
    };
    if scene.passes.is_empty()
        || world
            .get_resource::<render_scene::PanoramaScene>()
            .is_some_and(|panorama| !panorama.game_visible())
    {
        return Ok(());
    }
    let view = view_entity;
    let format = target.main_texture_format();
    let resolved = gpu.resolved_depth.get(&view);
    if let Some(resolved) = resolved {
        resolved.draw(context, world, None);
    }
    let depth_view = resolved
        .map(|resolved| &resolved.view)
        .or_else(|| {
            depth
                .filter(|depth| {
                    depth
                        .texture()
                        .usage()
                        .contains(TextureUsages::TEXTURE_BINDING)
                        && depth.texture().sample_count() == 1
                })
                .map(crate::scene_sampling::view_depth)
        })
        .unwrap_or(&gpu.dummy_depth_view);
    for (slot, pass) in scene.passes.iter().enumerate() {
        let (true, Some(pipeline), Some(uniform)) = (
            pass.enabled
                && !(pass.depth && resolved.is_none() && depth.is_some_and(multisample_depth)),
            gpu.pipeline(pass.revision, format),
            gpu.uniforms.get(&(view, pass.revision)),
        ) else {
            continue;
        };
        let mask_views: Option<Vec<_>> = pass
            .masks
            .iter()
            .map(|handle| {
                world
                    .get_resource::<crate::actor_render::masks::MaskGpu>()?
                    .sample(view, *handle)
            })
            .collect();
        let Some(mask_views) = mask_views else {
            continue;
        };
        crate::scene_target::ensure_resolved(world, view, context);
        let stage = RuntimeStage::GPU_MOD_PASSES[slot.min(RuntimeStage::GPU_MOD_PASSES.len() - 1)];
        crate::gpu_timing::timed(world, context, stage, |context| {
            let post = target.post_process_write();
            let key = BindGroupKey {
                view,
                revision: pass.revision,
                source: post.source.id(),
                depth: pass.depth.then(|| depth_view.id()),
                masks: mask_views.iter().map(|view| view.id()).collect(),
            };
            let mut bind_groups = gpu
                .bind_groups
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let bind_group =
                bind_groups.entry(key).or_insert_with(|| {
                    let colour = [
                        BindGroupEntry {
                            binding: 0,
                            resource: uniform.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::TextureView(post.source),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: BindingResource::Sampler(&gpu.sampler),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: BindingResource::TextureView(depth_view),
                        },
                    ];
                    let mut entries = colour[..if pass.depth { 4 } else { 3 }].to_vec();
                    entries.extend(mask_views.iter().enumerate().map(|(index, view)| {
                        BindGroupEntry {
                            binding: 4 + index as u32,
                            resource: BindingResource::TextureView(view),
                        }
                    }));
                    let binding = context.render_device().create_bind_group(
                        "mod pass",
                        &cache.get_bind_group_layout(&gpu.layouts[&(pass.depth, pass.masks.len())]),
                        &entries,
                    );
                    let masks = pass
                        .masks
                        .iter()
                        .filter_map(|handle| {
                            world
                                .get_resource::<crate::actor_render::masks::MaskGpu>()?
                                .targets
                                .get(&(view, *handle))
                                .map(|target| target.allocation())
                        })
                        .collect();
                    MaskedBinding {
                        binding,
                        _masks: masks,
                    }
                });
            let bind_group = bind_group.binding.clone();
            drop(bind_groups);
            let attachments = [Some(RenderPassColorAttachment {
                view: post.destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(default()),
                    store: StoreOp::Store,
                },
            })];
            let mut render_pass = context.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("mod post pass"),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: crate::gpu_timing::render_pass_timestamps(world, stage),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            render_pass.set_render_pipeline(pipeline);
            render_pass.set_bind_group(0, &bind_group, &[]);
            render_pass.draw(0..3, 0..1);
        });
    }
    Ok(())
}

#[cfg(test)]
mod rest_tests {
    use super::*;
    use crate::pipeline_warmup::PendingPipelines as _;
    use bevy::ecs::system::RunSystemOnce;

    /// A single pass with the requested depth binding.
    fn grade(depth: bool) -> mod_render::Pass {
        let source = "fn effect(uv: vec2<f32>) -> vec3<f32> { return scene(uv); }";
        mod_render::Pass {
            name: "grade".into(),
            order: 0,
            depth,
            masks: Vec::new(),
            source: source.into(),
            shader: mod_render::shader::compose(source, depth).unwrap().into(),
            revision: 1,
            enabled: true,
            params: [0.0; 16],
        }
    }

    #[test]
    fn requested_msaa_waits_for_the_depth_resolver_before_the_view_switches() {
        let (mut app, _) = crate::queue_review_support::app();
        let world = app.world_mut();
        let device = world.resource::<RenderDevice>().clone();
        world.insert_resource(PipelineCache::new(device, true));
        world.init_resource::<Time>();
        world.init_resource::<SampleCountPreflight>();
        world.init_resource::<ModRenderScene>();
        world
            .resource_mut::<ModRenderScene>()
            .passes
            .push(grade(true));
        world.run_system_once(init_gpu).unwrap();
        world.run_system_once(prepare).unwrap();
        world.resource_mut::<PipelineCache>().process_queue();
        assert!(!world.resource::<PassGpu>().pending());

        world.resource_mut::<SampleCountPreflight>().request(Some(
            render_scene::SampleCountRequest {
                samples: Msaa::Sample4,
                hdr: false,
            },
        ));
        world.run_system_once(prepare).unwrap();
        assert!(world.resource::<PassGpu>().pending());
        world.resource_mut::<PipelineCache>().process_queue();
        world.run_system_once(prepare).unwrap();
        assert!(!world.resource::<PassGpu>().pending());
    }

    /// Pass preparation idles once a removed pass's pipeline is released.
    #[test]
    fn pass_preparation_idles_once_removed_pipelines_are_released() {
        let (mut app, _) = crate::queue_review_support::app();
        app.init_resource::<Time>()
            .init_resource::<SampleCountPreflight>();
        app.world_mut().run_system_once(init_gpu).unwrap();
        app.insert_resource(ModRenderScene::default());
        let has_work =
            |app: &mut bevy::app::App| app.world_mut().run_system_once(has_pass_work).unwrap();
        assert!(!has_work(&mut app));
        bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        let pass = grade(false);
        app.world_mut()
            .resource_scope(|world, mut gpu: bevy::prelude::Mut<PassGpu>| {
                let device = world.resource::<RenderDevice>().clone();
                let cache = world.resource::<PipelineCache>();
                gpu.ensure_pipeline(&device, cache, &pass, render_scene::SCENE_COLOR_FORMAT);
            });
        assert!(
            has_work(&mut app),
            "the removed pass's pipeline is still held"
        );
        assert!(!app.world_mut().run_system_once(has_passes).unwrap());
        app.world_mut().run_system_once(prepare).unwrap();
        assert!(app.world().resource::<PassGpu>().pipelines.is_empty());
        assert!(!has_work(&mut app));
    }
}
