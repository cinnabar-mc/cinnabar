//! Retains individual static leaves when a screen cannot replay its whole paint.

use std::sync::{Arc, Weak};

use assets::FontCatalogIdentity;
use json_ui::{Draw, DrawNode};
use ui::{SafeArea, UiNode, UiVisual};

use super::{
    Canvas, ScreenArt, paint_transform, pixel_snap,
    screen::{PaintError, PaintFrame},
    text_paint,
};
use crate::{text_metrics::TextMetrics, textures::TextureRevision};

#[derive(PartialEq)]
struct Frame {
    metrics: TextMetrics,
    font: FontCatalogIdentity,
    solid: u16,
    language: [usize; 3],
    formatted: bool,
    nearest: bool,
    opacity: Option<f32>,
    offset: [f64; 2],
    safe: SafeArea,
    content: [f32; 2],
    textures: TextureRevision,
}

#[derive(Default)]
pub(super) struct Controls {
    frame: Option<Frame>,
    layout: Option<Weak<[DrawNode]>>,
    leaves: Vec<Option<Box<Leaf>>>,
    pub(super) rebuilt: usize,
}

struct Leaf {
    node: DrawNode,
    label: Option<(String, FontCatalogIdentity)>,
    painted: UiNode,
    /// Clipped ink from an isolated observer, including text shadows.
    observed: Option<([f32; 4], Option<[f32; 4]>)>,
}

impl Leaf {
    /// Rejoins the current clip and contributes the same bounds as an uncached push.
    fn replay(
        &self,
        canvas: &mut Canvas<'_>,
        clip: [f32; 4],
        tint: Option<[u8; 4]>,
    ) -> Result<(), PaintError> {
        let parent = canvas.group(clip)?;
        if let Some((_, bounds)) = self.observed.filter(|(prior, _)| *prior == clip) {
            if let Some(bounds) = bounds {
                canvas.extend_paint_bounds(bounds);
            }
        } else if canvas.paint_bounds.is_some() {
            let rect = self.painted.bounds();
            let origin = [rect.min().x() + clip[0], rect.min().y() + clip[1]];
            if let ui::UiVisual::Text { layout, shadow, .. } = self.painted.visual() {
                canvas.observe_text_bounds(layout, *shadow, origin, clip);
            } else {
                canvas.observe_paint_bounds(
                    [
                        origin[0],
                        origin[1],
                        rect.max().x() + clip[0],
                        rect.max().y() + clip[1],
                    ],
                    clip,
                );
            }
        }
        let id = canvas.id();
        let mut node = self.painted.clone().with_identity(id, Some(parent));
        if let Some(tint) = tint {
            let mut visual = self.painted.visual().clone();
            match &mut visual {
                UiVisual::Text { color, .. }
                | UiVisual::Solid { color, .. }
                | UiVisual::Sprite { color, .. }
                | UiVisual::StyledSprite { color, .. }
                | UiVisual::RepeatedSprite { color, .. } => *color = tint,
                _ => unreachable!("only text, solid and image draws have retained tints"),
            }
            node = node.with_visual(visual);
        }
        canvas.nodes.push(node);
        Ok(())
    }
}

impl Controls {
    /// Keeps one slot per draw in the current layout. Custom draws always run their renderer.
    pub(super) fn begin(
        &mut self,
        frame: &PaintFrame<'_>,
        art: ScreenArt<'_>,
        textures: TextureRevision,
        nodes: &Arc<[DrawNode]>,
    ) {
        let next = Frame {
            metrics: frame.metrics,
            font: frame.font.identity(),
            solid: frame.solid_page,
            language: frame.language,
            formatted: art.text_format.is_some(),
            nearest: art.nearest_sampling,
            opacity: art.opacity_scale,
            offset: art.pixel_snap_offset,
            safe: frame.safe_area,
            content: frame.content,
            textures,
        };
        self.rebuilt = 0;
        if self.frame.as_ref() != Some(&next) {
            self.leaves.clear();
            self.frame = Some(next);
        } else if self
            .layout
            .as_ref()
            .is_some_and(|last| std::ptr::addr_eq(last.as_ptr(), Arc::as_ptr(nodes)))
        {
            // The weak handle reserves this immutable allocation. Each slice of a
            // nine-patch has its own position even when the layout keys coincide.
            return;
        }
        self.layout = Some(Arc::downgrade(nodes));
        if self.leaves.is_empty() {
            self.leaves.resize_with(nodes.len(), || None);
        } else if self.leaves.len() != nodes.len() {
            // Try the unchanged prefix and shifted suffix without hashing control
            // names. A missing or moved candidate is always safe to repaint.
            let mut old = std::mem::take(&mut self.leaves);
            let shift = old.len() as isize - nodes.len() as isize;
            self.leaves = nodes
                .iter()
                .enumerate()
                .map(|(index, node)| {
                    [Some(index), index.checked_add_signed(shift)]
                        .into_iter()
                        .flatten()
                        .find_map(|at| old.get_mut(at)?.take_if(|leaf| leaf.node == *node))
                })
                .collect();
        } else {
            for (entry, node) in self.leaves.iter_mut().zip(nodes.iter()) {
                if entry.as_ref().is_some_and(|leaf| leaf.node != *node) {
                    *entry = None;
                }
            }
        }
    }

    /// The layout was checked at the start of this paint. Custom draws still run live.
    pub(super) fn slot(&mut self, index: usize, node: &DrawNode) -> Option<Slot<'_>> {
        if matches!(node.draw, Draw::Custom { .. })
            || node.anim.as_ref().is_some_and(|anim| {
                !anim.movers.is_empty()
                    || !anim.clip_movers.is_empty()
                    || anim.transform.is_some()
                    || anim.filter.is_some()
            })
        {
            return None;
        }
        Some(Slot {
            entry: self.leaves.get_mut(index)?,
            rebuilt: &mut self.rebuilt,
        })
    }
}

pub(super) struct Slot<'a> {
    entry: &'a mut Option<Box<Leaf>>,
    rebuilt: &'a mut usize,
}

impl Slot<'_> {
    /// A stable label keeps its face and snapped bounds. A HUD formatter may still change
    /// the displayed text independently of the layout or the language generation.
    pub(super) fn replay_label(
        &self,
        canvas: &mut Canvas<'_>,
        clip: [f32; 4],
        formatted: Option<&str>,
        tint: Option<[u8; 4]>,
    ) -> Result<bool, PaintError> {
        let Some(leaf) = self.entry.as_ref().filter(|leaf| {
            leaf.label
                .as_ref()
                .is_some_and(|(text, _)| formatted.is_none_or(|current| current == text))
        }) else {
            return Ok(false);
        };
        leaf.replay(canvas, clip, tint)?;
        Ok(true)
    }

    /// The layout and texture generation already match. After animation visibility
    /// checks, a static sprite can reuse even its snapped nine-slice placement.
    pub(super) fn replay_sprite(
        &self,
        canvas: &mut Canvas<'_>,
        clip: [f32; 4],
    ) -> Result<bool, PaintError> {
        let Some(leaf) = self.entry.as_ref().filter(|leaf| leaf.label.is_none()) else {
            return Ok(false);
        };
        leaf.replay(canvas, clip, None)?;
        Ok(true)
    }

    /// A sprite can reuse its atlas lookup while its source region and geometry stay authored.
    pub(super) fn sprite_tint(node: &DrawNode, drawn: &json_ui::Animated) -> Option<[u8; 4]> {
        match &node.draw {
            Draw::Solid { color } => Some(*color),
            Draw::Sprite {
                color, uv, repeat, ..
            } if drawn.dest == node.dest
                && drawn.repeat == *repeat
                && drawn.uv.is_none_or(|current| current == *uv) =>
            {
                Some(drawn.color.unwrap_or(*color))
            }
            _ => None,
        }
    }

    /// Rejoins the live clip group with a fresh id. Multi-leaf sprites fall back to normal paint.
    pub(super) fn paint<'a>(
        self,
        canvas: &mut Canvas<'a>,
        node: &DrawNode,
        clip: [f32; 4],
        label: Option<(&str, FontCatalogIdentity)>,
        tint: [u8; 4],
        paint: impl FnOnce(&mut Canvas<'a>) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        if let Some(leaf) = self.entry.as_ref()
            && leaf
                .label
                .as_ref()
                .map(|(text, face)| (text.as_str(), *face))
                == label
        {
            leaf.replay(canvas, clip, node.anim.is_some().then_some(tint))?;
            return Ok(());
        }
        *self.rebuilt += 1;
        let first = canvas.nodes.len();
        let isolated = canvas.paint_bounds == Some(None);
        paint(canvas)?;
        let emitted = &canvas.nodes[first..];
        let leaf = match emitted {
            [leaf] | [_, leaf]
                if leaf.parent().is_some()
                    && (emitted.len() == 1 || emitted[0].parent().is_none()) =>
            {
                leaf
            }
            _ => {
                *self.entry = None;
                return Ok(());
            }
        };
        *self.entry = Some(Box::new(Leaf {
            node: node.clone(),
            label: label.map(|(text, face)| (text.to_owned(), face)),
            painted: leaf.clone(),
            observed: isolated.then_some((clip, canvas.paint_bounds.flatten())),
        }));
        Ok(())
    }
}

impl Canvas<'_> {
    /// Snap a live draw to its label or image grid before applying the control transform.
    pub(super) fn draw_bounds(
        &mut self,
        node: &DrawNode,
        drawn: &json_ui::Animated,
        face: Option<&assets::RuntimeFontCatalog>,
    ) -> Option<[f32; 4]> {
        let dest = if let Some(face) = face {
            pixel_snap::translated(
                [drawn.dest.x, drawn.dest.y, drawn.dest.w, drawn.dest.h],
                self.art.pixel_snap_offset,
                self.px,
                |rect| text_paint::label_positioned(rect, face, self.metrics.gui_scale, self.px),
            )
        } else if let Some(parent) = &drawn.slice {
            self.snapped_slice(&drawn.dest, parent)
        } else {
            self.snapped(&drawn.dest)
        };
        let dest = match &drawn.transform {
            Some(transform) => {
                let placement = paint_transform::place(&node.draw, transform, dest, self.px)?;
                self.residual = placement.residual;
                self.length_scale = placement.length_scale;
                placement.dest
            }
            None => dest,
        };
        // Custom renderers can use a point or line as their painting origin.
        if !matches!(&node.draw, Draw::Custom { .. }) && (dest[2] <= dest[0] || dest[3] <= dest[1])
        {
            return None;
        }
        Some(dest)
    }

    /// Hold a flip-book until its first visible cell can actually be drawn.
    pub(super) fn waiting_for_sprite(&self, node: &DrawNode) -> bool {
        matches!(&node.draw, Draw::Sprite { texture, .. } if
            node
                .anim
                .as_ref()
                .and_then(|anim| anim.own.as_ref())
                .is_some_and(|own| {
                    own.graph.nodes.iter().any(|anim| {
                        matches!(
                            anim.kind,
                            json_ui::AnimKind::FlipBook | json_ui::AnimKind::Aseprite
                        )
                    })
                })
            && !self.textures.animation_ready(texture)
        )
    }

    /// Paints one draw node, then moves what it pushed by its paint transform.
    pub(super) fn paint(
        &mut self,
        node: &DrawNode,
        renderers: &mut [&mut dyn super::screen::CustomRenderer],
        slot: Option<Slot<'_>>,
        suppressed: bool,
    ) -> Result<(), PaintError> {
        let start = self.nodes.len();
        let painted = self.paint_draw(node, renderers, slot, suppressed);
        self.transform_painted(start);
        self.tag_filtered(start);
        self.length_scale = 1.0;
        painted
    }
}
