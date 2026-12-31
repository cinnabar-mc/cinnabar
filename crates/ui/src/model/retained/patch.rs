//! Vertex-only updates for leaves whose batch, clip and index stream stay fixed.

use super::{Range, UiNode, UiRect, UiVertex, UiVisual, is_empty};

/// Coalesce neighbouring kept nodes even when a preceding layer changed length.
pub(super) fn keep(runs: &mut Vec<(Range<usize>, usize)>, start: usize, old: &Range<usize>) {
    if old.is_empty() {
        return;
    }
    if let Some((range, source)) = runs.last_mut()
        && range.end == start
        && *source + range.len() == old.start
    {
        range.end += old.len();
    } else {
        runs.push((start..start + old.len(), old.start));
    }
}

/// Patch a leaf after layout. The caller checked shape, including projection and viewport clip,
/// and excluded inherited motion. Compute corners from the new bounds to avoid rounding drift.
pub(super) fn apply(old: &UiNode, new: &UiNode, bounds: UiRect, vertices: &mut [UiVertex]) -> bool {
    if vertices.is_empty()
        || new.world_projection.is_some()
        || new.transform != old.transform
        || new.filter_group != old.filter_group
    {
        return false;
    }
    let (color, uv) = match (&old.visual, &new.visual) {
        (
            UiVisual::Text {
                layout: a,
                color: before,
                shadow: sa,
            },
            UiVisual::Text {
                layout: b,
                color,
                shadow: sb,
            },
        ) if old.bounds == new.bounds
            && sa == sb
            && before[..3] == color[..3]
            && !b.obfuscated()
            && a == b =>
        {
            // Formatting, shadows and private-use glyphs replace RGB but preserve alpha.
            for vertex in vertices {
                vertex.color[3] = color[3];
            }
            return true;
        }
        (
            UiVisual::Solid {
                texture_page: a, ..
            },
            UiVisual::Solid {
                texture_page: b,
                color,
            },
        ) if a == b => (*color, None),
        (
            UiVisual::Sprite {
                texture_page: a, ..
            },
            UiVisual::Sprite {
                texture_page: b,
                uv,
                color,
            },
        )
        | (
            UiVisual::GlintSprite {
                texture_page: a, ..
            },
            UiVisual::GlintSprite {
                texture_page: b,
                uv,
                color,
            },
        )
        | (
            UiVisual::RgbCoverageSprite {
                texture_page: a, ..
            },
            UiVisual::RgbCoverageSprite {
                texture_page: b,
                uv,
                color,
            },
        ) if a == b => (*color, Some(uv.map(f32::from))),
        (
            UiVisual::StyledSprite {
                texture_page: a,
                style: sa,
                ..
            },
            UiVisual::StyledSprite {
                texture_page: b,
                uv,
                style: sb,
                color,
            },
        ) if a == b && sa == sb => (*color, Some(*uv)),
        (
            UiVisual::InvertedSprite {
                texture_page: a, ..
            },
            UiVisual::InvertedSprite {
                texture_page: b,
                uv,
            },
        ) if a == b => ([255; 4], Some(uv.map(f32::from))),
        _ => return false,
    };
    // A matching transform preserves a label's positions above. Sprite corners
    // below are recomputed in untransformed coordinates.
    if new.transform.is_some() || is_empty(bounds) || vertices.len() != 4 {
        return false;
    }
    if let Some([u0, v0, u1, v1]) = uv {
        vertices[0].uv = [u0, v0];
        vertices[1].uv = [u1, v0];
        vertices[2].uv = [u1, v1];
        vertices[3].uv = [u0, v1];
    }
    let (left, top) = (bounds.min().x(), bounds.min().y());
    let (right, bottom) = (bounds.max().x(), bounds.max().y());
    let corners = [[left, top], [right, top], [right, bottom], [left, bottom]];
    for (vertex, position) in vertices.iter_mut().zip(corners) {
        vertex.position = position;
        vertex.color = color;
    }
    true
}
