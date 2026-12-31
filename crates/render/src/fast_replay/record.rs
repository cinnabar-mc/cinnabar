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
    encoded: &wgpu::TextureView,
) -> Option<wgpu::CommandBuffer> {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("native stock sky"),
    });
    encode::<A>(Encoder::Tracked(&mut encoder), sky, color, encoded)?;
    Some(encoder.finish())
}

/// Record directly into the standalone encoder owned by a reusable command buffer.
pub(super) fn encode_raw_commands<A: hal::Api>(
    raw: &mut A::CommandEncoder,
    sky: &Sky,
    color: &wgpu::TextureView,
    encoded: &wgpu::TextureView,
) -> Option<()> {
    encode::<A>(Encoder::Standalone(raw), sky, color, encoded)
}

enum Encoder<'a, A: hal::Api> {
    Tracked(&'a mut wgpu::CommandEncoder),
    Standalone(&'a mut A::CommandEncoder),
}

impl<A: hal::Api> Encoder<'_, A> {
    /// Acquire the tracked encoder only after the caller has borrowed its HAL resources.
    fn with(&mut self, work: impl FnOnce(&mut A::CommandEncoder) -> Option<()>) -> Option<()> {
        match self {
            Self::Standalone(raw) => work(raw),
            // SAFETY: This encoder is private to record_raw and contains only HAL commands.
            Self::Tracked(encoder) => unsafe { encoder.as_hal_mut::<A, _, _>(|raw| work(raw?)) },
        }
    }
}

/// Emit the same barriers and draws for tracked and standalone encoders.
fn encode<A: hal::Api>(
    mut encoder: Encoder<'_, A>,
    sky: &Sky,
    color: &wgpu::TextureView,
    encoded: &wgpu::TextureView,
) -> Option<()> {
    let extent = color.texture().size();
    // SAFETY: The producer witnessed the same pipeline, dynamic binding and depth view on
    // the last tracked draw. Only the acquired image and the freshly written view buffer
    // change state. Drop the HAL borrows before finishing or submitting the encoder.
    unsafe {
        // Resource guards precede the encoder lock in wgpu's lock order. Scope each
        // operation independently so two snatchable resources never lock recursively.
        macro_rules! encode {
            ($raw:ident, $body:block) => {
                encoder.with(|$raw| {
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
        // throughout. Depth passes reacquire the destruction lock through the depth view.
        macro_rules! begin {
            ($color:expr, $depth:expr, $ops:expr) => {{
                if $ops == AttachmentOps::LOAD {
                    barrier!(
                        color.texture(),
                        TextureUses::COLOR_TARGET,
                        TextureUses::COLOR_TARGET
                    );
                }
                let target = {
                    let view = $color.as_hal::<A>()?;
                    std::ptr::from_ref(&*view)
                };
                let depth: Option<&wgpu::TextureView> = $depth;
                let depth = match depth {
                    Some(view) => Some(view.as_hal::<A>()?),
                    None => None,
                };
                encode!(raw, {
                    raw.begin_render_pass(&hal::RenderPassDescriptor {
                        label: Some("native replay"),
                        extent,
                        sample_count: 1,
                        color_attachments: &[Some(hal::ColorAttachment {
                            target: hal::Attachment {
                                view: &*target,
                                usage: TextureUses::COLOR_TARGET,
                            },
                            depth_slice: None,
                            resolve_target: None,
                            ops: $ops | AttachmentOps::STORE,
                            clear_value: wgpu::Color::BLACK,
                        })],
                        depth_stencil_attachment: depth.as_deref().map(|view| {
                            hal::DepthStencilAttachment {
                                target: hal::Attachment {
                                    view,
                                    usage: TextureUses::DEPTH_WRITE,
                                },
                                depth_ops: AttachmentOps::LOAD_CLEAR | AttachmentOps::STORE_DISCARD,
                                stencil_ops: AttachmentOps::LOAD | AttachmentOps::STORE,
                                depth_read_only: false,
                                stencil_read_only: true,
                                clear_value: (0.0, 0),
                            }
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
            }};
        }
        macro_rules! bind {
            ($pipeline:expr,$layout:expr,$group:expr,$offsets:expr $(, $first:expr, $count:expr)?) => {{
                let pipeline = $pipeline.as_hal::<A>()?;
                let layout = $layout.as_hal::<A>()?;
                let group = $group.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_render_pipeline(&pipeline);
                    raw.set_bind_group(&layout, 0, &group, $offsets);
                    $(raw.draw($first, $count, 0, 1);)?
                });
            }};
        }
        macro_rules! vertex {
            ($buf:expr,$offset:expr) => {{
                let buffer = $buf.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_vertex_buffer(
                        0,
                        hal::BufferBinding::new_unchecked(&*buffer, $offset, $buf.size() - $offset),
                    );
                });
            }};
        }
        macro_rules! index {
            ($buf:expr) => {{
                let buffer = $buf.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_index_buffer(
                        hal::BufferBinding::new_unchecked(&*buffer, 0, $buf.size()),
                        wgpu::IndexFormat::Uint32,
                    );
                });
            }};
        }
        begin!(color, Some(&sky.depth), AttachmentOps::LOAD_CLEAR);
        // Preserve the tracked order. The late phase only consumes already compacted arguments.
        for late in [false, true] {
            if sky.layers.before_phase(late) {
                for (pipeline, first, count) in sky.layers.draws() {
                    bind!(pipeline, sky.layout, sky.group, &[sky.offset], first, count);
                }
            }
            let Some(terrain) = &sky.terrain else {
                continue;
            };
            let layout = sky.terrain_layout.as_ref()?;
            for draw in terrain.draws.iter().filter(|draw| draw.late == late) {
                let indices = if draw.model {
                    &terrain.model_indices
                } else {
                    &terrain.indices
                };
                index!(indices);
                vertex!(terrain.offsets, 0);
                bind!(draw.pipeline, layout, terrain.group, &[sky.offset]);
                let layout = layout.as_hal::<A>()?;
                let light = terrain.light.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_bind_group(&layout, 1, &light, &[]);
                });
                drop(light);
                if let Some(offset) = draw.count_offset {
                    // The retained arguments cannot be destroyed during exclusive recording.
                    // Borrow the two buffers in sequence, just like the attachment views.
                    let args = {
                        let buffer = terrain.args.as_hal::<A>()?;
                        std::ptr::from_ref(&*buffer)
                    };
                    let counts = terrain.counts.as_ref()?.as_hal::<A>()?;
                    encode!(raw, {
                        raw.draw_indexed_indirect_count(
                            &*args,
                            draw.offset,
                            &counts,
                            offset,
                            draw.count,
                        );
                    });
                } else {
                    let args = terrain.args.as_hal::<A>()?;
                    encode!(raw, {
                        raw.draw_indexed_indirect(&args, draw.offset, draw.count);
                    });
                }
            }
        }
        encode!(raw, {
            raw.end_render_pass();
        });
        if let Some(hand) = &sky.hand {
            barrier!(
                hand.depth.texture(),
                TextureUses::DEPTH_WRITE,
                TextureUses::DEPTH_WRITE
            );
            let output = if hand.encoded { encoded } else { color };
            begin!(output, Some(&hand.depth), AttachmentOps::LOAD);
            let layout = sky.hand_layout.as_ref()?;
            bind!(hand.pipeline, layout, hand.group, &[]);
            let layout = layout.as_hal::<A>()?;
            let light = hand.light.as_hal::<A>()?;
            encode!(raw, {
                raw.set_bind_group(&layout, 1, &light, &[]);
                raw.draw(0, hand.vertices, 0, hand.instances);
                raw.end_render_pass();
            });
        }
        if let Some(hud) = &sky.hud {
            if let Some(invert) = &hud.invert {
                begin!(color, None, AttachmentOps::LOAD);
                bind!(
                    invert.pipeline,
                    sky.invert_layout.as_ref()?,
                    invert.group,
                    &[]
                );
                vertex!(invert.vertices, 0);
                index!(invert.indices);
                let clip = invert.clip;
                encode!(raw, {
                    raw.set_scissor_rect(&hal::Rect {
                        x: clip.x,
                        y: clip.y,
                        w: clip.width,
                        h: clip.height,
                    });
                    raw.draw_indexed(
                        invert.range.start,
                        invert.range.end - invert.range.start,
                        0,
                        0,
                        1,
                    );
                    raw.end_render_pass();
                });
            }
            begin!(encoded, None, AttachmentOps::LOAD);
            bind!(hud.pipeline, sky.hud_layout.as_ref()?, hud.group, &[]);
            vertex!(hud.spans, hud.offset);
            encode!(raw, {
                raw.draw(0, 4, 0, hud.instances);
                raw.end_render_pass();
            });
        }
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
    Some(())
}
