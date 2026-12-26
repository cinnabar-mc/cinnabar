//! Single-sample consumers of the scene retain explicit MSAA resolve boundaries.

use bevy::{
    asset::uuid_handle,
    prelude::{Handle, Shader, World, default},
    render::{
        render_resource::{
            BindGroupLayoutDescriptor, CachedRenderPipelineId, FragmentState, PipelineCache,
            RenderPipeline, RenderPipelineDescriptor, Texture, TextureView, TextureViewId,
            VertexState,
        },
        renderer::{RenderContext, RenderDevice},
        view::ViewDepthStencilTexture,
    },
};
use render_scene::RuntimeStage;

#[cfg(test)]
pub(crate) mod tests;

/// Reuses the cached view for depth-only textures; combined formats need a depth-aspect view.
pub(crate) fn view_depth(depth: &ViewDepthStencilTexture) -> &TextureView {
    let format = depth.texture().format();
    if format.has_depth_aspect() && !format.has_stencil_aspect() {
        // Bevy rebuilds the attachment's aspect views every frame, even when its texture is
        // unchanged. Its cached default view keeps dependent bindings and resolves reusable.
        return &depth.attachment.texture.default_view;
    }
    depth
        .attachment
        .depth_stencil_views()
        .depth_only_view()
        .expect("a 3D view has a depth aspect")
}

/// Keeps transient shader and pipeline objects inside the worker's autorelease pool on Metal.
pub(crate) fn compile_on_worker<T: Send + 'static>(
    build: impl FnOnce() -> T + Send + 'static,
) -> bevy::tasks::Task<T> {
    bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
        #[cfg(target_os = "macos")]
        return objc2::rc::autoreleasepool(|_| build());
        #[cfg(not(target_os = "macos"))]
        build()
    })
}

/// Nearest reverse-Z surface for effects that require a single-sample depth texture.
pub(crate) struct ResolvedDepth {
    pub(crate) _texture: Texture,
    pub(crate) view: TextureView,
    source: TextureViewId,
    stage: RuntimeStage,
    pipeline: RenderPipeline,
    binding: wgpu::BindGroup,
}

impl ResolvedDepth {
    /// Builds a ready resolve for standalone GPU fixtures.
    #[cfg(test)]
    pub(crate) fn new(
        device: &RenderDevice,
        depth: &ViewDepthStencilTexture,
        stage: RuntimeStage,
        pipeline: Option<&RenderPipeline>,
    ) -> Option<Self> {
        if let Some(pipeline) = pipeline {
            return Self::with_pipeline(device, depth, stage, pipeline);
        }
        let mut cache = PipelineCache::new(device.clone(), true);
        let id = queue_resolve(&mut cache, depth.texture().sample_count() > 1);
        cache.process_queue();
        Self::with_pipeline(device, depth, stage, cache.get_render_pipeline(id)?)
    }

    /// Allocates only the view-dependent state once the shared pipeline is ready.
    pub(crate) fn with_pipeline(
        device: &RenderDevice,
        depth: &ViewDepthStencilTexture,
        stage: RuntimeStage,
        pipeline: &RenderPipeline,
    ) -> Option<Self> {
        let size = depth.texture().size();
        let bytes = u64::from(size.width) * u64::from(size.height) * 4;
        let texture =
            crate::gpu_allocation::checked(device, "resolved scene depth", bytes, || {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("resolved scene depth"),
                    size: depth.texture().size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Depth32Float,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    texture_binding_view_dimension: None,
                    view_formats: &[],
                })
            })?;
        let view = texture.create_view(&Default::default());
        let multi = depth.texture().sample_count() > 1;
        let binding = device
            .wgpu_device()
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("resolved scene depth input"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: u32::from(multi),
                    resource: wgpu::BindingResource::TextureView(
                        crate::scene_sampling::view_depth(depth),
                    ),
                }],
            });
        Some(Self {
            _texture: texture,
            view,
            source: crate::scene_sampling::view_depth(depth).id(),
            stage,
            pipeline: pipeline.clone(),
            binding,
        })
    }

    /// The source view identity includes both the attachment size and its sample count.
    pub(crate) fn matches(&self, depth: &ViewDepthStencilTexture) -> bool {
        self.source == crate::scene_sampling::view_depth(depth).id()
    }

    /// Reassigns a shared resolve when its first consuming mod pass changes.
    pub(crate) fn set_stage(&mut self, stage: RuntimeStage) {
        self.stage = stage;
    }

    /// Writes the nearest covered surface; Hi-Z uses its separate conservative farthest resolve.
    pub(crate) fn draw(&self, context: &mut RenderContext, world: &World, rect: Option<[u32; 4]>) {
        let rect = match rect {
            Some([x0, y0, x1, y1]) => match crate::render_bounds::scissor(
                render_model::UiScissor::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)),
                crate::render_bounds::extent(&self.view),
            ) {
                Some(rect) => Some(rect),
                None => return,
            },
            None => None,
        };
        let mut pass = context
            .command_encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene depth resolve"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: crate::gpu_timing::render_pass_timestamps(world, self.stage),
                occlusion_query_set: None,
                multiview_mask: None,
            });
        if let Some(rect) = rect {
            pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.binding, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// Depth format and sample count do not affect the shader beyond the input binding type.
pub(crate) fn queue_resolve(cache: &mut PipelineCache, multi: bool) -> CachedRenderPipelineId {
    const SHADER: Handle<Shader> = uuid_handle!("540ffc92-4973-4577-b1e4-6431d03b6553");
    cache.set_shader(
        SHADER.id(),
        crate::shader_safety::from_wgsl(include_str!("scene_depth.wgsl"), "scene_depth.wgsl"),
    );
    let layout = BindGroupLayoutDescriptor::new(
        "scene depth input",
        &[wgpu::BindGroupLayoutEntry {
            binding: u32::from(multi),
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: multi,
            },
            count: None,
        }],
    );
    cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("resolved scene depth".into()),
        layout: vec![layout],
        vertex: VertexState {
            shader: SHADER,
            entry_point: Some("vertex".into()),
            ..default()
        },
        fragment: Some(FragmentState {
            shader: SHADER,
            entry_point: Some(if multi { "multisampled" } else { "single" }.into()),
            ..default()
        }),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: default(),
            bias: default(),
        }),
        ..default()
    })
}
