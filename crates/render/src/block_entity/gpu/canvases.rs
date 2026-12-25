//! Map and sign-text canvases in the atlas rows below the static artwork.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use bevy::render::{render_resource::Texture, renderer::RenderQueue};
use render_model::DynamicCanvas;

/// Origin and size of a canvas in the dynamic rows.
type Cell = ([u32; 2], [u32; 2]);

/// The pixels one atlas texture holds in its dynamic rows, by cell.
#[derive(Default)]
pub(super) struct UploadedCanvases(HashMap<Cell, Arc<[u8]>>);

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
        let write = |([x, y], size): Cell, rgba8: &[u8]| {
            super::write_pixels(queue, texture, [x, first_row + y], size, rgba8);
        };
        let cell = |canvas: &DynamicCanvas| (canvas.origin, canvas.size);
        let kept = canvases
            .iter()
            .filter(|canvas| self.0.contains_key(&cell(canvas)))
            .count();
        // Vacated cells are cleared first: a new session can place its canvases across them.
        if kept != self.0.len() {
            let occupied: HashSet<_> = canvases.iter().map(cell).collect();
            for (vacated, rgba8) in self.0.extract_if(|held, _| !occupied.contains(held)) {
                write(vacated, &vec![0; rgba8.len()]);
            }
        }
        for canvas in canvases {
            let held = self.0.insert(cell(canvas), Arc::clone(&canvas.rgba8));
            if held.is_none_or(|held| !Arc::ptr_eq(&held, &canvas.rgba8)) {
                write(cell(canvas), &canvas.rgba8);
            }
        }
    }
}
