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
    leaves: std::collections::HashMap<String, Entry>,
    pub(super) rebuilt: usize,
}

#[derive(Default)]
struct Entry {
    used: bool,
    leaf: Option<Box<Leaf>>,
}

struct Leaf {
    node: DrawNode,
    label: Option<(String, FontCatalogIdentity)>,
    painted: UiNode,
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
        if canvas.paint_bounds.is_some() {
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
        if let Some(color) = tint
            && let ui::UiVisual::Text { layout, shadow, .. } = self.painted.visual()
        {
            node = node.with_visual(ui::UiVisual::Text {
                layout: std::sync::Arc::clone(layout),
                shadow: *shadow,
                color,
            });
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
        if self.frame.as_ref() != Some(&next) {
            self.leaves.clear();
            self.frame = Some(next);
        }
        self.rebuilt = 0;
        self.leaves
            .retain(|_, entry| std::mem::take(&mut entry.used));
    }

    /// A fading label keeps its glyphs while its sampled color changes. Motion, filters
    /// and custom renderers still need their live geometry or per-paint side effects.
    pub(super) fn slot(&mut self, node: &DrawNode) -> Option<Slot<'_>> {
        if matches!(node.draw, Draw::Custom { .. })
            || node.anim.as_ref().is_some_and(|anim| {
                !matches!(node.draw, Draw::Text { .. })
                    || !anim.movers.is_empty()
                    || !anim.clip_movers.is_empty()
                    || anim.transform.is_some()
                    || anim.filter.is_some()
            })
        {
            return None;
        }
        let key = node.key.as_str();
        if !self.leaves.contains_key(key) {
            self.leaves.insert(key.to_owned(), Default::default());
        }
        let entry = self.leaves.get_mut(key)?;
        entry.used = true;
        Some(Slot {
            entry: &mut entry.leaf,
            rebuilt: &mut self.rebuilt,
        })
    }
}

pub(super) struct Slot<'a> {
    entry: &'a mut Option<Box<Leaf>>,
    rebuilt: &'a mut usize,
}

impl Slot<'_> {
    /// A plain label depends only on its node and the frame's language and font generation.
    pub(super) fn replay_label(
        &self,
        canvas: &mut Canvas<'_>,
        node: &DrawNode,
        clip: [f32; 4],
    ) -> Result<bool, PaintError> {
        let Some(leaf) = self
            .entry
            .as_ref()
            .filter(|leaf| node.anim.is_none() && leaf.node == *node && leaf.label.is_some())
        else {
            return Ok(false);
        };
        leaf.replay(canvas, clip, None)?;
        Ok(true)
    }

    /// Rejoins the live clip group with a fresh id. Multi-leaf sprites fall back to normal paint.
    pub(super) fn paint<'a>(
        self,
        canvas: &mut Canvas<'a>,
        node: &DrawNode,
        clip: [f32; 4],
        label: Option<(&str, FontCatalogIdentity, [u8; 4])>,
        paint: impl FnOnce(&mut Canvas<'a>) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        if let Some(leaf) = self.entry.as_ref()
            && leaf.node == *node
            && leaf
                .label
                .as_ref()
                .map(|(text, face)| (text.as_str(), *face))
                == label.map(|(text, face, _)| (text, face))
        {
            leaf.replay(
                canvas,
                clip,
                label
                    .filter(|_| node.anim.is_some())
                    .map(|(_, _, color)| color),
            )?;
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
            label: label.map(|(text, face, _)| (text.to_owned(), face)),
            painted: leaf.clone(),
        }));
        Ok(())
    }
}

impl Canvas<'_> {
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
