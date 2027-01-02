//! Native-resolution UI composition after the reduced world has finished rendering.

use super::upscale::{
    FsrConstants, RCAS_SHARPNESS_STOPS, UpscalePass, UpscalePipeline, UpscalePipelines,
};
use crate::{
    gpu_allocation::{self, FailedRequests},
    render_scale::{RenderScaleOutput, RenderScaleReserve, RenderScaleUpscaling},
};
use bevy::{
    core_pipeline::blit::{BlitPipeline, BlitPipelineKey, DisplayTargetUniform},
    prelude::*,
    render::{
        extract_component::{ComponentUniforms, DynamicUniformIndex},
        render_resource::*,
        renderer::{RenderAdapter, RenderContext, RenderDevice},
        view::{PostProcessWrite, ViewDisplayTarget, ViewTarget},
    },
    window::SurfaceColorSpace,
};
use render_api::UpscalingMode;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// Exposes the stored RGB bytes for blending without the sRGB attachment conversion.
pub(super) fn encoded_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&TextureViewDescriptor {
        format: Some(texture.format().remove_srgb_suffix()),
        usage: Some(TextureUsages::RENDER_ATTACHMENT),
        ..default()
    })
}

/// An output-sized scene pair used only by screen-space UI on a reduced world view.
#[derive(Component)]
pub(crate) struct NativeUiTarget {
    device: wgpu::Device,
    textures: [Texture; 2],
    views: [TextureView; 2],
    has_encoded_view: bool,
    current: AtomicUsize,
    ready: AtomicBool,
    available: AtomicBool,
    presented: AtomicBool,
    output_format: TextureFormat,
    display_color_space: SurfaceColorSpace,
    display_binding: Mutex<Option<(BufferId, BindGroup)>>,
    sampler: Sampler,
    seed_pipelines: UpscalePipelines,
    present_pipeline: CachedRenderPipelineId,
    /// Upscale inputs by source view; only the second native view is bound for sharpening.
    seed_bindings: Mutex<Vec<(TextureViewId, BindGroup)>>,
    present_bindings: [BindGroup; 2],
}

impl NativeUiTarget {
    /// Allocates an independent scene pair, retaining the actual output's format for presentation.
    fn new(
        device: &RenderDevice,
        adapter: Option<&RenderAdapter>,
        extent: [u32; 2],
        formats: (&ViewTarget, TextureFormat, SurfaceColorSpace),
        pipelines: (UpscalePipelines, CachedRenderPipelineId),
        blit: &BlitPipeline,
        cache: &PipelineCache,
    ) -> Option<Self> {
        let (target, output_format, display_color_space) = formats;
        let scene_format = target.main_texture_format();
        let encoded = (scene_format.has_srgb_suffix()
            && crate::scene_target::SceneTarget::main_supports_encoded_view(
                target.main_texture(),
                adapter,
            ))
        .then(|| scene_format.remove_srgb_suffix());
        let bytes = u64::from(extent[0])
            * u64::from(extent[1])
            * u64::from(scene_format.block_copy_size(None)?);
        let allocate = || {
            gpu_allocation::checked(device, "native-resolution UI scene", bytes, || {
                device.create_texture(&TextureDescriptor {
                    label: Some("native-resolution UI scene"),
                    size: Extent3d {
                        width: extent[0],
                        height: extent[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: scene_format,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    texture_binding_view_dimension: None,
                    view_formats: encoded.as_slice(),
                })
            })
        };
        let textures = [allocate()?, allocate()?];
        let views = textures
            .each_ref()
            .map(|texture| texture.create_view(&default()));
        let present_bindings = views
            .each_ref()
            .map(|view| blit.create_bind_group(device, view, cache));
        Some(Self {
            device: device.wgpu_device().clone(),
            textures,
            views,
            has_encoded_view: encoded.is_some(),
            current: AtomicUsize::new(0),
            ready: AtomicBool::new(false),
            available: AtomicBool::new(false),
            presented: AtomicBool::new(false),
            output_format,
            display_color_space,
            display_binding: Mutex::default(),
            sampler: device.create_sampler(&SamplerDescriptor {
                label: Some("bilinear world upscale"),
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..default()
            }),
            seed_pipelines: pipelines.0,
            present_pipeline: pipelines.1,
            seed_bindings: Mutex::new(Vec::with_capacity(3)),
            present_bindings,
        })
    }

    /// Keeps only this frame's native scene and presentation observations. A target that is only
    /// `reserved` stays unavailable.
    fn begin_frame(&self, cache: &PipelineCache, mode: UpscalingMode, reserved: bool) {
        self.available.store(
            !reserved
                && self.seed_pipelines.ready_stages(cache, mode).is_some()
                && cache.get_render_pipeline(self.present_pipeline).is_some(),
            Ordering::Relaxed,
        );
        self.current.store(0, Ordering::Relaxed);
        self.ready.store(false, Ordering::Relaxed);
        self.presented.store(false, Ordering::Relaxed);
    }

    /// Keeps preparation and drawing on the same target while pipelines compile.
    pub(super) fn is_available(&self) -> bool {
        self.available.load(Ordering::Relaxed)
    }

    /// The native output dimensions, independent of the world texture's resolution.
    pub(crate) fn extent(&self) -> [u32; 2] {
        [self.textures[0].width(), self.textures[0].height()]
    }

    /// Whether this frame's world was upscaled for the native HUD.
    pub(crate) fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Relaxed)
    }

    /// Whether the completed native UI scene has been encoded into the real output this frame.
    pub(crate) fn was_presented(&self) -> bool {
        self.presented.load(Ordering::Relaxed)
    }

    /// Records an externally encoded final UI composite only after its scene was seeded.
    pub(crate) fn mark_presented(&self) {
        if self.is_ready() {
            self.presented.store(true, Ordering::Relaxed);
        }
    }

    /// Refuses stale dimensions, output formats, or resources from a replaced render device.
    fn matches(&self, device: &RenderDevice, target: &ViewTarget, extent: [u32; 2]) -> bool {
        &self.device == device.wgpu_device()
            && self.textures[0].format() == target.main_texture_format()
            && self.extent() == extent
            && target.out_texture_view_format() == Some(self.output_format)
    }

    /// Only the last stage may write the window. Sharpening still reads the EASU intermediate.
    pub(crate) fn seed(
        &self,
        world: &World,
        context: &mut RenderContext,
        target: &ViewTarget,
        direct: Option<&TextureView>,
    ) -> bool {
        if !self.matches(context.render_device(), target, self.extent())
            || target
                .out_texture()
                .map(|output| crate::render_bounds::extent(output))
                != Some(self.extent())
        {
            return false;
        }
        if self.is_ready() {
            return true;
        }
        let (Some(cache), Some(upscale)) = (
            world.get_resource::<PipelineCache>(),
            world.get_resource::<UpscalePipeline>(),
        ) else {
            return false;
        };
        let mode = upscaling_mode(world.get_resource());
        let Some(stages) = self.seed_pipelines.ready_stages(cache, mode) else {
            return false;
        };
        let sharpen = stages.contains(&UpscalePass::Rcas);
        let source = target.main_texture_view();
        let live = [
            source.id(),
            target.main_texture_other_view().id(),
            self.views[1].id(),
        ];
        let mut bindings = self
            .seed_bindings
            .lock()
            .expect("native UI seed bindings lock");
        bindings.retain(|(id, _)| live.contains(id));
        let mut binding = |source: &TextureView, input, sharpness: Option<f32>| {
            if let Some((_, binding)) = bindings.iter().find(|(id, _)| *id == source.id()) {
                return binding.clone();
            }
            let binding = upscale.binding(
                context.render_device(),
                cache,
                source,
                &self.sampler,
                FsrConstants::new(
                    input,
                    self.extent(),
                    sharpness,
                    target.main_texture_format() == render_scene::SCENE_HDR_FORMAT,
                ),
            );
            bindings.push((source.id(), binding.clone()));
            binding
        };
        let source_binding = binding(
            source,
            crate::render_bounds::extent(target.main_texture_view()),
            None,
        );
        let rcas_binding =
            sharpen.then(|| binding(&self.views[1], self.extent(), Some(RCAS_SHARPNESS_STOPS)));
        drop(bindings);
        self.current.store(0, Ordering::Relaxed);
        let destination = direct.unwrap_or(&self.views[0]);
        let first = stages[0];
        encode_blit(
            world,
            context,
            if sharpen { &self.views[1] } else { destination },
            self.seed_pipelines.get(cache, first).unwrap(),
            &source_binding,
            None,
            first.label(),
        );
        if let Some(rcas_binding) = rcas_binding {
            let rcas = UpscalePass::Rcas;
            encode_blit(
                world,
                context,
                destination,
                self.seed_pipelines.get(cache, rcas).unwrap(),
                &rcas_binding,
                None,
                rcas.label(),
            );
        }
        self.ready.store(true, Ordering::Relaxed);
        true
    }

    /// Reuse Bevy's gamut and paper-white buffer, including this frame's dynamic offset.
    fn hdr_binding(&self, world: &World, entity: Entity) -> Option<(BindGroup, u32)> {
        let uniforms = world.get_resource::<ComponentUniforms<DisplayTargetUniform>>()?;
        let index = world
            .get::<DynamicUniformIndex<DisplayTargetUniform>>(entity)?
            .index();
        let id = uniforms.buffer()?.id();
        let mut cached = self
            .display_binding
            .lock()
            .expect("native UI display binding");
        if let Some((previous, binding)) = &*cached
            && *previous == id
        {
            return Some((binding.clone(), index));
        }
        let layout = &world.get_resource::<BlitPipeline>()?.display_target_layout;
        let binding = world.resource::<RenderDevice>().create_bind_group(
            "native UI display",
            &world
                .resource::<PipelineCache>()
                .get_bind_group_layout(layout),
            &BindGroupEntries::single(uniforms.binding()?),
        );
        *cached = Some((id, binding.clone()));
        Some((binding, index))
    }

    /// Presents even when no final alpha layer exists, including empty and invert-only HUDs.
    pub(crate) fn present(
        &self,
        world: &World,
        context: &mut RenderContext,
        entity: Entity,
        target: &ViewTarget,
    ) -> bool {
        if !self.is_ready()
            || !self.matches(context.render_device(), target, self.extent())
            || target
                .out_texture()
                .map(|output| crate::render_bounds::extent(output))
                != Some(self.extent())
        {
            return false;
        }
        let Some(pipeline) = world
            .get_resource::<PipelineCache>()
            .and_then(|cache| cache.get_render_pipeline(self.present_pipeline))
        else {
            return false;
        };
        let display = if self.display_color_space.is_hdr() {
            let Some(binding) = self.hdr_binding(world, entity) else {
                return false;
            };
            Some(binding)
        } else {
            None
        };
        // Obtaining the attachment also records usage for Bevy's surface presentation gate.
        let Some(output) = target.out_texture_color_attachment(None) else {
            return false;
        };
        let index = self.current.load(Ordering::Relaxed);
        encode_blit(
            world,
            context,
            output.view,
            pipeline,
            &self.present_bindings[index],
            display.as_ref(),
            "native UI output",
        );
        self.mark_presented();
        true
    }

    /// Changes the live native scene only when the caller will write the entire destination.
    fn post_process_write(&self) -> PostProcessWrite<'_> {
        let source = self.current.fetch_xor(1, Ordering::Relaxed);
        let destination = source ^ 1;
        PostProcessWrite {
            source: &self.views[source],
            source_texture: &self.textures[source],
            destination: &self.views[destination],
            destination_texture: &self.textures[destination],
        }
    }
}

/// The requested filter, or the default before the host publishes one.
fn upscaling_mode(upscaling: Option<&RenderScaleUpscaling>) -> UpscalingMode {
    upscaling.map_or(UpscalingMode::DEFAULT, |upscaling| upscaling.0)
}

/// Encodes a full-coverage blit without sampling the output attachment itself.
fn encode_blit(
    world: &World,
    context: &mut RenderContext,
    destination: &wgpu::TextureView,
    pipeline: &RenderPipeline,
    binding: &BindGroup,
    display: Option<&(BindGroup, u32)>,
    label: &'static str,
) {
    let attachments = [Some(RenderPassColorAttachment {
        view: destination,
        depth_slice: None,
        resolve_target: None,
        ops: Operations {
            load: super::composite::composite_load(LoadOp::Clear(default()), None),
            store: StoreOp::Store,
        },
    })];
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some(label),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: crate::gpu_timing::render_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuBlit,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, binding, &[]);
    if let Some((group, offset)) = display {
        pass.set_bind_group(1, group, &[*offset]);
    }
    pass.draw(0..3, 0..1);
}

/// Includes device, extent and both formats so changed allocation requests retry immediately.
type NativeUiRequest = (wgpu::Device, [u32; 2], TextureFormat, TextureFormat);

type NativeUiView = (
    Entity,
    &'static ViewTarget,
    Option<&'static RenderScaleOutput>,
    Option<&'static RenderScaleReserve>,
    Option<&'static ViewDisplayTarget>,
    Option<&'static mut NativeUiTarget>,
);

/// Allocates only for an admitted scaled or reserved view whose real output still matches its
/// marker.
#[allow(clippy::too_many_arguments)] // View admission and the two pipeline owners share one allocation boundary.
pub(crate) fn prepare_native_ui_targets(
    mut commands: Commands,
    device: Res<RenderDevice>,
    adapter: Option<Res<RenderAdapter>>,
    cache: Res<PipelineCache>,
    blit: Option<Res<BlitPipeline>>,
    mut pipelines: Option<ResMut<SpecializedRenderPipelines<BlitPipeline>>>,
    mut upscale: Option<ResMut<UpscalePipeline>>,
    mut failed: Local<FailedRequests<NativeUiRequest>>,
    upscaling: Option<Res<RenderScaleUpscaling>>,
    mut views: Query<NativeUiView>,
    removed: Query<Entity, (With<NativeUiTarget>, Without<ViewTarget>)>,
) {
    let mode = upscaling_mode(upscaling.as_deref());
    failed.retain(|entity| {
        views
            .get(entity)
            .is_ok_and(|(_, _, scaled, reserve, ..)| scaled.is_some() || reserve.is_some())
    });
    for entity in &removed {
        commands.entity(entity).remove::<NativeUiTarget>();
    }
    for (entity, target, scaled, reserve, display, previous) in &mut views {
        let reserved = scaled.is_none();
        let extent = scaled
            .map(|output| output.0)
            .or(reserve.map(|reserve| reserve.0))
            .map(|output| output.to_array());
        let admitted = extent.filter(|extent| {
            !extent.contains(&0)
                && extent
                    .iter()
                    .all(|&value| value <= device.limits().max_texture_dimension_2d)
                // The output texture itself may only be acquired after preparation.
                && target.out_texture_size().map(|output| output.to_array()) == Some(*extent)
                && render_scene::SCENE_FORMATS
                .contains(&target.main_texture_format())
        });
        let (Some(extent), Some(output_format)) = (admitted, target.out_texture_view_format())
        else {
            if previous.is_some() {
                commands.entity(entity).remove::<NativeUiTarget>();
            }
            continue;
        };
        let display_color_space = display.copied().unwrap_or_default().color_space;
        let reusable = previous
            .as_ref()
            .is_some_and(|native| native.matches(&device, target, extent));
        if reusable
            && let Some(previous) = previous.as_ref()
            && previous.display_color_space == display_color_space
        {
            previous.begin_frame(&cache, mode, reserved);
            continue;
        }
        // Standalone UI preparation does not need the core pipeline's blit resources.
        let (Some(blit), Some(pipelines), Some(upscale)) = (
            blit.as_deref(),
            pipelines.as_deref_mut(),
            upscale.as_deref_mut(),
        ) else {
            if previous.is_some() {
                commands.entity(entity).remove::<NativeUiTarget>();
            }
            continue;
        };
        let scene_format = target.main_texture_format();
        let present = pipelines.specialize(
            &cache,
            blit,
            BlitPipelineKey {
                target_format: output_format,
                blend_state: None,
                samples: 1,
                source_space: None,
                display_color_space: Some(display_color_space),
            },
        );
        if reusable && let Some(mut native) = previous {
            native.present_pipeline = present;
            native.display_color_space = display_color_space;
            native.begin_frame(&cache, mode, reserved);
            continue;
        }
        let seeds = upscale.stages(&cache, scene_format);
        let request = (
            device.wgpu_device().clone(),
            extent,
            scene_format,
            output_format,
        );
        if let Some(native) = failed.attempt(entity, request, || {
            NativeUiTarget::new(
                &device,
                adapter.as_deref(),
                extent,
                (target, output_format, display_color_space),
                (seeds, present),
                blit,
                &cache,
            )
        }) {
            native.begin_frame(&cache, mode, reserved);
            commands.entity(entity).insert(native);
        } else if previous.is_some() {
            commands.entity(entity).remove::<NativeUiTarget>();
        }
    }
}

/// Selects native screen composition without changing the world view or its depth attachments.
#[derive(Clone, Copy)]
pub(crate) struct UiTarget<'a> {
    output: &'a ViewTarget,
    native: Option<&'a NativeUiTarget>,
}

impl<'a> UiTarget<'a> {
    /// Preparation selects the native extent before the world's pixels are seeded later.
    pub(crate) fn new(output: &'a ViewTarget, native: Option<&'a NativeUiTarget>) -> Self {
        Self {
            output,
            native: native.filter(|native| native.is_available()),
        }
    }

    /// Reports whether screen UI has its own output-sized scene.
    pub(crate) fn is_native(self) -> bool {
        self.native.is_some()
    }
    /// Native textures retain the view formats requested when the pair was allocated.
    pub(super) fn supports_encoded_view(self, world: &World) -> bool {
        self.native.map_or_else(
            || {
                crate::scene_target::SceneTarget::main_supports_encoded_view(
                    self.output.main_texture(),
                    world.get_resource(),
                )
            },
            |native| native.has_encoded_view,
        )
    }
    /// Returns the current scene storage used by UI composition.
    pub(crate) fn main_texture(self) -> &'a Texture {
        self.native.map_or_else(
            || self.output.main_texture(),
            |native| &native.textures[native.current.load(Ordering::Relaxed)],
        )
    }
    #[cfg(test)]
    /// Returns the other scene storage for ping-pong lifetime checks.
    pub(crate) fn main_texture_other(self) -> &'a Texture {
        self.native.map_or_else(
            || self.output.main_texture_other(),
            |native| &native.textures[native.current.load(Ordering::Relaxed) ^ 1],
        )
    }
    /// Returns the current scene view used by UI draws.
    pub(crate) fn main_texture_view(self) -> &'a TextureView {
        self.native.map_or_else(
            || self.output.main_texture_view(),
            |native| &native.views[native.current.load(Ordering::Relaxed)],
        )
    }
    /// Returns the scene view reserved for the next full-coverage composite.
    pub(crate) fn main_texture_other_view(self) -> &'a TextureView {
        self.native.map_or_else(
            || self.output.main_texture_other_view(),
            |native| &native.views[native.current.load(Ordering::Relaxed) ^ 1],
        )
    }
    /// Swaps scene views only for a caller that writes the whole destination.
    pub(crate) fn post_process_write(self) -> PostProcessWrite<'a> {
        self.native.map_or_else(
            || self.output.post_process_write(),
            NativeUiTarget::post_process_write,
        )
    }
    /// The presentation attachment's size, known before its texture is acquired.
    pub(crate) fn out_texture_size(self) -> Option<UVec2> {
        self.output.out_texture_size()
    }
    /// Acquires the final attachment and records its use for presentation.
    pub(crate) fn out_texture_color_attachment(
        self,
        clear: Option<LinearRgba>,
    ) -> Option<RenderPassColorAttachment<'a>> {
        self.output.out_texture_color_attachment(clear)
    }
}

#[cfg(test)]
#[path = "target_tests.rs"]
mod tests;
