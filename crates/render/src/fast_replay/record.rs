//! Dedicated native command buffer. No WebGPU pass is opened on this encoder.
use super::Sky;
use crate::fast_replay::draws::{RawDraw, TransparentPassTarget};
use wgpu::{
    BufferUses, TextureUses,
    hal::{self, AttachmentOps, CommandEncoder as _, StateTransition},
};

/// The Stencil8 attachment has a read-only absent depth channel in wgpu-core.
pub(in crate::fast_replay) fn stencil_usage() -> TextureUses {
    TextureUses::DEPTH_READ | TextureUses::STENCIL_WRITE
}

/// Opaque depth must survive until the last sampled or attached reader.
pub(in crate::fast_replay) fn opaque_ops(shadow: bool, transparent: bool) -> AttachmentOps {
    AttachmentOps::LOAD_CLEAR
        | if shadow || transparent {
            AttachmentOps::STORE
        } else {
            AttachmentOps::STORE_DISCARD
        }
}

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
        for buffer in sky.uniforms() {
            let uniform = buffer.as_hal::<A>()?;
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
            ($color:expr, $depth:expr, $ops:expr, $depth_ops:expr) => {
                begin!($color, $depth, $ops, $depth_ops, false)
            };
            ($color:expr, $depth:expr, $ops:expr, $depth_ops:expr, $stencil:expr) => {{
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
                                    usage: if $stencil {
                                        stencil_usage()
                                    } else {
                                        TextureUses::DEPTH_WRITE
                                    },
                                },
                                depth_ops: $depth_ops,
                                stencil_ops: if $stencil {
                                    AttachmentOps::LOAD_CLEAR | AttachmentOps::STORE_DISCARD
                                } else {
                                    AttachmentOps::LOAD | AttachmentOps::STORE
                                },
                                depth_read_only: $stencil,
                                stencil_read_only: !$stencil,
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
            ($buf:expr,$offset:expr,$slot:expr) => {{
                let buffer = $buf.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_vertex_buffer(
                        $slot,
                        hal::BufferBinding::new_unchecked(&*buffer, $offset, $buf.size() - $offset),
                    );
                });
            }};
        }
        macro_rules! index {
            ($buf:expr,$offset:expr,$format:expr) => {{
                let buffer = $buf.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_index_buffer(
                        hal::BufferBinding::new_unchecked(&*buffer, $offset, $buf.size() - $offset),
                        $format,
                    );
                });
            }};
        }
        macro_rules! phase_draw {
            ($draw:expr) => {{
                let draw: &RawDraw = $draw;
                let pipeline = draw.pipeline.as_hal::<A>()?;
                let layout = draw.layout.as_hal::<A>()?;
                encode!(raw, {
                    raw.set_render_pipeline(&pipeline);
                });
                for (i, group) in draw.groups.iter().enumerate() {
                    if let Some((group, offset)) = group {
                        let group = group.as_hal::<A>()?;
                        encode!(raw, {
                            raw.set_bind_group(&layout, i as u32, &group, offset.as_slice());
                        });
                    }
                }
                for (i, vertex) in draw.vertices.iter().enumerate() {
                    if let Some((buffer, offset)) = vertex {
                        vertex!(buffer, *offset, i as u32);
                    }
                }
                let (first, count) = (draw.range.start, draw.range.len() as u32);
                let (start, n) = (draw.instances.start, draw.instances.len() as u32);
                if let Some((buffer, format, offset, base)) = &draw.index {
                    index!(buffer, *offset, *format);
                    encode!(raw, {
                        raw.draw_indexed(first, count, *base, start, n);
                    });
                } else {
                    encode!(raw, {
                        raw.draw(first, count, start, n);
                    });
                }
            }};
        }
        let transparent = &sky.draws.transparent;
        let clear = AttachmentOps::LOAD_CLEAR | AttachmentOps::STORE_DISCARD;
        let store = |last| [AttachmentOps::STORE, AttachmentOps::STORE_DISCARD][usize::from(last)];
        let ops = opaque_ops(sky.shadow.is_some(), !transparent.is_empty());
        begin!(color, Some(&sky.depth), AttachmentOps::LOAD_CLEAR, ops);
        let mut opaque = sky.draws.opaque.iter().peekable();
        // Preserve the tracked order. The late phase only consumes already compacted arguments.
        for late in [false, true] {
            if late {
                for (_, draw) in opaque.by_ref() {
                    phase_draw!(draw);
                }
            }
            if sky.layers.before_phase(late) {
                for (pipeline, first, count) in sky.layers.draws() {
                    bind!(pipeline, sky.layout, sky.group, &[sky.offset], first, count);
                }
            }
            let Some(terrain) = &sky.terrain else {
                continue;
            };
            let layout = sky.terrain_layout.as_ref()?;
            for (i, draw) in terrain.draws.iter().enumerate() {
                if draw.late != late {
                    continue;
                }
                while let Some((_, extra)) = opaque.next_if(|(before, _)| *before == i) {
                    phase_draw!(extra);
                }
                let indices = if draw.model {
                    &terrain.model_indices
                } else {
                    &terrain.indices
                };
                index!(indices, 0, wgpu::IndexFormat::Uint32);
                vertex!(terrain.offsets, 0, 0);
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
        if let Some(shadow) = &sky.shadow {
            barrier!(
                sky.depth.texture(),
                TextureUses::DEPTH_WRITE,
                TextureUses::RESOURCE
            );
            barrier!(shadow.stencil.texture(), stencil_usage(), stencil_usage());
            begin!(
                encoded,
                Some(&shadow.stencil),
                AttachmentOps::LOAD,
                AttachmentOps::LOAD | AttachmentOps::STORE,
                true
            );
            bind!(
                shadow.pipeline,
                shadow.layout,
                shadow.bind_group,
                &[shadow.offset]
            );
            vertex!(shadow.mesh, 0, 0);
            index!(shadow.indices, 0, wgpu::IndexFormat::Uint16);
            let clip = shadow.scissor;
            encode!(raw, {
                raw.set_scissor_rect(&hal::Rect {
                    x: clip.x,
                    y: clip.y,
                    w: clip.width,
                    h: clip.height,
                });
                raw.set_stencil_reference(1);
                raw.draw_indexed(0, shadow.index_count, 0, 0, shadow.instances);
                raw.end_render_pass();
            });
            barrier!(
                sky.depth.texture(),
                TextureUses::RESOURCE,
                TextureUses::DEPTH_WRITE
            );
        }
        use crate::chunk::transparent::gamma_pass::contiguous_ranges;
        for (range, target) in contiguous_ranges(transparent.iter(), |d| d.0) {
            let output = match target {
                TransparentPassTarget::LinearColor => color,
                TransparentPassTarget::EncodedSrgb => encoded,
            };
            let depth = TextureUses::DEPTH_WRITE;
            if range.start != 0 || sky.shadow.is_none() {
                barrier!(sky.depth.texture(), depth, depth);
            }
            let ops = AttachmentOps::LOAD | store(range.end == transparent.len());
            begin!(output, Some(&sky.depth), AttachmentOps::LOAD, ops);
            for (_, draw) in &transparent[range] {
                phase_draw!(draw);
            }
            encode!(raw, {
                raw.end_render_pass();
            });
        }
        if let Some(hand) = &sky.hand {
            barrier!(
                hand.depth.texture(),
                TextureUses::DEPTH_WRITE,
                TextureUses::DEPTH_WRITE
            );
            let output = if hand.encoded { encoded } else { color };
            begin!(output, Some(&hand.depth), AttachmentOps::LOAD, clear);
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
                begin!(color, None, AttachmentOps::LOAD, clear);
                bind!(
                    invert.pipeline,
                    sky.invert_layout.as_ref()?,
                    invert.group,
                    &[]
                );
                vertex!(invert.vertices, 0, 0);
                index!(invert.indices, 0, wgpu::IndexFormat::Uint32);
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
            begin!(encoded, None, AttachmentOps::LOAD, clear);
            bind!(hud.pipeline, sky.hud_layout.as_ref()?, hud.group, &[]);
            vertex!(hud.spans, hud.offset, 0);
            encode!(raw, {
                raw.draw(0, 4, 0, hud.instances);
                raw.end_render_pass();
            });
        }
        for buffer in sky.uniforms() {
            let uniform = buffer.as_hal::<A>()?;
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
