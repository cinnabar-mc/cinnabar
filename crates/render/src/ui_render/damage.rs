//! Conservative pixel damage for a retained UI layer between two publications.

use std::{mem::size_of_val, ops::Range, sync::Arc};

use render_model::{
    MAX_UI_BATCHES, MAX_UI_DRAW_BYTES, MAX_UI_INDICES, MAX_UI_VERTICES, UI_BLEND_ALPHA,
    UI_STYLE_GLINT, UiRenderBatch, UiRenderInput, UiRenderVertex, UiScissor,
};

/// Bounds no vertex has extended yet, as `[left, top, right, bottom]`.
const NO_BOUNDS: [f64; 4] = [
    f64::INFINITY,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
];

/// Links each resident vertex to every index that references it, including shared corners.
#[derive(Default)]
pub(super) struct VertexUses {
    first: Vec<u32>,
    next: Vec<u32>,
    visited: Vec<u8>,
    generation: u8,
    pub(super) glyph_triangles: Vec<(usize, [u32; 3])>,
}

/// Conservative changes to pixels and batch state for one pair of admitted publications.
pub(super) struct Patch {
    before: std::sync::Weak<UiRenderInput>,
    after: std::sync::Weak<UiRenderInput>,
    pixels: UiDamage,
    added: UiTiles,
    pub(super) glint: bool,
    pub(super) glyph_uv: bool,
    pub(super) backdrop: bool,
}

impl VertexUses {
    /// Rebuild lazily after topology replacement.
    pub(super) fn clear(&mut self) {
        self.first.clear();
    }

    /// Follows only the triangles incident on changed vertices after the initial index build.
    pub(super) fn patch(
        &mut self,
        old: &Arc<UiRenderInput>,
        new: &Arc<UiRenderInput>,
        ranges: &[Range<usize>],
    ) -> Patch {
        if self.first.len() != new.vertices.len() {
            self.first.clear();
            self.first.resize(new.vertices.len(), u32::MAX);
            self.next.clear();
            self.visited.resize(new.indices.len() / 3, 0);
            for (i, &v) in new.indices.iter().enumerate() {
                self.next
                    .push(std::mem::replace(&mut self.first[v as usize], i as u32));
            }
        }
        self.glyph_triangles.clear();
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.visited.fill(0);
            self.generation = 1;
        }
        let mut cached: Option<&UiRenderBatch> = None;
        let mut patch = Patch {
            before: Arc::downgrade(old),
            after: Arc::downgrade(new),
            pixels: UiDamage::Unchanged,
            added: UiTiles::EMPTY,
            glint: false,
            glyph_uv: false,
            backdrop: false,
        };
        if !old.models.is_empty() || !new.models.is_empty() {
            let all = 0..new.batches.len();
            patch.pixels = model_damage((old, &all), (new, &all));
        }
        for v in ranges.iter().cloned().flatten() {
            let mut at = self.first[v];
            while at != u32::MAX {
                let batch = if let Some(batch) = cached.filter(|batch| {
                    at >= batch.first_index && at < batch.first_index + batch.index_count
                }) {
                    batch
                } else {
                    let batch = &new.batches
                        [new.batches.partition_point(|batch| batch.first_index <= at) - 1];
                    cached = Some(batch);
                    batch
                };
                if !batch.index_count.is_multiple_of(3) {
                    patch.pixels = UiDamage::Full;
                    patch.glint = true;
                    patch.backdrop = true;
                }
                let start = at - (at - batch.first_index) % 3;
                if start + 3 <= batch.first_index + batch.index_count {
                    // Complete triangles have disjoint three-index runs, even after a partial batch.
                    let stamp = &mut self.visited[start as usize / 3];
                    if *stamp != self.generation {
                        *stamp = self.generation;
                        let triangle: [u32; 3] = new.indices[start as usize..start as usize + 3]
                            .try_into()
                            .unwrap();
                        let page = batch.texture_page as usize;
                        if new.textures.pages()[page].font_atlas_side().is_some() {
                            self.glyph_triangles.push((page, triangle));
                            patch.glyph_uv |= triangle.iter().any(|&i| {
                                old.vertices[i as usize].uv != new.vertices[i as usize].uv
                            });
                        }
                        patch.include(old, new, batch, triangle);
                    }
                }
                at = self.next[at as usize];
            }
        }
        patch
    }
}

impl Patch {
    /// Includes both footprints, as a single changed corner can move an entire triangle.
    fn include(
        &mut self,
        old: &UiRenderInput,
        new: &UiRenderInput,
        batch: &UiRenderBatch,
        indices: [u32; 3],
    ) {
        self.backdrop |= super::backdrop::is_backdrop(batch);
        if !draws_in_layer(batch) {
            return;
        }
        if batch.blend_mode != UI_BLEND_ALPHA || batch.filter_group.is_some() {
            self.pixels = UiDamage::Full;
            self.glint = true;
            self.added = UiTiles::FULL;
            return;
        }
        for input in [old, new] {
            let vertices = indices.map(|i| &input.vertices[i as usize]);
            self.glint |= vertices.iter().any(|v| v.style_flags & UI_STYLE_GLINT != 0);
            let area = triangle_damage(input, (batch, vertices));
            self.pixels = self.pixels.union(area);
            if vertices
                .iter()
                .any(|v| v.style_flags & render_api::UI_STYLE_MODEL_VERTEX != 0)
            {
                self.added.mark(batch.scissor);
            } else {
                match area {
                    UiDamage::Full => self.added = UiTiles::FULL,
                    UiDamage::Rect(rect) => self.added.mark(rect),
                    UiDamage::Unchanged => {}
                }
            }
        }
    }

    /// Skipped publications and newly allocated layers must use the general damage planner.
    pub(super) fn between(&self, old: &UiRenderInput, new: &UiRenderInput) -> Option<UiDamage> {
        (std::ptr::eq(self.before.as_ptr(), old) && std::ptr::eq(self.after.as_ptr(), new))
            .then_some(self.pixels)
    }

    /// A moved triangle can leave extra occupied tiles until the next full coverage pass.
    pub(super) fn extend(&self, tiles: &mut UiTiles) {
        for (row, extra) in tiles.0.iter_mut().zip(self.added.0) {
            *row |= extra;
        }
    }
}

/// The pixels that must be restored and replayed before retaining the current publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UiDamage {
    Full,
    Unchanged,
    Rect(UiScissor),
}

/// One bit per 64-pixel tile, in row order. Larger views use the full mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct UiTiles([u64; u64::BITS as usize]);

impl UiTiles {
    const SIDE: u32 = u64::BITS;
    pub(super) const FULL: Self = Self([u64::MAX; Self::SIDE as usize]);
    pub(super) const EMPTY: Self = Self([0; Self::SIDE as usize]);

    /// Covers every alpha segment of an admitted publication, including unchanged pixels.
    pub(super) fn coverage(input: &UiRenderInput) -> Self {
        if input
            .viewport_size
            .iter()
            .any(|&n| n > Self::SIDE * Self::SIDE)
            || input.batches.iter().any(|batch| {
                !batch.first_index.is_multiple_of(3)
                    || !batch.index_count.is_multiple_of(3)
                    || super::filter::filtered(batch)
                    || super::backdrop::is_backdrop(batch)
            })
        {
            return Self::FULL;
        }
        let mut tiles = Self::EMPTY;
        for batch in input.batches.iter() {
            if !draws_in_layer(batch) || batch.blend_mode == render_model::UI_BLEND_INVERT {
                continue;
            }
            for vertices in batch_triangles(input, batch) {
                // The scissor bounds every pose, so palette-only updates keep the same mask.
                let posed = vertices
                    .iter()
                    .any(|v| v.style_flags & render_api::UI_STYLE_MODEL_VERTEX != 0);
                let rect = if posed {
                    batch.scissor
                } else {
                    match projected_damage(input, batch, vertices) {
                        UiDamage::Full => return Self::FULL,
                        UiDamage::Unchanged => continue,
                        UiDamage::Rect(rect) => rect,
                    }
                };
                if rect.x == 0 && rect.y == 0 && [rect.width, rect.height] == input.viewport_size {
                    return Self::FULL;
                }
                tiles.mark(rect);
                if rect == batch.scissor {
                    break;
                }
            }
        }
        tiles
    }

    /// Marks a nonempty half-open rectangle, clipping model bounds at the grid edges.
    pub(super) fn mark(&mut self, rect: UiScissor) {
        let first = rect.x / Self::SIDE;
        let top = rect.y / Self::SIDE;
        if first >= Self::SIDE || top >= Self::SIDE {
            return;
        }
        let last = (rect.x.saturating_add(rect.width - 1) / Self::SIDE).min(Self::SIDE - 1);
        let bottom = (rect.y.saturating_add(rect.height - 1) / Self::SIDE).min(Self::SIDE - 1);
        let bits = (u64::MAX << first) & (u64::MAX >> (Self::SIDE - 1 - last));
        for row in &mut self.0[top as usize..=bottom as usize] {
            *row |= bits.to_le();
        }
    }

    /// The uniform mask is followed by one four-byte instance per horizontal run.
    /// Alternating bits produce the maximum of 32 runs on each of 64 rows.
    pub(super) const BUFFER_BYTES: u64 = size_of::<Self>() as u64
        + (Self::SIDE * (Self::SIDE / 2)) as u64 * size_of::<[u8; 4]>() as u64;

    /// Converts occupied tiles into nonoverlapping half-open spans on coverage changes only.
    pub(super) fn sparse_spans(&self, extent: [u32; 2]) -> Option<Vec<[u8; 4]>> {
        self.tile_spans(extent, false)
    }

    /// Dense HUDs use full-width spans only on rows with possible coverage.
    pub(super) fn direct_spans(&self, extent: [u32; 2]) -> Option<Vec<[u8; 4]>> {
        self.tile_spans(extent, true)
    }

    /// Above the sparse threshold only the direct draw needs full-width spans.
    fn tile_spans(&self, extent: [u32; 2], dense: bool) -> Option<Vec<[u8; 4]>> {
        let [cols, rows] = extent.map(|n| n.div_ceil(Self::SIDE));
        if cols == 0 || rows == 0 || cols > Self::SIDE || rows > Self::SIDE {
            return None;
        }
        let occupied = self.0.iter().map(|row| row.count_ones()).sum::<u32>();
        if occupied * 100 > cols * rows * 35 {
            let mask = u64::MAX >> (Self::SIDE - cols);
            return dense.then(|| {
                (0..rows)
                    .filter(|&y| u64::from_le(self.0[y as usize]) & mask != 0)
                    .map(|y| [0, cols as u8, y as u8, 0])
                    .collect()
            });
        }
        let mut spans = Vec::with_capacity(occupied as usize);
        for (y, row) in self.0[..rows as usize].iter().enumerate() {
            let mut bits = u64::from_le(*row) & (u64::MAX >> (Self::SIDE - cols));
            while bits != 0 {
                let start = bits.trailing_zeros();
                let end = start + (bits >> start).trailing_ones();
                spans.push([start as u8, end as u8, y as u8, 0]);
                bits &= u64::MAX.checked_shl(end).unwrap_or_default();
            }
        }
        Some(spans)
    }

    /// Pairs of rows form the composite uniform's 16-byte vectors.
    pub(super) fn bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.0)
    }
}

impl UiDamage {
    /// Pixel rectangles are valid only under the publication's unmodified full-target projection.
    pub(super) fn for_projection(self, full_target: bool) -> Self {
        if !full_target && matches!(self, Self::Rect(_)) {
            Self::Full
        } else {
            self
        }
    }

    /// Combines geometry and animation coverage without losing either restore requirement.
    pub(super) fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Full, _) | (_, Self::Full) => Self::Full,
            (Self::Unchanged, damage) | (damage, Self::Unchanged) => damage,
            (Self::Rect(a), Self::Rect(b)) => Self::Rect(union(a, b)),
        }
    }
}

/// Plans the historical whole-alpha-layer path used by the raster parity fixtures.
#[cfg(test)]
pub(super) fn plan(previous: &UiRenderInput, current: &UiRenderInput) -> UiDamage {
    if previous
        .batches
        .iter()
        .chain(current.batches.iter())
        .any(|batch| batch.world_projection != 0)
    {
        return UiDamage::Full;
    }
    plan_layer(
        (previous, 0..previous.batches.len()),
        (current, 0..current.batches.len()),
    )
}

/// [`plan_layer`] for a segment of the same batches in both publications.
#[cfg(test)]
pub(super) fn plan_segment(
    previous: &UiRenderInput,
    current: &UiRenderInput,
    segment: Range<usize>,
) -> UiDamage {
    plan_layer((previous, segment.clone()), (current, segment))
}

/// Finds what changed between the alpha segment a layer holds of one publication and the segment
/// it now draws of another; animation coverage is prepared separately. Callers restore damage and
/// replay every intersecting batch, including unchanged models, in order.
pub(super) fn plan_layer(
    (previous, held): (&UiRenderInput, Range<usize>),
    (current, segment): (&UiRenderInput, Range<usize>),
) -> UiDamage {
    if !current.models.is_empty()
        && held == segment
        && current.shares_draw_buffers(previous)
        && segment.start <= segment.end
        && segment.end <= current.batches.len()
    {
        return model_damage((previous, &held), (current, &segment));
    }
    let resized = held != segment
        || previous.batches.len() != current.batches.len()
        || previous.indices.len() != current.indices.len()
        || previous.vertices.len() != current.vertices.len();
    if previous.viewport_size != current.viewport_size
        || previous.safe_area != current.safe_area
        || !Arc::ptr_eq(&previous.textures, &current.textures)
        || (!resized
            && (previous.indices != current.indices
                || previous.batches.get(segment.clone()) != current.batches.get(segment.clone())))
        || !supported(previous, &held)
        || !supported(current, &segment)
    {
        return UiDamage::Full;
    }
    if resized {
        return resized_damage((previous, &held), (current, &segment));
    }
    let Some(changed) = drawn_vertices(current, &segment)
        .and_then(|drawn| changed_vertices(previous, current, drawn))
    else {
        return UiDamage::Full;
    };
    let mut damage = model_damage((previous, &held), (current, &segment));
    if changed.is_empty() {
        return damage;
    }
    for batch in current.batches[segment]
        .iter()
        .filter(|batch| draws_in_layer(batch))
    {
        let start = batch.first_index as usize;
        let end = start + batch.index_count as usize;
        for triangle in current.indices[start..end].as_chunks::<3>().0 {
            if triangle
                .iter()
                .all(|&index| !changed.contains(&(index as usize)))
                || triangle.iter().all(|&index| {
                    bytemuck::bytes_of(&previous.vertices[index as usize])
                        == bytemuck::bytes_of(&current.vertices[index as usize])
                })
            {
                continue;
            }
            if triangle.iter().any(|&index| {
                (previous.vertices[index as usize].style_flags
                    | current.vertices[index as usize].style_flags)
                    & render_api::UI_STYLE_MODEL_VERTEX
                    != 0
            }) {
                if triangle.iter().any(|&index| {
                    (previous.vertices[index as usize].style_flags
                        ^ current.vertices[index as usize].style_flags)
                        & render_api::UI_STYLE_MODEL_VERTEX
                        != 0
                }) {
                    return UiDamage::Full;
                }
                for input in [previous, current] {
                    if let Some(pose) = input
                        .models
                        .iter()
                        .find(|pose| Some(pose.scope) == batch.isolated_depth_scope)
                    {
                        damage = damage.union(UiDamage::Rect(pose.bounds));
                    }
                }
                continue;
            }
            let mut bounds = NO_BOUNDS;
            for input in [previous, current] {
                for &index in triangle {
                    let vertex = &input.vertices[index as usize];
                    include_vertex(&mut bounds, vertex);
                }
            }
            if let Some(rect) = clipped(bounds, batch.scissor, current.viewport_size) {
                damage = damage.union(UiDamage::Rect(rect));
            }
        }
    }
    damage
}

/// A publication and the batches one layer draws of it.
type Drawn<'a> = (&'a UiRenderInput, &'a Range<usize>);

/// A drawn triangle and the batch whose state it draws under.
type Triangle<'a> = (&'a UiRenderBatch, [&'a UiRenderVertex; 3]);

/// Whether a batch draws into a retained layer; backdrops and world UI draw into the scene.
fn draws_in_layer(batch: &UiRenderBatch) -> bool {
    batch.world_projection == 0 && !super::backdrop::is_backdrop(batch)
}

/// Bounds the change between segments whose draw lists differ in length: the old and new coverage
/// of the triangles between the leading and trailing ones both draw alike. Those draw in the same
/// order and state, so pixels outside that coverage hold.
fn resized_damage(old: Drawn<'_>, new: Drawn<'_>) -> UiDamage {
    let (previous, current) = (old.0, new.0);
    if drawn_vertices(previous, old.1).is_none()
        || !drawn_vertices(current, new.1)
            .is_some_and(|drawn| all_supported(&current.vertices[drawn], current.viewport_size))
    {
        return UiDamage::Full;
    }
    let mut damage = model_damage(old, new);
    let (mut old, mut new) = (triangles(old), triangles(new));
    let leading = old
        .clone()
        .zip(new.clone())
        .take_while(|(old, new)| draws_alike(*old, *new))
        .count();
    for _ in 0..leading {
        old.next();
        new.next();
    }
    let trailing = old
        .clone()
        .rev()
        .zip(new.clone().rev())
        .take_while(|(old, new)| draws_alike(*old, *new))
        .count();
    for _ in 0..trailing {
        old.next_back();
        new.next_back();
    }
    for triangle in old {
        damage = damage.union(triangle_damage(previous, triangle));
    }
    for triangle in new {
        damage = damage.union(triangle_damage(current, triangle));
    }
    damage
}

/// The triangles a segment with in-range indices draws into its layer, in draw order.
fn triangles<'a>(
    (input, segment): Drawn<'a>,
) -> impl DoubleEndedIterator<Item = Triangle<'a>> + Clone {
    input.batches[segment.clone()]
        .iter()
        .filter(|batch| draws_in_layer(batch))
        .flat_map(move |batch| batch_triangles(input, batch).map(move |vertices| (batch, vertices)))
}

/// Complete triangles in a batch whose index and vertex ranges passed admission.
fn batch_triangles<'a>(
    input: &'a UiRenderInput,
    batch: &UiRenderBatch,
) -> impl DoubleEndedIterator<Item = [&'a UiRenderVertex; 3]> + Clone {
    let start = batch.first_index as usize;
    input.indices[start..start + batch.index_count as usize]
        .as_chunks::<3>()
        .0
        .iter()
        .map(move |triangle| triangle.map(|index| &input.vertices[index as usize]))
}

/// Whether two triangles draw the same pixels, wherever their buffers place them.
fn draws_alike((old_batch, old): Triangle<'_>, (new_batch, new): Triangle<'_>) -> bool {
    let new_state = UiRenderBatch {
        first_index: old_batch.first_index,
        index_count: old_batch.index_count,
        ..*new_batch
    };
    *old_batch == new_state
        && old
            .iter()
            .zip(new)
            .all(|(old, new)| bytemuck::bytes_of(*old) == bytemuck::bytes_of(new))
}

/// What one triangle of `input` covers, or [`UiDamage::Full`] when nothing bounds it.
fn triangle_damage(input: &UiRenderInput, (batch, vertices): Triangle<'_>) -> UiDamage {
    let posed =
        |vertex: &&UiRenderVertex| vertex.style_flags & render_api::UI_STYLE_MODEL_VERTEX != 0;
    if vertices.iter().any(posed) {
        let pose = input
            .models
            .iter()
            .find(|pose| Some(pose.scope) == batch.isolated_depth_scope)
            .filter(|_| vertices.iter().all(posed));
        return match pose {
            Some(pose) if pose.bounds.width == 0 || pose.bounds.height == 0 => UiDamage::Unchanged,
            Some(pose) => UiDamage::Rect(pose.bounds),
            None => UiDamage::Full,
        };
    }
    projected_damage(input, batch, vertices)
}

/// Coverage of screen-space vertices without a model palette.
fn projected_damage(
    input: &UiRenderInput,
    batch: &UiRenderBatch,
    vertices: [&UiRenderVertex; 3],
) -> UiDamage {
    let mut bounds = NO_BOUNDS;
    for vertex in vertices {
        if !supported_vertex(vertex, input.viewport_size) {
            return UiDamage::Full;
        }
        include_vertex(&mut bounds, vertex);
    }
    clipped(bounds, batch.scissor, input.viewport_size).map_or(UiDamage::Unchanged, UiDamage::Rect)
}

/// Includes both retired and incoming model coverage when a palette changes in either segment.
fn model_damage(old: Drawn<'_>, new: Drawn<'_>) -> UiDamage {
    let (previous, current) = (old.0, new.0);
    let draws = |(input, segment): Drawn<'_>, scope| {
        input.batches[segment.clone()]
            .iter()
            .any(|batch| batch.isolated_depth_scope == Some(scope))
    };
    let mut damage = UiDamage::Unchanged;
    for pose in current.models.iter().chain(previous.models.iter()) {
        if !draws(new, pose.scope) && !draws(old, pose.scope) {
            continue;
        }
        let old = previous.models.iter().find(|old| old.scope == pose.scope);
        let new = current.models.iter().find(|new| new.scope == pose.scope);
        if old != new && pose.bounds.width != 0 && pose.bounds.height != 0 {
            damage = damage.union(UiDamage::Rect(pose.bounds));
        }
    }
    damage
}

/// Refreshes existing glint coverage from model bounds without visiting resident model vertices.
pub(super) fn update_model_animation_damage(input: &UiRenderInput, damage: &mut [UiDamage]) {
    for (batch, damage) in input.batches.iter().zip(damage) {
        if *damage != UiDamage::Unchanged
            && let Some(pose) = input
                .models
                .iter()
                .find(|pose| Some(pose.scope) == batch.isolated_depth_scope)
        {
            *damage = UiDamage::Rect(pose.bounds);
        }
    }
}

/// Precomputes glint triangles once on admission; clocks and glint texture/settings changes
/// damage these same pixels even when the accepted publication and geometry stay unchanged.
pub(super) fn animated_batches(input: &UiRenderInput) -> Vec<UiDamage> {
    input
        .batches
        .iter()
        .map(|batch| {
            if batch.world_projection != 0 || batch.blend_mode != UI_BLEND_ALPHA {
                return UiDamage::Unchanged;
            }
            let Some(end) = batch.first_index.checked_add(batch.index_count) else {
                return UiDamage::Full;
            };
            let Some(indices) = input.indices.get(batch.first_index as usize..end as usize) else {
                return UiDamage::Full;
            };
            if !indices.len().is_multiple_of(3) {
                return UiDamage::Full;
            }
            let mut damage = UiDamage::Unchanged;
            for triangle in indices.as_chunks::<3>().0 {
                let vertices = triangle.map(|index| input.vertices.get(index as usize));
                if vertices.iter().any(|vertex| vertex.is_none()) {
                    return UiDamage::Full;
                }
                let vertices = vertices.map(Option::unwrap);
                if !vertices
                    .iter()
                    .any(|vertex| vertex.style_flags & UI_STYLE_GLINT != 0)
                {
                    continue;
                }
                if vertices
                    .iter()
                    .any(|vertex| vertex.style_flags & render_api::UI_STYLE_MODEL_VERTEX != 0)
                {
                    let Some(pose) = input
                        .models
                        .iter()
                        .find(|pose| Some(pose.scope) == batch.isolated_depth_scope)
                    else {
                        return UiDamage::Full;
                    };
                    damage = damage.union(UiDamage::Rect(pose.bounds));
                    continue;
                }
                if vertices
                    .iter()
                    .any(|vertex| !supported_vertex(vertex, input.viewport_size))
                    || batch.scissor.x.checked_add(batch.scissor.width).is_none()
                    || batch.scissor.y.checked_add(batch.scissor.height).is_none()
                {
                    return UiDamage::Full;
                }
                let mut bounds = NO_BOUNDS;
                for vertex in vertices {
                    include_vertex(&mut bounds, vertex);
                }
                if let Some(rect) = clipped(bounds, batch.scissor, input.viewport_size) {
                    damage = damage.union(UiDamage::Rect(rect));
                }
            }
            damage
        })
        .collect()
}

/// Rejects inputs whose limits, scissors or ordered depth lifetimes cannot be bounded safely;
/// [`changed_vertices`] checks the vertices.
fn supported(input: &UiRenderInput, segment: &Range<usize>) -> bool {
    let [width, height] = input.viewport_size;
    if segment.start > segment.end
        || segment.end > input.batches.len()
        || width == 0
        || height == 0
        || input.vertices.len() > MAX_UI_VERTICES
        || input.indices.len() > MAX_UI_INDICES
        || input.batches.len() > MAX_UI_BATCHES
        || size_of_val(input.vertices.as_ref())
            + size_of_val(input.indices.as_ref())
            + size_of_val(input.batches.as_ref())
            > MAX_UI_DRAW_BYTES
        || input.safe_area[0]
            .checked_add(input.safe_area[2])
            .is_none_or(|sum| sum > width)
        || input.safe_area[1]
            .checked_add(input.safe_area[3])
            .is_none_or(|sum| sum > height)
    {
        return false;
    }
    let mut end = 0;
    let mut scope = None;
    for (index, batch) in input.batches.iter().enumerate() {
        let scissor = batch.scissor;
        if batch.first_index as usize != end
            || batch.index_count == 0
            || !batch.index_count.is_multiple_of(3)
            || batch.texture_page as usize >= input.textures.pages().len()
            || (segment.contains(&index)
                && draws_in_layer(batch)
                && (batch.blend_mode != UI_BLEND_ALPHA || batch.filter_group.is_some()))
            || batch.depth_test > 1
            || batch.depth_write > 1
            || ((batch.depth_test != 0 || batch.depth_write != 0)
                && batch.isolated_depth_scope.is_none())
            || scissor.width == 0
            || scissor.height == 0
            || scissor
                .x
                .checked_add(scissor.width)
                .is_none_or(|right| right > width)
            || scissor
                .y
                .checked_add(scissor.height)
                .is_none_or(|bottom| bottom > height)
        {
            return false;
        }
        if batch.isolated_depth_scope != scope {
            scope = batch.isolated_depth_scope;
            if scope.is_some()
                && input.batches[..index]
                    .iter()
                    .any(|earlier| earlier.isolated_depth_scope == scope)
            {
                return false;
            }
        }
        let Some(next) = end.checked_add(batch.index_count as usize) else {
            return false;
        };
        if next > input.indices.len() {
            return false;
        }
        end = next;
    }
    end == input.indices.len()
}

/// The span of vertices a supported `segment` draws, or none when an index has no vertex.
fn drawn_vertices(input: &UiRenderInput, segment: &Range<usize>) -> Option<Range<usize>> {
    let batches = &input.batches[segment.clone()];
    let (Some(first), Some(last)) = (batches.first(), batches.last()) else {
        return Some(0..0);
    };
    let indices = &input.indices
        [first.first_index as usize..last.first_index as usize + last.index_count as usize];
    let (low, high) = indices.iter().fold((u32::MAX, 0), |(low, high), &index| {
        (low.min(index), high.max(index))
    });
    ((high as usize) < input.vertices.len()).then(|| low as usize..high as usize + 1)
}

/// The span of `drawn` vertices that differ, empty when none do, or none when either input has
/// one whose shader coverage cannot be bounded. Shared and equal vertices are checked once.
fn changed_vertices(
    previous: &UiRenderInput,
    current: &UiRenderInput,
    drawn: Range<usize>,
) -> Option<Range<usize>> {
    const CHUNK: usize = 64;
    let viewport = current.viewport_size;
    let (old, new) = (
        &previous.vertices[drawn.clone()],
        &current.vertices[drawn.clone()],
    );
    let mut changed = 0..0;
    for (chunk, (old, new)) in old.chunks(CHUNK).zip(new.chunks(CHUNK)).enumerate() {
        let equal = bytemuck::cast_slice::<_, u8>(old) == bytemuck::cast_slice::<_, u8>(new);
        // Uncertified inputs can share invalid coordinates, even in byte-identical runs.
        if !all_supported(new, viewport) || (!equal && !all_supported(old, viewport)) {
            return None;
        }
        if equal {
            continue;
        }
        let start = drawn.start + chunk * CHUNK;
        if changed.is_empty() {
            changed.start = start;
        }
        changed.end = start + new.len();
    }
    Some(changed)
}

/// Whether every vertex is supported, trying the branch-free test of ordinary ones first.
fn all_supported(vertices: &[UiRenderVertex], viewport: [u32; 2]) -> bool {
    vertices
        .iter()
        .fold(true, |plain, vertex| plain & plainly_supported(vertex))
        || vertices
            .iter()
            .all(|vertex| supported_vertex(vertex, viewport))
}

/// A sufficient test for [`supported_vertex`] under any viewport: W is at least one and small,
/// and each position is zero or far from both the subnormal and the binary16 limits, so no
/// quotient or difference can overflow or become subnormal.
fn plainly_supported(vertex: &UiRenderVertex) -> bool {
    let [x, y] = vertex.position;
    let [u, v] = vertex.uv;
    let [r, g, b, a] = vertex.overlay_color;
    let coordinate =
        |value: f32| (value == 0.0) | ((value.abs() >= 1.0e-20) & (value.abs() < 65_520.0));
    let finite = [
        vertex.clip_z,
        u,
        v,
        vertex.alpha_cutoff,
        vertex.model_light,
        r,
        g,
        b,
        a,
    ]
    .iter()
    .fold(true, |finite, value| finite & value.is_finite());
    finite
        & (vertex.clip_w >= 1.0)
        & (vertex.clip_w <= 65_536.0)
        & (vertex.alpha_cutoff <= 1.0)
        & (vertex.model_light >= 0.0)
        & coordinate(x)
        & coordinate(y)
}

/// Positive homogeneous W bounds clipped triangles by their projected vertices.
fn supported_vertex(vertex: &UiRenderVertex, viewport: [u32; 2]) -> bool {
    vertex.clip_w.is_normal()
        && vertex.clip_w > 0.0
        && vertex.clip_z.is_finite()
        && (vertex.clip_z / vertex.clip_w).is_finite()
        && vertex.uv.iter().all(|value| value.is_finite())
        && vertex.alpha_cutoff.is_finite()
        && vertex.alpha_cutoff <= 1.0
        && vertex.model_light.is_finite()
        && vertex.model_light >= 0.0
        && vertex.overlay_color.iter().all(|value| value.is_finite())
        && (0..2).all(|axis| {
            let position = vertex.position[axis];
            let scaled = position / viewport[axis] as f32;
            let clip = scaled * 2.0 - vertex.clip_w;
            // Binary16 rounds its upper midpoint and larger magnitudes to infinity.
            let finite_xy = vertex.style_flags & render_api::UI_STYLE_HALF_FLOAT_XY == 0
                || position.abs() < 65_520.0;
            // Shaders may flush subnormal inputs or intermediates to zero.
            finite_xy
                && (position == 0.0 || (position.is_normal() && scaled.is_normal()))
                && (clip == 0.0 || clip.is_normal())
                && (position / vertex.clip_w).is_finite()
                && (clip / vertex.clip_w).is_finite()
        })
}

/// Includes binary16 rounding error before dividing the shader's coordinates by W.
fn include_vertex(bounds: &mut [f64; 4], vertex: &UiRenderVertex) {
    for axis in 0..2 {
        let position = f64::from(vertex.position[axis]);
        let error = if vertex.style_flags & render_api::UI_STYLE_HALF_FLOAT_XY != 0 {
            // Half a normal ULP is at most |position| / 2048; subnormals use 2^-25.
            (position.abs() / 2048.0).max(1.0 / 33_554_432.0)
        } else {
            0.0
        };
        let w = f64::from(vertex.clip_w);
        bounds[axis] = bounds[axis].min((position - error) / w);
        bounds[axis + 2] = bounds[axis + 2].max((position + error) / w);
    }
}

/// Adds a pixel for shader projection rounding, then clips outward-rounded coverage.
fn clipped(bounds: [f64; 4], scissor: UiScissor, viewport: [u32; 2]) -> Option<UiScissor> {
    let left = (bounds[0].floor() - 1.0).max(f64::from(scissor.x)).max(0.0);
    let top = (bounds[1].floor() - 1.0).max(f64::from(scissor.y)).max(0.0);
    let right = (bounds[2].ceil() + 1.0)
        .min(f64::from(scissor.x + scissor.width))
        .min(f64::from(viewport[0]));
    let bottom = (bounds[3].ceil() + 1.0)
        .min(f64::from(scissor.y + scissor.height))
        .min(f64::from(viewport[1]));
    (left < right && top < bottom).then(|| {
        UiScissor::new(
            left as u32,
            top as u32,
            right as u32 - left as u32,
            bottom as u32 - top as u32,
        )
    })
}

/// Unites already clipped rectangles without losing pixels between separate changes.
fn union(a: UiScissor, b: UiScissor) -> UiScissor {
    let left = a.x.min(b.x);
    let top = a.y.min(b.y);
    let right = (a.x + a.width).max(b.x + b.width);
    let bottom = (a.y + a.height).max(b.y + b.height);
    UiScissor::new(left, top, right - left, bottom - top)
}

#[cfg(test)]
#[path = "damage/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "damage/raster_tests.rs"]
mod raster_tests;

#[test]
fn dense_hud_skips_empty_rows_and_preserves_the_last_partial_row() {
    let mut tiles = UiTiles::EMPTY;
    tiles.mark(UiScissor::new(0, 0, 640, 64));
    tiles.mark(UiScissor::new(639, 128, 1, 1));
    assert_eq!(tiles.sparse_spans([640, 129]), None);
    assert_eq!(
        tiles.direct_spans([640, 129]).unwrap(),
        [[0, 10, 0, 0], [0, 10, 2, 0]]
    );
}
