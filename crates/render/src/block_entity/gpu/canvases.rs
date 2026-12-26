//! Map and sign-text canvases in the atlas rows below the static artwork.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use bevy::render::{
    render_resource::Texture,
    renderer::{RenderDevice, RenderQueue},
};
use render_model::DynamicCanvas;

/// Origin and size of a canvas in the dynamic rows.
type Cell = ([u32; 2], [u32; 2]);

/// The pixels one atlas texture holds in its dynamic rows, by cell.
#[derive(Default)]
pub(super) struct UploadedCanvases {
    cells: HashMap<Cell, Arc<[u8]>>,
    #[cfg(test)]
    pub(super) writes: Vec<Cell>,
}

impl UploadedCanvases {
    /// Makes the dynamic rows of `texture`, which start at `first_row`, show exactly `canvases` by
    /// writing only changed cells. Holding each uploaded allocation keeps its address from being
    /// reused, so an equal pointer always means equal pixels.
    pub(super) fn upload(
        &mut self,
        queue: &RenderQueue,
        texture: &Texture,
        first_row: u32,
        canvases: &[DynamicCanvas],
    ) {
        #[cfg(test)]
        self.writes.clear();
        let write = |([x, y], size): Cell, rgba8: &[u8]| {
            super::write_pixels(queue, texture, [x, first_row + y], size, rgba8);
        };
        let cell = |canvas: &DynamicCanvas| (canvas.origin, canvas.size);
        let kept = canvases
            .iter()
            .filter(|canvas| self.cells.contains_key(&cell(canvas)))
            .count();
        // Vacated cells are cleared first: a new session can place its canvases across them.
        if kept != self.cells.len() {
            let occupied: HashSet<_> = canvases.iter().map(cell).collect();
            for (vacated, rgba8) in self.cells.extract_if(|held, _| !occupied.contains(held)) {
                #[cfg(test)]
                self.writes.push(vacated);
                write(vacated, &vec![0; rgba8.len()]);
            }
        }
        for canvas in canvases {
            let held = self.cells.insert(cell(canvas), Arc::clone(&canvas.rgba8));
            if held.is_none_or(|held| !Arc::ptr_eq(&held, &canvas.rgba8)) {
                #[cfg(test)]
                self.writes.push(cell(canvas));
                write(cell(canvas), &canvas.rgba8);
            }
        }
    }
}

/// Prior rows keep their coordinates and pixel identities in the taller image.
pub(super) fn copy_pages(
    device: &RenderDevice,
    queue: &RenderQueue,
    old: &Texture,
    new: &Texture,
) -> Option<()> {
    let commands = crate::gpu_allocation::fallible(device, "block-entity page copy", 0, || {
        let mut encoder = device
            .wgpu_device()
            .create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(old.as_image_copy(), new.as_image_copy(), old.size());
        encoder.finish()
    })?;
    crate::gpu_allocation::fallible(device, "block-entity page submission", 0, || {
        queue.submit([commands]);
    })
}
