//! Retains individual static leaves when a screen cannot replay its whole paint.

use assets::FontCatalogIdentity;
use json_ui::{Draw, DrawNode};
use ui::{SafeArea, UiNode};

use super::{
    Canvas, ScreenArt,
    screen::{PaintError, PaintFrame},
};
use crate::{text_metrics::TextMetrics, textures::TextureRevision};

#[derive(PartialEq)]
struct Frame {
    metrics: TextMetrics,
    font: FontCatalogIdentity,
    solid: u16,
    language: [usize; 3],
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
    leaves: Vec<Option<Box<Leaf>>>,
    pub(super) rebuilt: usize,
}

struct Leaf {
    node: DrawNode,
    label: Option<(String, FontCatalogIdentity)>,
    painted: UiNode,
}

impl Controls {
    /// Keeps one slot per draw in the current layout. Custom draws always run their renderer.
    pub(super) fn begin(
        &mut self,
        frame: &PaintFrame<'_>,
        art: ScreenArt<'_>,
        textures: TextureRevision,
        len: usize,
    ) {
        let next = Frame {
            metrics: frame.metrics,
            font: frame.font.identity(),
            solid: frame.solid_page,
            language: frame.language,
            nearest: art.nearest_sampling,
            opacity: art.opacity_scale,
            offset: art.pixel_snap_offset,
            safe: frame.safe_area,
            content: frame.content,
            textures,
        };
        if self.frame.as_ref() != Some(&next) {
            self.leaves.clear();
            self.frame = Some(next);
        }
        self.rebuilt = 0;
        self.leaves.resize_with(len, || None);
    }

    /// Animated, filtered and editable controls keep their per-paint side effects.
    pub(super) fn slot(&mut self, index: usize, node: &DrawNode) -> Option<Slot<'_>> {
        if node.anim.is_some() || matches!(node.draw, Draw::Custom { .. }) {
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
    /// Rejoins the live clip group with a fresh id. Multi-leaf sprites fall back to normal paint.
    pub(super) fn paint<'a>(
        self,
        canvas: &mut Canvas<'a>,
        node: &DrawNode,
        clip: [f32; 4],
        label: Option<(&str, FontCatalogIdentity)>,
        paint: impl FnOnce(&mut Canvas<'a>) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        if let Some(leaf) = self.entry.as_ref()
            && leaf.node == *node
            && leaf
                .label
                .as_ref()
                .map(|(text, face)| (text.as_str(), *face))
                == label
        {
            let parent = canvas.group(clip)?;
            let id = canvas.id();
            canvas
                .nodes
                .push(leaf.painted.clone().with_identity(id, Some(parent)));
            return Ok(());
        }
        *self.rebuilt += 1;
        let first = canvas.nodes.len();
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
        }));
        Ok(())
    }
}

impl Canvas<'_> {
    /// Paints one draw node, then moves what it pushed by its paint transform.
    pub(super) fn paint(
        &mut self,
        node: &DrawNode,
        renderers: &mut [&mut dyn super::screen::CustomRenderer],
        slot: Option<Slot<'_>>,
    ) -> Result<(), PaintError> {
        let start = self.nodes.len();
        let painted = self.paint_draw(node, renderers, slot);
        self.transform_painted(start);
        self.tag_filtered(start);
        self.length_scale = 1.0;
        painted
    }
}
