//! Map and sign-text canvases in the atlas rows below the static artwork.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use bevy::render::{render_resource::Texture, renderer::RenderQueue};
use render_model::DynamicCanvas;

/// The canvases one atlas texture holds, keyed by their origin in its dynamic rows.
#[derive(Default)]
pub(super) struct UploadedCanvases(HashMap<[u32; 2], DynamicCanvas>);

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
        let write = |canvas: &DynamicCanvas, rgba8: &[u8]| {
            let [x, y] = canvas.origin;
            super::write_pixels(queue, texture, [x, first_row + y], canvas.size, rgba8);
        };
        for canvas in canvases {
            let held = self.0.insert(canvas.origin, canvas.clone());
            if held.is_none_or(|held| !Arc::ptr_eq(&held.rgba8, &canvas.rgba8)) {
                write(canvas, &canvas.rgba8);
            }
        }
        if self.0.len() != canvases.len() {
            let occupied: HashSet<_> = canvases.iter().map(|canvas| canvas.origin).collect();
            for (_, vacated) in self.0.extract_if(|origin, _| !occupied.contains(origin)) {
                write(&vacated, &vec![0; vacated.rgba8.len()]);
            }
        }
    }
}
