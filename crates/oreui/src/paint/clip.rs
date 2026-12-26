//! Where drawing lands: local clips inside the safe area, and backdrops over the whole window.

use super::{Bounds, Canvas, PaintError, UiNode, UiNodeId, UiRect, rect};
use ui::SafeArea;

/// The window around the content and the clip in effect inside it.
#[derive(Default)]
pub(super) struct DrawArea {
    pub(super) safe_area: SafeArea,
    /// The clipping node drawing attaches to, and its bounds.
    pub(super) clip: Option<(UiNodeId, Bounds)>,
}

/// The scissor is absolute even though root bounds are relative to the safe area.
pub(super) fn window_clip([left, top, right, bottom]: Bounds) -> Result<UiRect, PaintError> {
    rect(0.0, 0.0, right - left, bottom - top)
}

pub(in super::super) struct ClipScope(Option<(UiNodeId, Bounds)>);

impl Canvas<'_> {
    /// Root backdrops cover the window. A nested one keeps its enclosing clip.
    pub(in super::super) fn over_window(
        &mut self,
        size: [f32; 2],
        draw: impl FnOnce(&mut Self, Bounds) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        if self.area.clip.is_some() || self.area.safe_area == SafeArea::ZERO {
            return draw(self, [0.0, 0.0, size[0], size[1]]);
        }
        let bounds = self.area.safe_area.window_bounds(size);
        let first = self.nodes.len();
        draw(self, bounds)?;
        let clip = window_clip(bounds)?;
        for node in &mut self.nodes[first..] {
            *node = node.clone().with_viewport_clip(clip);
        }
        Ok(())
    }

    pub(in super::super) fn begin_clip(
        &mut self,
        viewport: Bounds,
    ) -> Result<ClipScope, PaintError> {
        let area = self.local(viewport)?;
        let id = UiNodeId::new(*self.next);
        let parent = self.area.clip.map(|(id, _)| id);
        self.nodes
            .push(UiNode::new(id, parent, area).with_clip_children(true));
        *self.next = self.next.saturating_add(1);
        Ok(ClipScope(self.area.clip.replace((id, viewport))))
    }

    pub(in super::super) fn end_clip(&mut self, scope: ClipScope) {
        self.area.clip = scope.0;
    }
}
