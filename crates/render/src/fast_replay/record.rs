//! Dedicated native command buffer. No WebGPU pass is opened on this encoder.
use super::Sky;
use wgpu::{
    BufferUses, TextureUses,
    hal::{self, AttachmentOps, CommandEncoder as _, StateTransition},
};

/// Record opaque terrain and sky on one acquired image, restoring shared resource states.
pub(super) fn record_raw<A: hal::Api>(
    device: &wgpu::Device,
    sky: &Sky,
    color: &wgpu::TextureView,
) -> Option<wgpu::CommandBuffer> {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("native stock sky"),
    });
    let extent = color.texture().size();
    // SAFETY: The producer witnessed the same pipeline, dynamic binding and depth view on
    // the last tracked draw. Only the acquired image and the freshly written view buffer
    // change state. Drop the HAL borrows before finishing or submitting the encoder.
    unsafe {
        let pipeline = sky.pipeline.as_hal::<A>()?;
        let layout = sky.layout.as_hal::<A>()?;
        // Resource guards precede the encoder lock in wgpu's lock order. Scope each
        // operation independently so two snatchable resources never lock recursively.
        macro_rules! encode {
            ($raw:ident, $body:block) => {
                encoder.as_hal_mut::<A, _, _>(|encoder| {
                    let $raw = encoder?;
                    $body
                    Some(())
                })?
            };
        }
        macro_rules! barrier {
            ($texture:expr, $from:expr, $to:expr) => {{
                let texture = $texture.as_hal::<A>()?;
                encode!(raw, {
                    raw.transition_textures(std::iter::once(hal::TextureBarrier {
                        texture: &*texture,
                        range: wgpu::ImageSubresourceRange::default(),
                        usage: StateTransition {
                            from: $from,
                            to: $to,
                        },
                        queue_family_ownership_transfer: None,
                    }));
                });
            }};
        }
        // The dynamic writer always stages the view via queue.write_buffer_with.
        {
            let uniform = sky.uniform.as_hal::<A>()?;
            encode!(raw, {
                raw.transition_buffers(std::iter::once(hal::BufferBarrier {
                    buffer: &*uniform,
                    usage: StateTransition {
                        from: BufferUses::COPY_DST,
                        to: BufferUses::UNIFORM,
                    },
                }));
            });
        }
        barrier!(
            color.texture(),
            TextureUses::UNINITIALIZED,
            TextureUses::COLOR_TARGET
        );
        barrier!(
            sky.depth.texture(),
            TextureUses::DEPTH_WRITE,
            TextureUses::DEPTH_WRITE
        );
        // Only the render world owns this acquired output. It cannot present, reconfigure
        // or destroy the image during this exclusive system. Keep the strong view handle
        // throughout, and hold the device's destruction lock via depth during begin.
        let target = {
            let view = color.as_hal::<A>()?;
            std::ptr::from_ref(&*view)
        };
        let depth = sky.depth.as_hal::<A>()?;
        encode!(raw, {
            raw.begin_render_pass(&hal::RenderPassDescriptor {
                label: Some("stock sky"),
                extent,
                sample_count: 1,
                color_attachments: &[Some(hal::ColorAttachment {
                    target: hal::Attachment {
                        view: &*target,
                        usage: TextureUses::COLOR_TARGET,
                    },
                    depth_slice: None,
                    resolve_target: None,
                    ops: AttachmentOps::LOAD_CLEAR | AttachmentOps::STORE,
                    clear_value: wgpu::Color::BLACK,
                })],
                depth_stencil_attachment: Some(hal::DepthStencilAttachment {
                    target: hal::Attachment {
                        view: &*depth,
                        usage: TextureUses::DEPTH_WRITE,
                    },
                    depth_ops: AttachmentOps::LOAD_CLEAR | AttachmentOps::STORE_DISCARD,
                    stencil_ops: AttachmentOps::LOAD | AttachmentOps::STORE,
                    depth_read_only: false,
                    stencil_read_only: true,
                    clear_value: (0.0, 0),
                }),
                multiview_mask: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            })
            .ok()?;

            raw.set_viewport(
                &hal::Rect {
                    x: 0.,
                    y: 0.,
                    w: extent.width as f32,
                    h: extent.height as f32,
                },
                0.0..1.0,
            );
            raw.set_scissor_rect(&hal::Rect {
                x: 0,
                y: 0,
                w: extent.width,
                h: extent.height,
            });
        });
        drop(depth);
        if let Some(terrain) = &sky.terrain {
            let layout = sky.terrain_layout.as_ref()?.as_hal::<A>()?;
            let indices = terrain.indices.as_hal::<A>()?;
            encode!(raw, {
                raw.set_index_buffer(
                    hal::BufferBinding::new_unchecked(&*indices, 0, terrain.indices.size()),
                    wgpu::IndexFormat::Uint32,
                );
            });
            drop(indices);
            let offsets = terrain.offsets.as_hal::<A>()?;
            encode!(raw, {
                raw.set_vertex_buffer(
                    0,
                    hal::BufferBinding::new_unchecked(&*offsets, 0, terrain.offsets.size()),
                );
            });
            drop(offsets);
            for draw in &terrain.draws {
                let pipeline = draw.pipeline.as_hal::<A>()?;
                let group = terrain.group.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_render_pipeline(&pipeline);
                    raw.set_bind_group(&layout, 0, &group, &[sky.offset]);
                });
                drop(group);
                let light = terrain.light.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_bind_group(&layout, 1, &light, &[]);
                });
                drop(light);
                let args = terrain.args.as_hal::<A>()?;
                encode!(raw, {
                    raw.draw_indexed_indirect(&args, draw.offset, draw.count);
                });
            }
        }
        let group = sky.group.as_hal::<A>()?;
        encode!(raw, {
            raw.set_render_pipeline(&pipeline);
            raw.set_bind_group(&layout, 0, &group, &[sky.offset]);
            raw.draw(0, 3, 0, 1);
            raw.end_render_pass();
        });
        drop(group);
        {
            let uniform = sky.uniform.as_hal::<A>()?;
            encode!(raw, {
                raw.transition_buffers(std::iter::once(hal::BufferBarrier {
                    buffer: &*uniform,
                    usage: StateTransition {
                        from: BufferUses::UNIFORM,
                        to: BufferUses::COPY_DST,
                    },
                }));
            });
        }
        barrier!(
            color.texture(),
            TextureUses::COLOR_TARGET,
            TextureUses::PRESENT
        );
    }
    Some(encoder.finish())
}
