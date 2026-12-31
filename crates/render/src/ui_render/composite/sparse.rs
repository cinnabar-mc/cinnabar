//! An acquired sRGB output that can also blend the last HUD layer as encoded bytes.
use super::*;
use bevy::render::render_resource::PrimitiveTopology;
use render_scene::RawHalMiss as Skip;

impl RetainedLayer {
    /// Shares one upload lifetime between the fallback mask and the direct draw's spans.
    pub(super) fn upload_tiles(
        &mut self,
        tiles: &UiTiles,
        uploads: &crate::upload_staging::FrameUploads,
        profile: Option<&super::super::profile::UiProfile>,
    ) {
        let size = self.texture.size();
        let spans = tiles.direct_spans([size.width, size.height]);
        self.sparse_instances = spans.as_ref().map(|runs| runs.len() as u32);
        let bytes = bytemuck::cast_slice(spans.as_deref().unwrap_or_default());
        let bindings = self.bindings.lock().expect("UI composite bindings lock");
        let buffer = bindings.tiles();
        uploads.write_batch(&[
            (buffer, 0, tiles.bytes()),
            (buffer, size_of::<UiTiles>() as u64, bytes),
        ]);
        self.uploaded = *tiles;
        if let Some(profile) = profile {
            profile.record_upload(
                super::super::profile::UploadKind::Viewport,
                (size_of::<UiTiles>() + bytes.len()) as u64,
            );
        }
    }
}

/// Kept only from swap-chain acquisition to the end of this render.
pub(crate) struct DirectOutput {
    pub(crate) linear: TextureView,
    pub(crate) encoded: TextureView,
    hud: Option<TileDraw>,
}

struct TileDraw {
    pipeline: RenderPipeline,
    binding: BindGroup,
    instances: u32,
    spans: Buffer,
}

/// The screen and projected parts of one accepted immutable batch list.
#[derive(Clone, Copy, Default)]
pub(crate) struct BatchUse {
    layer: Option<bool>,
    pub(crate) projected: bool,
    pub(crate) needs_depth: bool,
}

impl BatchUse {
    /// Projected draws without a depth attachment still need unresolved colour.
    pub(super) fn new(batches: &[UiRenderBatch]) -> Self {
        let mut usage = Self {
            layer: screen_layer(batches),
            ..default()
        };
        for batch in batches.iter().filter(|batch| batch.world_projection != 0) {
            usage.projected = true;
            if batch.depth_test != 0 || batch.depth_write != 0 {
                usage.needs_depth = true;
                break;
            }
        }
        usage
    }

    /// Uses the retained plan only while it still describes the GPU's batches.
    pub(crate) fn current(world: &World) -> Self {
        let Some(gpu) = world.get_resource::<UiGpu>() else {
            return default();
        };
        if let Some(store) = world.get_resource::<UiLayerStore>()
            && store.planned.matches(&gpu.batches)
        {
            return store.planned.usage;
        }
        Self::new(&gpu.batches)
    }
}

/// Only leading inverts and one final alpha layer can draw without an intermediate scene.
fn screen_layer(batches: &[UiRenderBatch]) -> Option<bool> {
    let mut layered = false;
    for batch in batches.iter().filter(|batch| batch.world_projection == 0) {
        if super::super::backdrop::is_backdrop(batch)
            || batch.filter_group.is_some()
            || super::super::filter::is_filter_composite(batch)
        {
            return None;
        }
        if batch.blend_mode == UI_BLEND_INVERT {
            if layered {
                return None;
            }
        } else {
            layered = true;
        }
    }
    Some(layered)
}

/// The hardware blend reads and writes premultiplied gamma values through UNORM.
fn tile_pipeline(
    layout: BindGroupLayoutDescriptor,
    format: TextureFormat,
) -> RenderPipelineDescriptor {
    let mut descriptor = composite_pipeline_descriptor(layout);
    descriptor.label = Some("occupied HUD tiles".into());
    descriptor.primitive.topology = PrimitiveTopology::TriangleStrip;
    descriptor.vertex.entry_point = Some("tile_vertex".into());
    descriptor.vertex.buffers = vec![VertexBufferLayout {
        array_stride: size_of::<[u8; 4]>() as u64,
        step_mode: VertexStepMode::Instance,
        attributes: vec![VertexAttribute {
            format: VertexFormat::Uint8x4,
            offset: 0,
            shader_location: 0,
        }],
    }];
    let fragment = descriptor.fragment.as_mut().unwrap();
    fragment.entry_point = Some("tile_fragment".into());
    let target = fragment.targets[0].as_mut().unwrap();
    target.format = format;
    target.blend = Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING);
    descriptor
}

impl DirectOutput {
    /// Admits a direct scene only when the entire remaining HUD can be presented.
    #[cfg(test)]
    pub(crate) fn prepare(
        world: &World,
        entity: Entity,
        output: &TextureView,
        ui: BatchUse,
    ) -> Option<Self> {
        Self::try_prepare(world, entity, output, ui).ok()
    }

    /// Preserve the first missing HUD prerequisite for replay diagnostics.
    pub(crate) fn try_prepare(
        world: &World,
        entity: Entity,
        output: &TextureView,
        ui: BatchUse,
    ) -> Result<Self, Skip> {
        let layer = world
            .get::<UiLayerTexture>(entity)
            .ok_or(Skip::UiLayerUnavailable)?;
        let scaled = world
            .get::<crate::render_scale::RenderScaleOutput>(entity)
            .is_some();
        let native = world
            .get::<NativeUiTarget>(entity)
            .is_some_and(NativeUiTarget::is_available);
        if !layer.direct_output {
            return Err(Skip::UiNotDirect);
        }
        if layer.texture.size() != output.texture().size() {
            return Err(Skip::UiExtent);
        }
        if scaled != native {
            return Err(Skip::UiNativeTarget);
        }
        let instances = if ui.layer.ok_or(Skip::UiScreenOrder)? {
            let retained = world
                .get_resource::<UiLayerStore>()
                .and_then(|store| store.views.get(&entity))
                .and_then(|layers| layers.last())
                .ok_or(Skip::UiRetainedMissing)?;
            if !layer.shares(retained) {
                return Err(Skip::UiRetainedMismatch);
            }
            if !layer
                .texture
                .usage()
                .contains(TextureUsages::TEXTURE_BINDING)
            {
                return Err(Skip::UiTextureUsage);
            }
            retained.sparse_instances.ok_or(Skip::UiSpanExtent)?
        } else {
            UiTiles::EMPTY
                .sparse_spans(crate::render_bounds::extent(output))
                .ok_or(Skip::UiSpanExtent)?;
            0
        };
        let format = output.texture().format().remove_srgb_suffix();
        let hud = if instances == 0 {
            None
        } else {
            let cache = world
                .get_resource::<PipelineCache>()
                .ok_or(Skip::UiCacheMissing)?;
            let composite = world
                .get_resource::<UiCompositePipeline>()
                .ok_or(Skip::UiCompositeMissing)?;
            let layout = &composite.sparse_layout;
            let slot = render_scene::SCENE_FORMATS
                .iter()
                .position(|f| *f == format.add_srgb_suffix())
                .ok_or(Skip::UiFormat)?;
            let id = *composite.sparse[slot]
                .get_or_init(|| cache.queue_render_pipeline(tile_pipeline(layout.clone(), format)));
            let pipeline = cache
                .get_render_pipeline(id)
                .ok_or_else(|| {
                    use bevy::render::render_resource::CachedPipelineState;
                    match cache.get_render_pipeline_state(id) {
                        CachedPipelineState::Err(_) => Skip::UiPipelineFailed,
                        _ => Skip::UiPipelinePending,
                    }
                })?
                .clone();
            let mut bindings = layer.bindings.lock().expect("UI composite bindings lock");
            let binding = bindings.sparse(
                world.resource::<RenderDevice>(),
                &cache.get_bind_group_layout(layout),
                &layer.view,
            );
            Some(TileDraw {
                pipeline,
                binding,
                instances,
                spans: bindings.tiles().clone(),
            })
        };
        Ok(Self {
            linear: output.clone(),
            encoded: output
                .texture()
                .create_view(&TextureViewDescriptor {
                    format: Some(format),
                    usage: Some(TextureUsages::RENDER_ATTACHMENT),
                    ..default()
                })
                .into(),
            hud,
        })
    }

    /// Marks the scene for presentation even when no HUD pass is needed.
    pub(super) fn present(
        &self,
        world: &World,
        context: &mut RenderContext,
        output: &ViewTarget,
        layer: &UiLayerTexture,
    ) {
        let Some(mut attachment) = output.out_texture_color_attachment(None) else {
            return;
        };
        let Some(draw) = self.hud.as_ref().filter(|_| layer.present_deferred()) else {
            return;
        };
        attachment.view = &self.encoded;
        if let Some(profile) = world.get_resource::<super::super::profile::UiProfile>() {
            profile.record_pass(render_scene::RuntimeStage::GpuUiComposite);
            profile.record_draw(render_scene::RuntimeStage::GpuUiComposite, 0);
        }
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("occupied HUD tiles"),
            color_attachments: &[Some(attachment)],
            timestamp_writes: crate::gpu_timing::ui_pass_timestamps(
                world,
                render_scene::RuntimeStage::GpuUiComposite,
            ),
            ..default()
        });
        pass.set_render_pipeline(&draw.pipeline);
        pass.set_bind_group(0, &draw.binding, &[]);
        pass.set_vertex_buffer(0, draw.spans.slice(size_of::<UiTiles>() as u64..));
        pass.draw(0..4, 0..draw.instances);
    }
}

#[cfg(test)]
#[path = "sparse_tests.rs"]
mod tests;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[derive(Clone, PartialEq)]
pub(crate) struct ReplayHud {
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) group: wgpu::BindGroup,
    pub(crate) spans: wgpu::Buffer,
    pub(crate) offset: u64,
    pub(crate) instances: u32,
    pub(crate) invert: Option<ReplayInvert>,
    revision: u64,
    generation: u64,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[derive(Clone, PartialEq)]
pub(crate) struct ReplayInvert {
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) group: wgpu::BindGroup,
    pub(crate) vertices: wgpu::Buffer,
    pub(crate) indices: wgpu::Buffer,
    pub(crate) range: std::ops::Range<u32>,
    pub(crate) clip: render_model::UiScissor,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
impl DirectOutput {
    /// Reuse the exact gamma-space tile composite and optional depth-free leading crosshair.
    pub(crate) fn replay(&self, world: &World, entity: Entity) -> Option<Option<ReplayHud>> {
        let Some(gpu) = world
            .get_resource::<UiGpu>()
            .filter(|gpu| !gpu.batches.is_empty())
        else {
            return self.hud.is_none().then_some(None);
        };
        let draw = self.hud.as_ref()?;
        let screen = gpu.screen.get()?.as_ref()?;
        if gpu.animated
            || !screen.complete
            || screen.batches.len() != gpu.batches.len()
            || gpu.viewport_size != crate::render_bounds::extent(&self.linear)
            || screen
                .animation
                .iter()
                .any(|d| *d != super::super::damage::UiDamage::Unchanged)
            || screen.passes.layer_count() != 1
            || !screen.passes.segments.last()?.present
            || screen.passes.segments.len() != 1 + screen.inverts.len()
            || screen.inverts.len() > 1
        {
            return None;
        }
        let invert = if let Some((_, state, range)) = screen.inverts.first() {
            let id = gpu.view_pipelines.get(&entity)?.1;
            Some(ReplayInvert {
                pipeline: (**world
                    .get_resource::<PipelineCache>()?
                    .get_render_pipeline(id)?)
                .clone(),
                group: (**gpu.textures.bucket_binding(state.bucket)?).clone(),
                vertices: (**gpu.vertex_buffer.as_ref()?).clone(),
                indices: (**gpu.index_buffer.as_ref()?).clone(),
                range: range.clone(),
                clip: state.scissor,
            })
        } else {
            None
        };
        Some(Some(ReplayHud {
            pipeline: (*draw.pipeline).clone(),
            group: (*draw.binding).clone(),
            spans: (*draw.spans).clone(),
            offset: size_of::<UiTiles>() as u64,
            instances: draw.instances,
            invert,
            revision: gpu.accepted_revision?,
            generation: gpu.textures.residency_generation,
        }))
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
impl UiLayerTexture {
    /// A tracked present must have consumed this complete raster without hand clipping.
    pub(crate) fn replay_ready(&self, hud: &ReplayHud) -> bool {
        self.present_deferred()
            && self.complete_content()
            && self.presented.load(Ordering::Relaxed)
            && self
                .held
                .lock()
                .expect("UI layer content lock")
                .as_ref()
                .is_some_and(|held| {
                    held.encoded
                        && held.nonempty
                        && held.content.revision == hud.revision
                        && held.content.texture_generation == hud.generation
                        && held.content.skip.is_none()
                        && held.content.viewport.is_none()
                })
    }

    /// Publish the same successful content handoff as the tracked output pass.
    pub(crate) fn replayed(&self) {
        self.defer_present();
        self.record_content_draw(true, true);
        self.presented.store(true, Ordering::Relaxed);
        self.content_presented.store(true, Ordering::Relaxed);
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn hidden_hud_reuses_only_a_resident_output_on_patched_frames() {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::render::pipelined_rendering::FastRenderFrame;
    let mut world = super::super::ordered_command_tests::binding_world();
    world.insert_resource(FastRenderFrame(true));
    world.insert_resource(crate::fast_replay::tests::patch());
    let prepare = super::super::prepare_this_frame;
    assert!(world.run_system_once(prepare).unwrap());
    let layer = retained_layer(
        world.resource::<RenderDevice>(),
        Extent3d {
            width: 128,
            height: 64,
            depth_or_array_layers: 1,
        },
    )
    .unwrap();
    world.spawn(frame_layer(&layer, true));
    assert!(!world.run_system_once(prepare).unwrap());
    world.insert_resource(FastRenderFrame(false));
    assert!(world.run_system_once(prepare).unwrap());
}
