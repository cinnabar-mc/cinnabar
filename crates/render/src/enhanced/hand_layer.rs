//! Keeps the hand outside grading without copying the graded scene into MSAA.
use crate::scene_target::SceneTarget;
use bevy::{
    prelude::*,
    render::{
        render_resource::{Extent3d, Texture, TextureFormat, TextureView},
        renderer::{RenderContext, RenderDevice},
        view::ViewTarget,
    },
};
use {super::gpu::EnhancedViews, render_scene::EnhancedRendering};

/// A resolved transparent hand layer; the world's discarded MSAA storage is reused for drawing.
pub(crate) struct HandLayer {
    texture: Texture,
    view: TextureView,
    pipeline: wgpu::RenderPipeline,
    binding: wgpu::BindGroup,
}

impl HandLayer {
    /// Keeps `previous`'s compiled composite pipeline unless the format changed.
    /// `None` when the device is out of memory.
    pub(crate) fn new(
        device: &RenderDevice,
        size: Extent3d,
        format: TextureFormat,
        previous: Option<&Self>,
    ) -> Option<Self> {
        let bytes = u64::from(size.width) * u64::from(size.height) * 8;
        let texture =
            crate::gpu_allocation::checked(device, "enhanced resolved hand", bytes, || {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("enhanced resolved hand"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            })?;
        let view = texture.create_view(&Default::default());
        let pipeline = previous
            .filter(|previous| previous.texture.format() == format)
            .map_or_else(
                || composite_pipeline(device, format),
                |previous| previous.pipeline.clone(),
            );
        let binding = device
            .wgpu_device()
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("enhanced hand composite input"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
        Some(Self {
            texture,
            view,
            pipeline,
            binding,
        })
    }

    /// A stable viewport needs no new attachment or bind group.
    pub(crate) fn matches(&self, size: Extent3d, format: TextureFormat) -> bool {
        self.texture.size() == size && self.texture.format() == format
    }
}

/// Compiles the premultiplied composite for a single-sample target of `format`.
fn composite_pipeline(device: &RenderDevice, format: TextureFormat) -> wgpu::RenderPipeline {
    let gpu = device.wgpu_device();
    let shader = gpu.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("enhanced hand composite"),
        source: wgpu::ShaderSource::Wgsl(include_str!("hand_layer.wgsl").into()),
    });
    gpu.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("enhanced hand composite"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vertex"),
            compilation_options: default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fragment"),
            compilation_options: default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: default(),
        depth_stencil: None,
        multisample: default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Starts a transparent hand layer in the same attachment after the world has been resolved.
pub(crate) fn clear(context: &mut RenderContext, world: &World, scene: &SceneTarget) {
    let _pass = context
        .command_encoder()
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("enhanced hand layer clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: scene.color_view(false),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                world,
                render_scene::RuntimeStage::GpuHand,
            ),
            occlusion_query_set: None,
            multiview_mask: None,
        });
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub(crate) struct EnhancedHandCompositeLabel;

type EnhancedHandCompositeQuery = (
    &'static ViewTarget,
    &'static SceneTarget,
    &'static EnhancedRendering,
);

/// Composites the enhanced hand layer after grading.
pub(crate) fn enhanced_hand_composite(
    world: &World,
    query: bevy::render::renderer::ViewQuery<EnhancedHandCompositeQuery>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    let view_entity = query.entity();
    let (target, scene, _) = query.into_inner();
    let context = &mut context;
    if !super::enhanced_rendering_enabled() {
        return Ok(());
    }
    let Some(layer) = world
        .get_resource::<EnhancedViews>()
        .and_then(|views| views.0.get(&view_entity))
        .and_then(|view| view.hand_layer.as_ref())
    else {
        return Ok(());
    };
    if scene.texture.sample_count() > 1 {
        let _pass = context
            .command_encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("enhanced hand resolve"),
                color_attachments: &[Some(
                    scene.resolve_attachment(&layer.view, wgpu::StoreOp::Discard),
                )],
                depth_stencil_attachment: None,
                timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                    world,
                    render_scene::RuntimeStage::GpuHand,
                ),
                occlusion_query_set: None,
                multiview_mask: None,
            });
    } else {
        context.command_encoder().copy_texture_to_texture(
            scene.texture.as_image_copy(),
            layer.texture.as_image_copy(),
            layer.texture.size(),
        );
    }
    let mut pass = context
        .command_encoder()
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("enhanced hand composite"),
            color_attachments: &[Some(target.get_unsampled_color_attachment())],
            depth_stencil_attachment: None,
            timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                world,
                render_scene::RuntimeStage::GpuHand,
            ),
            occlusion_query_set: None,
            multiview_mask: None,
        });
    pass.set_pipeline(&layer.pipeline);
    pass.set_bind_group(0, &layer.binding, &[]);
    pass.draw(0..3, 0..1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resize must not recompile the composite; a format change must.
    #[test]
    fn resized_hand_layers_keep_their_pipeline_until_the_format_changes() {
        let (app, _) = crate::queue_review_support::app();
        let device = app.world().resource::<RenderDevice>();
        let format = TextureFormat::Rgba16Float;
        let extent = |width, height| Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let first = HandLayer::new(device, extent(2, 2), format, None).unwrap();
        assert!(!first.matches(extent(4, 3), format));

        let resized = HandLayer::new(device, extent(4, 3), format, Some(&first)).unwrap();
        assert!(resized.matches(extent(4, 3), format));
        assert_eq!(resized.pipeline, first.pipeline);
        assert_ne!(resized.texture.id(), first.texture.id());
        assert_ne!(resized.view.id(), first.view.id());
        assert_ne!(resized.binding, first.binding);

        let changed = TextureFormat::Rgba8UnormSrgb;
        assert!(!resized.matches(extent(4, 3), changed));
        let reformatted = HandLayer::new(device, extent(4, 3), changed, Some(&resized)).unwrap();
        assert!(reformatted.matches(extent(4, 3), changed));
        assert_ne!(reformatted.pipeline, resized.pipeline);
    }

    #[test]
    fn hand_layer_shader_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("hand_layer.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
}
