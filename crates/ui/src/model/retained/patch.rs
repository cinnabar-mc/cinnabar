//! Vertex-only updates for leaves whose batch, clip and index stream stay fixed.

use super::{Range, UiNode, UiRect, UiVertex, UiVisual, is_empty};

/// Update a complete glyph stream in draw order. If a glyph switches atlas
/// pages, the caller replaces this entire node with a fresh emission.
pub(super) fn reroll(
    node: &UiNode,
    runs: &[super::UiDrawBatch],
    vertices: &mut [UiVertex],
    effects: super::TextEffects<'_>,
) -> bool {
    let (layout, shadow) = match &node.visual {
        UiVisual::Text { layout, shadow, .. } | UiVisual::RotatedText { layout, shadow, .. } => {
            (layout, shadow)
        }
        _ => return false,
    };
    if vertices.is_empty() || layout.glyphs().len() > vertices.len() / (4 * shadow.passes()) {
        return false;
    }
    let quads = layout
        .glyphs()
        .iter()
        .map(|glyph| 1 + usize::from(glyph.style.bold))
        .sum::<usize>();
    if vertices.len() != quads * 4 * shadow.passes() {
        return false;
    }
    let mut batches = runs.iter().peekable();
    let mut index = 0;
    let mut stream = vertices.chunks_exact_mut(4);
    for _ in 0..shadow.passes() {
        for (slot, glyph) in layout.glyphs().iter().enumerate() {
            let copies = 1 + usize::from(glyph.style.bold);
            if glyph.style.obfuscated {
                let (page, uv) = effects.glyph_raster(glyph, slot, layout.id());
                while batches
                    .next_if(|batch| batch.index_range.end <= index)
                    .is_some()
                {}
                if batches
                    .peek()
                    .is_none_or(|batch| batch.texture_page != page)
                {
                    return false;
                }
                for quad in stream.by_ref().take(copies) {
                    set_uv(quad, uv.map(f32::from));
                }
            } else {
                let _ = stream.nth(copies - 1);
            }
            index += 6 * copies as u32;
        }
    }
    true
}

/// Replace the atlas corners in the same winding as quad emission.
fn set_uv(vertices: &mut [UiVertex], [u0, v0, u1, v1]: [f32; 4]) {
    vertices[0].uv = [u0, v0];
    vertices[1].uv = [u1, v0];
    vertices[2].uv = [u1, v1];
    vertices[3].uv = [u0, v1];
}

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
pub(super) fn apply(
    old: &UiNode,
    new: &UiNode,
    bounds: UiRect,
    vertices: &mut [UiVertex],
    effects: super::TextEffects<'_>,
    scale: f32,
) -> bool {
    if vertices.is_empty() || new.world_projection.is_some() || new.filter_group != old.filter_group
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
            && old.transform == new.transform
            && sa == sb
            && !a.obfuscated()
            && !b.obfuscated() =>
        {
            if before[..3] == color[..3] && a == b {
                for vertex in vertices {
                    vertex.color[3] = color[3];
                }
                return true;
            }
            // A clipped or truncated run needs the ordinary glyph iterator. Require
            // one complete stream per pass before indexing vertices by glyph.
            if a.key().scale_1024 != b.key().scale_1024
                || a.key().wrap != b.key().wrap
                || a.glyphs().len() != b.glyphs().len()
                || b.glyphs().len() > vertices.len() / (4 * sb.passes())
            {
                return false;
            }
            let mut quads = 0;
            for (left, right) in a.glyphs().iter().zip(b.glyphs()) {
                if left.bounds_64 != right.bounds_64
                    || left.page != right.page
                    || left.pen_64 != right.pen_64
                    || left.style.bold != right.style.bold
                    || left.style.italic != right.style.italic
                    || left.linear_sampling != right.linear_sampling
                    || left.rendering != right.rendering
                {
                    return false;
                }
                quads += 1 + usize::from(right.style.bold);
            }
            if vertices.len() != quads * 4 * sb.passes() {
                return false;
            }
            let mut stream = vertices.chunks_exact_mut(4);
            for pass in 0..sb.passes() {
                for glyph in b.glyphs() {
                    let tint = effects.glyph_color(glyph, *color, pass + 1 < sb.passes());
                    for quad in stream.by_ref().take(1 + usize::from(glyph.style.bold)) {
                        set_uv(quad, glyph.uv.map(f32::from));
                        for vertex in quad {
                            vertex.color = tint;
                        }
                    }
                }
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
            UiVisual::RepeatedSprite {
                texture_page: a,
                style: sa,
                ..
            },
            UiVisual::RepeatedSprite {
                texture_page: b,
                tile_uv,
                style: sb,
                color,
                ..
            },
        ) if a == b && sa == sb => (*color, Some(*tile_uv)),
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
    if is_empty(bounds) || vertices.len() != 4 {
        return false;
    }
    // Tile coordinates and the animated atlas region occupy separate vertex fields.
    if let UiVisual::RepeatedSprite { source, .. } = &new.visual {
        for vertex in &mut *vertices {
            vertex.overlay_color = *source;
        }
    }
    if let Some(uv) = uv {
        set_uv(vertices, uv);
    }
    let (left, top) = (bounds.min().x(), bounds.min().y());
    let (right, bottom) = (bounds.max().x(), bounds.max().y());
    let corners = [[left, top], [right, top], [right, bottom], [left, bottom]];
    for (vertex, position) in vertices.iter_mut().zip(corners) {
        vertex.position = position;
        vertex.color = color;
    }
    if let Some(transform) = &new.transform {
        super::super::draw::FrameAffine::for_node(transform, bounds, scale).apply(vertices);
    }
    true
}

impl super::RetainedDraw {
    /// Updates both retained node copies and the emitted alpha of one matching HUD leaf.
    /// Missing, filtered or independently recolored output falls back to ordinary drawing.
    pub fn patch_alpha(
        &mut self,
        nodes: &mut [UiNode],
        index: usize,
        painted: &mut UiNode,
        before: u8,
        after: u8,
    ) -> Option<Range<usize>> {
        let node = nodes.get_mut(index)?;
        if node != painted || node.world_projection.is_some() || node.filter_group.is_some() {
            return None;
        }
        let place = self.placed.get(*self.positions.get(index)?)?;
        let vertices = &mut self.list.vertices[place.vertices.clone()];
        if vertices.is_empty() || vertices.iter().any(|v| v.color[3] != before) {
            return None;
        }
        let color = match &mut node.visual {
            UiVisual::Text { color, .. }
            | UiVisual::Solid { color, .. }
            | UiVisual::Sprite { color, .. }
            | UiVisual::StyledSprite { color, .. }
            | UiVisual::RepeatedSprite { color, .. }
            | UiVisual::RgbCoverageSprite { color, .. }
            | UiVisual::GlintSprite { color, .. } => color,
            _ => return None,
        };
        if color[3] != before {
            return None;
        }
        color[3] = after;
        painted.clone_from(node);
        for vertex in vertices {
            vertex.color[3] = after;
        }
        Some(place.vertices.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{UiNodeId, UiPoint, UiTree};

    #[test]
    fn moving_tinted_flipbook_and_direct_alpha_match_fresh_vertices() {
        let rect = |x| {
            UiRect::new(
                UiPoint::new(x, 0.).unwrap(),
                UiPoint::new(x + 10., 10.).unwrap(),
            )
            .unwrap()
        };
        let sprite = |x, u, color| {
            UiNode::new(UiNodeId::new(1), None, rect(x)).with_visual(UiVisual::Sprite {
                texture_page: 1,
                uv: [u, 0, u + 8, 8],
                color,
            })
        };
        let mut nodes = vec![sprite(0., 0, [255; 4])];
        let viewport = UiRect::new(
            UiPoint::new(0., 0.).unwrap(),
            UiPoint::new(100., 100.).unwrap(),
        )
        .unwrap();
        let draw = |nodes: &[UiNode]| {
            crate::RetainedDraw::build(
                nodes,
                viewport,
                Default::default(),
                crate::SafeArea::ZERO,
                Default::default(),
            )
            .unwrap()
        };
        let mut retained = draw(&nodes);
        let next = [sprite(3., 8, [16, 40, 32, 180])];
        let update = retained
            .update(
                &mut nodes,
                &next,
                viewport,
                Default::default(),
                crate::SafeArea::ZERO,
                Default::default(),
            )
            .unwrap();
        assert!(!update.rebuilt);
        let mut painted = nodes[0].clone();
        assert_eq!(
            retained.patch_alpha(&mut nodes, 0, &mut painted, 180, 90),
            Some(0..4)
        );
        let fresh = draw(&[sprite(3., 8, [16, 40, 32, 90])]);
        assert_eq!(retained.draw_list().vertices, fresh.draw_list().vertices);
        assert_eq!(retained.draw_list().indices, fresh.draw_list().indices);
    }

    #[test]
    fn a_tiled_hud_fade_and_cell_change_patch_the_same_quad() {
        let bounds = UiRect::new(
            UiPoint::new(0., 0.).unwrap(),
            UiPoint::new(40., 20.).unwrap(),
        )
        .unwrap();
        let cell = |offset, alpha| {
            UiNode::new(UiNodeId::new(1), None, bounds).with_visual(UiVisual::RepeatedSprite {
                texture_page: 2,
                tile_uv: [offset, 0., offset + 5., 2.5],
                source: [offset * 8., 0., 8., 8.],
                color: [255, 255, 255, alpha],
                style: render_api::ui_repeat::UI_STYLE_REPEAT_X,
            })
        };
        let draw = |node| UiTree::new(vec![node]).unwrap().build_draw_list().unwrap();
        let (old, new) = (cell(0., 255), cell(1., 128));
        let mut patched = draw(old.clone());
        assert!(apply(
            &old,
            &new,
            bounds,
            &mut patched.vertices,
            Default::default(),
            1.0
        ));
        let fresh = draw(new);
        assert_eq!(patched.vertices, fresh.vertices);
        assert_eq!(patched.indices, fresh.indices);
        assert_eq!(patched.batches, fresh.batches);
    }
}
