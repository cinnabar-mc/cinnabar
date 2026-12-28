//! Refreshes only the carried sheet layers used by this frame. The hand and actor passes
//! have independent textures, but both sample the extracted terrain clock.
use std::sync::{Arc, Weak};

use assets::{BLOCK_ITEM_FACE_SIDE, BLOCK_ITEM_SHEET_GRID, BLOCK_ITEM_SHEET_SIZE, Material};
use render_model::{PagePixels, equipment::blocks::SheetAnimation};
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
        pixels: &PagePixels,
        clock: ChunkAnimationClock,
        queue: &wgpu::Queue,
    ) {
        let Some(source) = self.source.upgrade() else {
            return;
        };
        let [width, height] = BLOCK_ITEM_SHEET_SIZE.map(u32::from);
        if texture.width() != width
            || texture.height() != height
            || layer >= texture.depth_or_array_layers()
        {
            return;
        }
        let selected = samples(&source, clock);
        if selected == self.shown {
            return;
        }
        let start = layer as usize * BYTES;
        let Some(initial) = pixels.get(start..start + BYTES) else {
            return;
        };
        let Some(sheet) = compose(&initial, &source, selected) else {
            return;
        };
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
            &sheet,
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
        self.shown = selected;
    }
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
            for (row, bytes) in tile.chunks_exact(SIDE * 4).enumerate() {
                let start = ((y + row) * WIDTH + x) * 4;
                sheet[start..start + bytes.len()].copy_from_slice(bytes);
            }
        }
    }
    Some(sheet)
}

#[cfg(test)]
mod tests;
