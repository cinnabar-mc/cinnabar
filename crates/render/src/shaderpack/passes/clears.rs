//! Delay each clear until the first attachment or earlier read of that physical side.

use super::{clear_attachment, pass};
use crate::shaderpack::loader::{GpuProgram, PackGpu};
use crate::shaderpack::resources::{ImageSource, TextureSource};
use crate::shaderpack::targets::ViewTargets;
use std::cmp::Reverse;
use wgpu::{CommandEncoder, TextureView};

struct Clear {
    view: TextureView,
    colour: [f64; 4],
}

impl Clear {
    /// Larger formats first keep smaller attachments available to fill spare bytes.
    fn cost(&self) -> u32 {
        self.view
            .texture()
            .format()
            .target_pixel_byte_cost()
            .expect("renderable colour")
    }
}

/// View-local scratch. No pending side survives the frame's swap-back.
pub(in crate::shaderpack) struct Clears {
    pending: Vec<Clear>,
    ready: Vec<Clear>,
    count: usize,
    bytes: u32,
    pub depth: bool,
}

impl Clears {
    /// The adapter limits apply even to passes with no pipeline.
    pub(super) fn new(limits: &wgpu::Limits) -> Self {
        Self {
            pending: vec![],
            ready: vec![],
            count: limits.max_color_attachments as usize,
            bytes: limits.max_color_attachment_bytes_per_sample,
            depth: false,
        }
    }

    /// Captures both sides after any previous frame's exchanges.
    pub(super) fn begin(
        &mut self,
        pack: &PackGpu,
        targets: &ViewTargets,
        fog: [f32; 3],
        shadows: bool,
    ) {
        debug_assert!(self.pending.is_empty() && self.ready.is_empty() && !self.depth);
        for plan in &pack.buffers {
            if let (Some(clear), Some(buffer)) = (plan.clear, &targets.buffers[plan.index as usize])
            {
                let colour = clear.resolve(fog);
                for view in &buffer.attachment {
                    self.pending.push(Clear {
                        view: view.clone(),
                        colour,
                    });
                }
            }
        }
        if shadows && let Some(shadow) = &pack.shadow {
            for ((_, slot, _), clear) in shadow.slots.color.iter().zip(&shadow.color_clears) {
                if let Some(colour) = clear {
                    self.pending.push(Clear {
                        view: pack.constants.textures[*slot].view.clone(),
                        colour: *colour,
                    });
                }
            }
        }
    }

    /// Consumes a side only once, after all attachments have passed extent validation.
    fn take(&mut self, view: &TextureView) -> Option<Clear> {
        let index = self.pending.iter().position(|clear| clear.view == *view)?;
        Some(self.pending.swap_remove(index))
    }

    /// A full host blit already initializes its destination.
    pub(super) fn overwrite(&mut self, view: &TextureView) {
        self.take(view);
    }

    /// Folds first-use clears into a pass that will actually run.
    pub(in crate::shaderpack) fn fold(
        &mut self,
        attachments: &mut [Option<wgpu::RenderPassColorAttachment<'_>>],
    ) {
        for attachment in attachments.iter_mut().flatten() {
            if let Some(clear) = self.take(attachment.view) {
                let [r, g, b, a] = clear.colour;
                attachment.ops.load = wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a });
            }
        }
    }

    /// Moves reads and storage writes ahead of snapshots, dispatches and mip generation.
    pub(in crate::shaderpack) fn inputs(
        &mut self,
        pack: &PackGpu,
        targets: &ViewTargets,
        program: &GpuProgram,
        alt: u32,
        mipmaps: &[u32],
    ) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        let buffer = |index: u32| {
            let buffer = targets.buffers[index as usize].as_ref()?;
            Some(&buffer.attachment[buffer.side(alt & (1 << index) != 0)])
        };
        let textures = program.textures.iter().filter_map(|source| match *source {
            TextureSource::Buffer { index, .. } => buffer(index),
            TextureSource::Constant { index, .. } => Some(&pack.constants.textures[index].view),
            _ => None,
        });
        let images = program.images.iter().filter_map(|source| match *source {
            ImageSource::Buffer(index) => buffer(index),
            ImageSource::Constant(index) => Some(&pack.constants.textures[index].view),
            ImageSource::Image(_) => None,
        });
        for view in textures
            .chain(images)
            .chain(mipmaps.iter().copied().filter_map(buffer))
        {
            if let Some(clear) = self.take(view) {
                self.ready.push(clear);
            }
        }
        !self.ready.is_empty()
    }

    /// Clears any sides still pending before presentation or an exchange.
    pub(super) fn finish(&mut self, encoder: &mut CommandEncoder) {
        self.ready.append(&mut self.pending);
        self.flush(encoder);
    }

    /// Packs equal extents up to both WebGPU limits, respecting per-format alignment.
    pub(in crate::shaderpack) fn flush(&mut self, encoder: &mut CommandEncoder) {
        if self.ready.is_empty() {
            return;
        }
        self.ready
            .sort_unstable_by_key(|clear| Reverse(clear.cost()));
        while !self.ready.is_empty() {
            let count = select_batch(&mut self.ready, self.count, self.bytes);
            {
                let mut attachments = Vec::with_capacity(count);
                for clear in &self.ready[..count] {
                    attachments.push(clear_attachment(&clear.view, clear.colour));
                }
                drop(pass(encoder, "shader pack clears", &attachments, None));
            }
            self.ready.drain(..count);
        }
    }
}

/// Moves a compatible set to the front, retaining smaller formats for padding gaps.
fn select_batch(clears: &mut [Clear], limit: usize, budget: u32) -> usize {
    let size = clears[0].view.texture().size();
    let mut count = 0;
    let mut bytes = 0u32;
    for index in 0..clears.len() {
        let texture = clears[index].view.texture();
        let alignment = texture
            .format()
            .target_component_alignment()
            .expect("renderable colour");
        let next = bytes.next_multiple_of(alignment) + clears[index].cost();
        if texture.size() == size && (count == 0 || next <= budget) {
            clears.swap(count, index);
            bytes = next;
            count += 1;
            if count == limit {
                break;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shaderpack::passes::load_attachment;
    use wgpu::{Device, LoadOp, TextureFormat};

    /// Builds a distinct physical colour side for each call.
    fn target(device: &Device, size: u32, format: TextureFormat, value: f64) -> Clear {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        Clear {
            view: texture.create_view(&Default::default()),
            colour: [value; 4],
        }
    }

    #[test]
    fn folding_consumes_only_the_attached_side_once() {
        let (device, _) = Device::noop(&Default::default());
        let mut clears = Clears::new(&device.limits());
        let main = target(&device, 4, TextureFormat::Rgba8Unorm, 0.25);
        let other = target(&device, 4, TextureFormat::Rgba8Unorm, 0.5);
        let a = main.view.clone();
        let b = other.view.clone();
        clears.pending.extend([main, other]);
        let mut attachments = [None, load_attachment(&b)];
        clears.fold(&mut attachments);
        assert!(attachments[0].is_none());
        assert!(
            matches!(attachments[1].as_ref().unwrap().ops.load, LoadOp::Clear(c) if c.r == 0.5 && c.a == 0.5)
        );
        let mut next = [load_attachment(&b), load_attachment(&a)];
        clears.fold(&mut next);
        assert!(matches!(next[0].as_ref().unwrap().ops.load, LoadOp::Load));
        assert!(matches!(next[1].as_ref().unwrap().ops.load, LoadOp::Clear(c) if c.g == 0.25));
        assert!(clears.pending.is_empty());
    }

    #[test]
    fn batches_obey_extent_attachment_and_pixel_byte_limits() {
        let (device, _) = Device::noop(&Default::default());
        let mut sides: Vec<_> = (0..16)
            .map(|_| target(&device, 4, TextureFormat::Rgba16Float, 0.0))
            .collect();
        assert_eq!(select_batch(&mut sides, 8, 64), 8);
        assert_eq!(select_batch(&mut sides, 4, 64), 4);
        assert_eq!(select_batch(&mut sides, 8, 32), 4);
        sides[1] = target(&device, 8, TextureFormat::Rgba16Float, 0.0);
        assert_eq!(select_batch(&mut sides, 8, 32), 4);
        assert!(
            sides[..4]
                .iter()
                .all(|side| side.view.texture().width() == 4)
        );
        let mut mixed = [
            target(&device, 4, TextureFormat::R8Unorm, 0.0),
            target(&device, 4, TextureFormat::R32Float, 0.0),
        ];
        assert_eq!(select_batch(&mut mixed, 8, 5), 1);
        assert_eq!(select_batch(&mut mixed, 8, 8), 2);
    }
}
