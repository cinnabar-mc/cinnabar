//! One encoder borrow spanning consecutive draws with the same attachment set.

use super::{DrawKind, RenderDevice, TrackedRenderPass, ViewState, open_kind};
use crate::shaderpack::targets::draw_reads;
use wgpu::{CommandEncoder, TextureView};

/// The pack and target arrangement are fixed until the next encoder operation.
struct Attachments {
    draw: usize,
    shadow: bool,
    write_alt: u32,
    depth: Option<(TextureView, [u32; 2])>,
}

/// The encoder is accessible only after closing the tracked pass.
pub(in crate::shaderpack) struct ActiveGeometryPass<'e, 'w> {
    encoder: &'e mut CommandEncoder,
    device: &'e RenderDevice,
    render: Option<TrackedRenderPass<'w>>,
    attachments: Option<Attachments>,
    #[cfg(test)]
    pub(in crate::shaderpack) opened: usize,
}

impl<'e, 'w> ActiveGeometryPass<'e, 'w> {
    /// Starts a geometry sequence without opening an empty pass.
    pub(in crate::shaderpack) fn new(
        encoder: &'e mut CommandEncoder,
        device: &'e RenderDevice,
    ) -> Self {
        Self {
            encoder,
            device,
            render: None,
            attachments: None,
            #[cfg(test)]
            opened: 0,
        }
    }

    /// Ends the render scope before a copy, clear, dispatch or timestamp.
    pub(in crate::shaderpack) fn encoder(&mut self) -> &mut CommandEncoder {
        self.render = None;
        self.attachments = None;
        self.encoder
    }

    /// Restores the draw's pipeline even after a preceding actor's strict layer.
    pub(in crate::shaderpack) fn open(
        &mut self,
        state: &mut ViewState,
        kind: DrawKind,
        write_alt: u32,
        depth: Option<(&TextureView, [u32; 2])>,
    ) -> Option<(&mut TrackedRenderPass<'w>, usize)> {
        let pack = &state.pack;
        let index = pack.draws.iter().position(|draw| draw.kind == kind)?;
        let draw = &pack.draws[index];
        let program = &pack.programs[draw.program];
        let reads = draw_reads(pack, draw);
        if state
            .clears
            .inputs(pack, &state.targets, program, reads.alt, &[])
        {
            state.clears.flush(self.encoder());
        }
        // Storage bindings can change usage within the pass or require a fresh snapshot.
        let share =
            program.images.is_empty() && !super::super::pipelines::stores(&program.reflection);
        if share
            && self.attachments.as_ref().is_some_and(|active| {
                active.shadow == kind.shadow()
                    && active.write_alt == write_alt
                    && active.depth.as_ref().map(|(view, size)| (view, *size)) == depth
                    && pack.draws[active.draw].outputs == draw.outputs
            })
        {
            let render = self.render.as_mut()?;
            let pipeline = depth
                .and(draw.behind_terrain.as_ref())
                .unwrap_or(&draw.pipeline);
            render.wgpu_pass().set_pipeline(pipeline);
            return Some((render, index));
        }
        let (render, index) = open_kind(self.encoder(), state, kind, write_alt, depth)?;
        let render = render.forget_lifetime();
        #[cfg(test)]
        {
            self.opened += 1;
        }
        self.render = Some(TrackedRenderPass::new(self.device, render));
        if share {
            self.attachments = Some(Attachments {
                draw: index,
                shadow: kind.shadow(),
                write_alt,
                depth: depth.map(|(view, size)| (view.clone(), size)),
            });
        }
        Some((self.render.as_mut()?, index))
    }
}
