//! Refreshes only the carried sheet layers used by this frame. The hand and actor passes
//! have independent textures, but both sample the extracted terrain clock.
use std::sync::{Arc, Weak};

use assets::{BLOCK_ITEM_FACE_SIDE, BLOCK_ITEM_SHEET_GRID, BLOCK_ITEM_SHEET_SIZE, Material};
use bevy::render::renderer::RenderDevice;
use render_model::{PagePixels, equipment::blocks::SheetAnimation, fit_rgba_within};
use render_scene::{AnimationFrameSample, ChunkAnimationClock, select_animation_frames};

use crate::queue_writes::ProfiledQueue as _;

const SIDE: usize = BLOCK_ITEM_FACE_SIDE as usize;
const WIDTH: usize = BLOCK_ITEM_SHEET_SIZE[0] as usize;
const BYTES: usize = WIDTH * BLOCK_ITEM_SHEET_SIZE[1] as usize * 4;
type Samples = [Option<AnimationFrameSample>; 6];

/// The last samples written to one GPU layer. Idle textures do not retain a pack's frames.
pub(crate) struct Playback {
    source: Weak<SheetAnimation>,
    shown: Samples,
}

impl Playback {
    /// A newly uploaded sheet already shows the first scheduled frame.
    pub(crate) fn new(source: &Arc<SheetAnimation>) -> Self {
        Self {
            source: Arc::downgrade(source),
            shown: samples(source, ChunkAnimationClock::default()),
        }
    }

    /// Equal initial pixels can belong to different timelines.
    pub(crate) fn matches(&self, source: Option<&Arc<SheetAnimation>>) -> bool {
        source.is_some_and(|source| std::ptr::eq(self.source.as_ptr(), Arc::as_ptr(source)))
    }

    /// A republished page can have identical contents in a fresh allocation.
    pub(crate) fn rebind(&mut self, source: &Arc<SheetAnimation>) {
        if !self.matches(Some(source)) {
            self.source = Arc::downgrade(source);
            self.shown = [None; 6];
        }
    }

    /// Updates a resident layer in place, independently of pose or geometry publication.
    pub(crate) fn update(
        &mut self,
        texture: &wgpu::Texture,
        layer: u32,
        (pixels, size): (&PagePixels, [u16; 2]),
        clock: ChunkAnimationClock,
        device: &RenderDevice,
        queue: &wgpu::Queue,
    ) {
        let Some(source) = self.source.upgrade() else {
            return;
        };
        let selected = samples(&source, clock);
        if selected == self.shown || layer >= texture.depth_or_array_layers() {
            return;
        }
        if size[0] > BLOCK_ITEM_SHEET_SIZE[0] || size[1] > BLOCK_ITEM_SHEET_SIZE[1] {
            return;
        }
        let stride = usize::from(size[0]) * usize::from(size[1]) * 4;
        let start = layer as usize * stride;
        let Some(initial) = pixels.get(start..start + stride) else {
            return;
        };
        let (width, height) = (texture.width(), texture.height());
        let (native, reduced);
        let data = if [width, height] == BLOCK_ITEM_SHEET_SIZE.map(u32::from) {
            native = compose(&initial, &source, selected);
            native.as_ref().map(|frame| frame.as_slice())
        } else {
            reduced = reduced_frame(&initial, size, &source, selected, [width, height]);
            reduced.as_deref()
        };
        let Some(data) = data else {
            return;
        };
        let written = crate::gpu_allocation::checked(
            device,
            "held flipbook upload",
            data.len() as u64,
            || {
                queue.profiled_write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: layer,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: Some(height),
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
            },
        );
        if written.is_some() {
            self.shown = selected;
        }
    }
}

/// Uses the same box filter as page admission and GPU recovery. If admission already
/// reduced the source, replace only the animated contribution to each initial texel.
fn reduced_frame(
    initial: &[u8],
    size: [u16; 2],
    source: &SheetAnimation,
    selected: Samples,
    extent: [u32; 2],
) -> Option<Vec<u8>> {
    let [width, height] = BLOCK_ITEM_SHEET_SIZE;
    let limit = extent[0].max(extent[1]);
    let (actual, frame) = if size == BLOCK_ITEM_SHEET_SIZE {
        fit_rgba_within(width, height, &compose(initial, source, selected)?, limit)?
    } else {
        let admitted = u32::from(size[0].max(size[1]));
        let animated = |samples| {
            let sheet = compose(&[0; BYTES], source, samples)?;
            let (fitted, bytes) = fit_rgba_within(width, height, &sheet, admitted)?;
            (fitted == size).then_some(bytes)
        };
        let first = animated(samples(source, ChunkAnimationClock::default()))?;
        let mut frame = animated(selected)?;
        for ((out, &base), old) in frame.iter_mut().zip(initial).zip(first) {
            *out = (i16::from(base) + i16::from(*out) - i16::from(old)).clamp(0, 255) as u8;
        }
        if size.map(u32::from) == extent {
            return Some(frame);
        }
        fit_rgba_within(size[0], size[1], &frame, limit)?
    };
    (actual.map(u32::from) == extent).then_some(frame)
}

/// Uses the terrain selector for frame boundaries, interpolation and wraparound.
fn samples(source: &SheetAnimation, clock: ChunkAnimationClock) -> Samples {
    let mut selected = [None; 6];
    for (slot, track) in selected.iter_mut().zip(&source.tracks) {
        let mut sample = select_animation_frames(
            Material {
                animation: 0,
                ..Material::unvaried()
            },
            std::slice::from_ref(&track.animation),
            &track.frames,
            clock,
        );
        if sample.current == sample.next {
            sample.blend = 0.0;
        }
        *slot = Some(sample);
    }
    selected
}

/// Preserves the static faces and blends each changed material once in terrain byte space.
fn compose(initial: &[u8], source: &SheetAnimation, selected: Samples) -> Option<[u8; BYTES]> {
    let mut sheet: [u8; BYTES] = initial.try_into().ok()?;
    for (track, sample) in source.tracks.iter().zip(selected) {
        let sample = sample?;
        let first = track.tiles.get(&sample.current)?;
        let next = track.tiles.get(&sample.next)?;
        let mut tile = [0u8; SIDE * SIDE * 4];
        if first.len() != tile.len() || next.len() != tile.len() {
            return None;
        }
        if sample.blend == 0.0 {
            tile.copy_from_slice(first);
        } else {
            for ((byte, &a), &b) in tile.iter_mut().zip(first.iter()).zip(next.iter()) {
                let a = f32::from(a);
                *byte = (a + (f32::from(b) - a) * sample.blend).round() as u8;
            }
        }
        let columns = usize::from(BLOCK_ITEM_SHEET_GRID[0]);
        for face in 0..assets::BlockFace::ALL.len() {
            if track.faces & (1 << face) == 0 {
                continue;
            }
            let x = face % columns * SIDE;
            let y = face / columns * SIDE;
            for (row, bytes) in tile.as_chunks::<{ SIDE * 4 }>().0.iter().enumerate() {
                let start = ((y + row) * WIDTH + x) * 4;
                sheet[start..start + bytes.len()].copy_from_slice(bytes);
            }
        }
    }
    Some(sheet)
}

#[cfg(test)]
mod tests;
