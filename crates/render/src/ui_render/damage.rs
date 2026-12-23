//! Conservative pixel damage for a retained UI layer with an unchanged draw topology.

use std::{mem::size_of_val, ops::Range, sync::Arc};

use render_model::{
    MAX_UI_BATCHES, MAX_UI_DRAW_BYTES, MAX_UI_INDICES, MAX_UI_VERTICES, UI_BLEND_ALPHA,
    UI_STYLE_GLINT, UiRenderInput, UiRenderVertex, UiScissor,
};

/// The pixels that must be restored and replayed before retaining the current publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UiDamage {
    Full,
    Unchanged,
    Rect(UiScissor),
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
    plan_segment(previous, current, 0..current.batches.len())
}

/// Finds changed geometry within one alpha segment; animation coverage is prepared separately.
/// Callers restore damage and replay every intersecting batch, including unchanged models, in order.
pub(super) fn plan_segment(
    previous: &UiRenderInput,
    current: &UiRenderInput,
    segment: Range<usize>,
) -> UiDamage {
    if !current.models.is_empty()
        && current.shares_draw_buffers(previous)
        && segment.start <= segment.end
        && segment.end <= current.batches.len()
    {
        return model_damage(previous, current, &segment);
    }
    if previous.viewport_size != current.viewport_size
        || previous.safe_area != current.safe_area
        || !Arc::ptr_eq(&previous.textures, &current.textures)
        || previous.indices != current.indices
        || previous.batches.get(segment.clone()) != current.batches.get(segment.clone())
        || previous.vertices.len() != current.vertices.len()
        || !supported(previous, &segment)
        || !supported(current, &segment)
    {
        return UiDamage::Full;
    }
    let Some(changed) = drawn_vertices(current, &segment)
        .and_then(|drawn| changed_vertices(previous, current, drawn))
    else {
        return UiDamage::Full;
    };
    let mut damage = model_damage(previous, current, &segment);
    if changed.is_empty() {
        return damage;
    }
    // Backdrops draw into the scene, never into a retained layer.
    for batch in current.batches[segment]
        .iter()
        .filter(|batch| batch.world_projection == 0 && !super::backdrop::is_backdrop(batch))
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
            let mut bounds = [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ];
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

/// Includes both retired and incoming model coverage when a palette changes in this segment.
fn model_damage(
    previous: &UiRenderInput,
    current: &UiRenderInput,
    segment: &Range<usize>,
) -> UiDamage {
    let mut damage = UiDamage::Unchanged;
    for pose in current.models.iter().chain(previous.models.iter()) {
        if !current.batches[segment.clone()]
            .iter()
            .any(|batch| batch.isolated_depth_scope == Some(pose.scope))
        {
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
                let mut bounds = [
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                ];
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
                && batch.world_projection == 0
                && batch.blend_mode != UI_BLEND_ALPHA
                && !super::backdrop::is_backdrop(batch))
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
        if !all_supported(new, viewport) {
            return None;
        }
        if bytemuck::cast_slice::<_, u8>(old) == bytemuck::cast_slice::<_, u8>(new) {
            continue;
        }
        if !all_supported(old, viewport) {
            return None;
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
