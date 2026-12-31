//! Resolve font rectangles before the first draw, retaining bounded atlas slots between frames.

use std::cmp::Reverse;

use crate::{
    FONT_ATLAS_GUTTER, FontAtlas, FontRect, UiRenderInput, UiRenderRejectReason, UiRenderVertex,
};

#[derive(Default)]
struct Page {
    identity: [u8; 32],
    dimensions: [u32; 2],
    format: crate::UiTextureFormat,
    atlas: FontAtlas,
    requests: Vec<FontRect>,
}

/// One GPU vertex: the source vertex, whose UV interpolation stays unchanged, and where its
/// page's texels are resident.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FontAtlasVertex {
    pub source: UiRenderVertex,
    /// Added to the interpolated UV by the fragment sampler.
    pub atlas_offset: [f32; 2],
    /// Layer of the page's texture array, so one draw can sample several pages.
    pub texture_layer: u32,
}

/// Marks a vertex no batch has placed yet; real layers stay below `MAX_UI_TEXTURE_LAYERS`.
const UNPLACED_LAYER: u32 = u32::MAX;

#[derive(Default)]
pub struct FontAtlasFrame {
    pages: Vec<Page>,
    pub vertices: Vec<FontAtlasVertex>,
    pub previous_vertices: Vec<FontAtlasVertex>,
    scratch: Vec<u8>,
    patch_offsets: Vec<(usize, [f32; 2])>,
    /// The page and rectangle of each glyph the last accepted frame left out.
    dropped: Vec<(usize, FontRect)>,
    /// The same for the frame being prepared.
    next_dropped: Vec<(usize, FontRect)>,
    dropped_changed: bool,
}

impl FontAtlasFrame {
    /// Drops one page's placements when its GPU texels or source have been replaced.
    pub fn forget(&mut self, page: usize) {
        if let Some(page) = self.pages.get_mut(page) {
            page.atlas.clear();
        }
    }

    /// Glyphs the last accepted frame left out because their glyph-sheet page was full.
    pub fn dropped_glyphs(&self) -> usize {
        self.dropped.len()
    }

    /// Whether the last accepted frame left out other glyphs than the one before it, so an
    /// unchanged quad may have appeared or vanished.
    pub fn dropped_changed(&self) -> bool {
        self.dropped_changed
    }

    /// Drops every page's placements after a failed upload or a rejected frame.
    pub fn clear(&mut self) {
        for page in &mut self.pages {
            page.atlas.clear();
        }
    }

    /// Prepares an admitted publication, issuing writes only after every glyph has a slot.
    /// Rejects a vertex drawn from pages on different texture layers, since it names only one.
    pub fn prepare(
        &mut self,
        input: &UiRenderInput,
        write: impl FnMut(usize, [u32; 2], [u32; 2], &[u8]),
    ) -> Result<(), UiRenderRejectReason> {
        self.dropped_changed = false;
        let result = self.prepare_inner(input, write);
        if result.is_err() {
            self.clear();
        } else {
            self.dropped_changed = self.dropped != self.next_dropped;
            std::mem::swap(&mut self.dropped, &mut self.next_dropped);
        }
        result
    }

    /// Resolves placements and sampling offsets before copying any texels.
    fn prepare_inner(
        &mut self,
        input: &UiRenderInput,
        mut write: impl FnMut(usize, [u32; 2], [u32; 2], &[u8]),
    ) -> Result<(), UiRenderRejectReason> {
        self.next_dropped.clear();
        self.pages
            .resize_with(input.textures.pages().len(), Page::default);
        for (page, source) in self.pages.iter_mut().zip(input.textures.pages()) {
            page.requests.clear();
            if page.identity != source.identity()
                || page.dimensions != source.dimensions()
                || page.format != source.format()
            {
                page.identity = source.identity();
                page.dimensions = source.dimensions();
                page.format = source.format();
                page.atlas = FontAtlas::new(source.font_atlas_side().unwrap_or(1));
            }
        }
        for batch in input.batches.iter() {
            let index = batch.texture_page as usize;
            let source = &input.textures.pages()[index];
            if source.font_atlas_side().is_none() {
                continue;
            }
            let page = &mut self.pages[index];
            for triangle in input.indices
                [batch.first_index as usize..(batch.first_index + batch.index_count) as usize]
                .as_chunks::<3>()
                .0
                .iter()
            {
                let rect = triangle_rect(input, triangle, source.dimensions())?;
                page.requests.push(rect);
            }
        }
        let sources = input.textures.pages();
        for (index, (page, source)) in self.pages.iter_mut().zip(sources).enumerate() {
            if source.is_glyph_sheet() {
                // Tallest first wastes the least room when a frame nearly fills the page.
                page.requests
                    .sort_unstable_by_key(|rect| (Reverse(rect[3] - rect[1]), *rect));
                page.requests.dedup();
                if page.atlas.prepare_available(&page.requests) > 0 {
                    let missing = |rect: &&FontRect| page.atlas.origin(**rect).is_none();
                    self.next_dropped.extend(
                        page.requests
                            .iter()
                            .filter(missing)
                            .map(|&rect| (index, rect)),
                    );
                }
                continue;
            }
            page.requests.sort_unstable();
            page.requests.dedup();
            if !page.atlas.prepare(&page.requests) {
                return Err(UiRenderRejectReason::InvalidTextureExtent);
            }
        }
        self.vertices.clear();
        self.vertices
            .extend(input.vertices.iter().map(|&source| FontAtlasVertex {
                source,
                atlas_offset: [f32::NAN; 2],
                texture_layer: UNPLACED_LAYER,
            }));
        let locations = input.textures.resident_plan().locations();
        for batch in input.batches.iter() {
            let index = batch.texture_page as usize;
            let source = &input.textures.pages()[index];
            let layer = locations[index].layer;
            let indices = &input.indices
                [batch.first_index as usize..(batch.first_index + batch.index_count) as usize];
            for &vertex in indices {
                let target = &mut self.vertices[vertex as usize].texture_layer;
                if *target != UNPLACED_LAYER && *target != layer {
                    return Err(UiRenderRejectReason::InvalidTextureExtent);
                }
                *target = layer;
            }
            if source.font_atlas_side().is_none() {
                continue;
            }
            let page = &self.pages[index];
            for triangle in indices.as_chunks::<3>().0.iter() {
                let rect = triangle_rect(input, triangle, source.dimensions())?;
                let Some(origin) = page.atlas.origin(rect) else {
                    if !source.is_glyph_sheet() {
                        return Err(UiRenderRejectReason::InvalidTextureExtent);
                    }
                    for &vertex in triangle {
                        collapse(&mut self.vertices[vertex as usize]);
                    }
                    continue;
                };
                for &vertex in triangle {
                    let offset = atlas_offset(origin, rect);
                    let target = &mut self.vertices[vertex as usize].atlas_offset;
                    if !target[0].is_nan() && *target != offset {
                        return Err(UiRenderRejectReason::InvalidTextureExtent);
                    }
                    *target = offset;
                }
            }
        }
        for vertex in &mut self.vertices {
            if vertex.atlas_offset[0].is_nan() {
                vertex.atlas_offset = [0.; 2];
            }
            if vertex.texture_layer == UNPLACED_LAYER {
                vertex.texture_layer = 0;
            }
        }
        for (index, page) in self.pages.iter().enumerate() {
            let source = &input.textures.pages()[index];
            let stride = source.format().bytes_per_texel();
            let uploads = page.atlas.uploads();
            let pad = u32::from(FONT_ATLAS_GUTTER);
            let mut start = 0;
            while start < uploads.len() {
                let first = page.atlas.origin(uploads[start]).unwrap().map(u32::from);
                let origin = [first[0] - pad, first[1] - pad];
                let mut end = start;
                let mut extent = [0; 2];
                while let Some(&rect) = uploads.get(end) {
                    let [x, y] = page.atlas.origin(rect).unwrap().map(u32::from);
                    if y != first[1] {
                        break;
                    }
                    extent[0] = x + u32::from(rect[2] - rect[0]) + pad - origin[0];
                    extent[1] = extent[1].max(u32::from(rect[3] - rect[1]) + 2 * pad);
                    end += 1;
                }
                // Fresh slots are contiguous along a shelf, so the strip cannot erase residents.
                let row_bytes = extent[0] as usize * stride;
                self.scratch.resize(row_bytes * extent[1] as usize, 0);
                self.scratch.fill(0);
                for &rect in &uploads[start..end] {
                    let [x, y] = page.atlas.origin(rect).unwrap().map(u32::from);
                    copy_glyph(
                        source,
                        rect,
                        [x - pad - origin[0], y - pad - origin[1]],
                        row_bytes,
                        &mut self.scratch,
                    );
                }
                write(index, origin, extent, &self.scratch);
                start = end;
            }
        }
        Ok(())
    }

    /// Patches a retained topology given the sorted dirty ranges and every font triangle
    /// touching them. A missing slot, shared-corner conflict or edit outside the upload
    /// ranges leaves the previous GPU mirror intact for the full planner.
    pub fn patch_resident_glyphs(
        &mut self,
        input: &UiRenderInput,
        ranges: &[std::ops::Range<usize>],
        triangles: &[(usize, [u32; 3])],
    ) -> bool {
        self.patch_offsets.clear();
        for &(index, triangle) in triangles {
            if triangle.iter().any(|&i| i as usize >= input.vertices.len()) {
                return false;
            }
            let Some(page) = self.pages.get(index) else {
                return false;
            };
            let Ok(rect) = triangle_rect(input, &triangle, page.dimensions) else {
                return false;
            };
            let Some(origin) = page.atlas.origin(rect) else {
                return false;
            };
            let offset = atlas_offset(origin, rect);
            for vertex in triangle {
                let i = vertex as usize;
                let range = ranges.partition_point(|range| range.end <= i);
                if ranges.get(range).is_some_and(|range| range.start <= i) {
                    self.patch_offsets.push((i, offset));
                } else if self
                    .previous_vertices
                    .get(i)
                    .is_none_or(|v| v.atlas_offset != offset)
                {
                    return false;
                }
            }
        }
        self.patch_offsets.sort_unstable_by_key(|&(index, _)| index);
        if self
            .patch_offsets
            .windows(2)
            .any(|w| w[0].0 == w[1].0 && w[0].1 != w[1].1)
            || !self.patch_vertices(input, ranges)
        {
            return false;
        }
        for &(i, offset) in &self.patch_offsets {
            self.previous_vertices[i].atlas_offset = offset;
        }
        true
    }

    /// Retains the uploaded vertices without allocating for a warmed publication.
    pub fn commit_vertices(&mut self) {
        std::mem::swap(&mut self.vertices, &mut self.previous_vertices);
    }
}

/// Translates source texel coordinates into the resident slot.
fn atlas_offset(origin: [u16; 2], rect: FontRect) -> [f32; 2] {
    [
        (i32::from(origin[0]) - i32::from(rect[0])) as f32,
        (i32::from(origin[1]) - i32::from(rect[1])) as f32,
    ]
}

/// Moves a dropped glyph's corner to the shared point where its triangles cover nothing.
fn collapse(vertex: &mut FontAtlasVertex) {
    vertex.source.position = [0.; 2];
    vertex.source.clip_z = 0.;
    vertex.source.clip_w = 1.;
    vertex.atlas_offset = [0.; 2];
}

/// Covers all samples of one glyph triangle while retaining fractional UVs for remapping.
fn triangle_rect(
    input: &UiRenderInput,
    triangle: &[u32],
    [width, height]: [u32; 2],
) -> Result<FontRect, UiRenderRejectReason> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for &index in triangle {
        let uv = input.vertices[index as usize].uv;
        for axis in 0..2 {
            min[axis] = min[axis].min(uv[axis]);
            max[axis] = max[axis].max(uv[axis]);
        }
    }
    if min[0] < 0.0
        || min[1] < 0.0
        || max[0] > width as f32
        || max[1] > height as f32
        || min[0] >= max[0]
        || min[1] >= max[1]
    {
        return Err(UiRenderRejectReason::InvalidTextureExtent);
    }
    Ok([
        min[0].floor() as u16,
        min[1].floor() as u16,
        max[0].ceil() as u16,
        max[1].ceil() as u16,
    ])
}

/// Copies one glyph and its original sampling neighbors into an admitted upload strip.
fn copy_glyph(
    source: &crate::UiTexturePage,
    rect: FontRect,
    offset: [u32; 2],
    row_bytes: usize,
    target: &mut [u8],
) {
    let [width, height] = source.dimensions();
    let stride = source.format().bytes_per_texel();
    let pixels = source.pixels();
    let pad = u32::from(FONT_ATLAS_GUTTER);
    let extent = [
        u32::from(rect[2] - rect[0]) + 2 * pad,
        u32::from(rect[3] - rect[1]) + 2 * pad,
    ];
    for row in 0..extent[1] {
        let sy = (i64::from(rect[1]) + i64::from(row) - i64::from(pad))
            .clamp(0, i64::from(height - 1)) as usize;
        for col in 0..extent[0] {
            let sx = (i64::from(rect[0]) + i64::from(col) - i64::from(pad))
                .clamp(0, i64::from(width - 1)) as usize;
            let from = (sy * width as usize + sx) * stride;
            let to = (offset[1] + row) as usize * row_bytes + (offset[0] + col) as usize * stride;
            target[to..to + stride].copy_from_slice(&pixels[from..from + stride]);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{UiRenderBatch, UiScissor, UiTextureCatalog, UiTexturePage};

    /// One triangle per page, over three equal pages and a larger one.
    fn input(indices: &[u32]) -> UiRenderInput {
        let page = |side: u32, value: u8| {
            UiTexturePage::owned([side; 2], vec![value; (side * side * 4) as usize].into()).unwrap()
        };
        let vertex = UiRenderVertex {
            position: [0.; 2],
            clip_z: 0.,
            clip_w: 1.,
            uv: [0.; 2],
            color: [255; 4],
            style_flags: 0,
            alpha_cutoff: -1.,
            model_light: 1.,
            overlay_color: [0.; 4],
        };
        UiRenderInput {
            models: Default::default(),
            revision: 1,
            viewport_size: [64; 2],
            safe_area: [0; 4],
            vertices: vec![vertex; 13].into(),
            indices: indices.into(),
            batches: [2, 0, 3, 1]
                .into_iter()
                .zip(0..)
                .map(|(page, batch)| {
                    UiRenderBatch::new(page, UiScissor::new(0, 0, 64, 64), batch * 3, 3, 0)
                })
                .collect(),
            textures: Arc::new(
                UiTextureCatalog::new(vec![page(1, 1), page(1, 2), page(1, 3), page(2, 4)], 4)
                    .unwrap(),
            ),
        }
    }

    /// Every drawn vertex names its page's array layer; an undrawn one stays valid.
    #[test]
    fn vertices_carry_the_layer_of_the_page_that_draws_them() {
        let indices: Vec<u32> = (0..12).collect();
        let mut frame = FontAtlasFrame::default();
        frame
            .prepare(&input(&indices), |_, _, _, _| panic!("no font pages"))
            .unwrap();
        let layers: Vec<_> = frame.vertices.iter().map(|v| v.texture_layer).collect();
        assert_eq!(layers, [2, 2, 2, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0]);
    }

    /// One vertex cannot sample two layers, so such a frame is refused rather than misdrawn.
    #[test]
    fn a_vertex_shared_between_layers_is_rejected() {
        let mut indices: Vec<u32> = (0..12).collect();
        indices[3] = 0;
        assert_eq!(
            FontAtlasFrame::default().prepare(&input(&indices), |_, _, _, _| {}),
            Err(UiRenderRejectReason::InvalidTextureExtent)
        );
    }
}
