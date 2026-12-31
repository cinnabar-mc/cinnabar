//! Reuses a screen's last paint while everything it read is unchanged and its animations settled
//! or only wait, repeating only the paint's bookkeeping: animation clocks and destroyed roots.

use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

use json_ui::{AnimationRecord, DrawNode, FormRender, ViewState};
use ui::{SafeArea, UiNode};

use super::{Art, ScreenArt, screen::PaintFrame};
use crate::{frame::EngineFrame, text_metrics::TextMetrics, textures::TextureRevision};

#[cfg(test)]
mod tests;

/// One screen's last paint, kept to be reused while nothing it was painted from has changed.
#[derive(Default)]
pub struct RetainedPaint {
    last: Option<Painted>,
    // An edit or transient overlay can repeat with the whole frame, but never by layout alone.
    transient: Option<(AnimationRecord, u64)>,
    pub(super) controls: super::control_paint::Controls,
    /// Paints run rather than reused, for cache tests and profiling.
    pub paints: usize,
    /// The atlas keys the screen last required, kept across paints and replays.
    pub(super) required: super::dependencies::RequiredKeys,
}

/// A completed paint and everything it read that a later frame compares.
pub(super) struct Painted {
    pub(super) inputs: PaintInputs,
    pub(super) base: Option<usize>,
    pub(super) clip: Option<([f32; 4], ui::UiNodeId)>,
    /// Reserves the allocation identity without forcing a copy on incremental layout.
    pub(super) layout: Weak<[DrawNode]>,
    pub(super) textures: TextureRevision,
    pub(super) events_fired: u64,
    pub(super) animation: AnimationRecord,
    /// The nodes the paint appended.
    pub(super) nodes: Vec<UiNode>,
    pub(super) next: u32,
    pub(super) frame: EngineFrame,
}

/// The frame and art values a paint reads besides its layout, textures and animations.
pub(super) struct PaintInputs {
    /// The output's length and next node id when the paint began; ids and overlay ranges follow.
    start: (usize, u32),
    metrics: TextMetrics,
    solid_page: u16,
    safe_area: SafeArea,
    content: [f32; 2],
    language: [usize; 3],
    font: assets::FontCatalogIdentity,
    nearest_sampling: bool,
    opacity_scale: Option<f32>,
    pixel_snap_offset: [f64; 2],
    // Pack-bound hover text can follow the pointer even without a tooltip override.
    pointer: Option<[f32; 2]>,
    clocks: Option<BTreeMap<String, f64>>,
    view: Option<ViewState>,
}

impl PaintInputs {
    /// Snapshot a settled paint's inputs, using its original output cursor.
    /// Moving paints need no copy of the clock map or view state.
    pub(super) fn of(frame: &PaintFrame<'_>, art: &ScreenArt<'_>, start: (usize, u32)) -> Self {
        Self {
            start,
            metrics: frame.metrics,
            solid_page: frame.solid_page,
            safe_area: frame.safe_area,
            content: frame.content,
            language: frame.language,
            font: frame.font.identity(),
            nearest_sampling: art.nearest_sampling,
            opacity_scale: art.opacity_scale,
            pixel_snap_offset: art.pixel_snap_offset,
            pointer: art.pointer,
            clocks: art.clocks.cloned(),
            view: art.view.cloned(),
        }
    }

    fn matches(&self, frame: &PaintFrame<'_>, art: &ScreenArt<'_>) -> bool {
        self.start == (frame.nodes.len(), *frame.next)
            && self.metrics == frame.metrics
            && self.solid_page == frame.solid_page
            && self.safe_area == frame.safe_area
            && self.content == frame.content
            && self.language == frame.language
            && self.font == frame.font.identity()
            && self.nearest_sampling == art.nearest_sampling
            && self.opacity_scale == art.opacity_scale
            && self.pixel_snap_offset == art.pixel_snap_offset
            && self.pointer == art.pointer
            && self.clocks.as_ref() == art.clocks
            && match (&self.view, art.view) {
                (Some(painted), Some(view)) => painted.same_drawing(view),
                (painted, view) => painted.is_none() && view.is_none(),
            }
    }
}

/// Whether a paint under `art` reads only state a retained paint compares.
pub(super) fn reusable(art: &ScreenArt<'_>) -> bool {
    art.paint_bounds.is_none()
        && art.omit_controls.is_empty()
        && art.tooltip.is_none()
        && art.images.is_none()
        && art.edit.is_none()
        && art.overlay.is_empty()
}

impl RetainedPaint {
    /// Drops the last paint, so the next one runs in full, and the keys resolved for its layout.
    pub fn forget(&mut self) {
        self.controls = Default::default();
        self.required.clear();
        drop(self.invalidate());
    }

    /// Number of eligible leaves painted from scratch in the last partial paint.
    pub fn rebuilt_controls(&self) -> usize {
        self.controls.rebuilt
    }

    /// Retires the old recording before painting, keeping its empty node storage for
    /// the replacement. A failed or incomplete paint leaves nothing to replay.
    pub(super) fn invalidate(&mut self) -> Vec<UiNode> {
        self.transient = None;
        self.last.take().map_or_else(Vec::new, |mut old| {
            old.nodes.clear();
            old.nodes
        })
    }

    pub(super) fn remember_transient(&mut self, animation: AnimationRecord, events: u64) {
        self.transient = Some((animation, events));
    }

    fn recording(&self) -> Option<(&AnimationRecord, u64)> {
        self.last
            .as_ref()
            .map(|last| (&last.animation, last.events_fired))
            .or_else(|| {
                self.transient
                    .as_ref()
                    .map(|(record, events)| (record, *events))
            })
    }

    /// Keeps a completed paint whose animations have all settled or only wait.
    pub(super) fn remember(&mut self, painted: Painted) {
        debug_assert!(!painted.animation.playing());
        self.last = Some(painted);
    }

    /// Until when the last paint, its other inputs unchanged, would be reused; see
    /// [`json_ui::Animator::holds_until`]. Animations it only ticked may still run; repeating the
    /// paint's bookkeeping each frame (see [`Self::repeat`]) keeps them and its waits advancing.
    pub(super) fn holds_until(
        &self,
        animator: &std::sync::Mutex<json_ui::Animator>,
    ) -> Option<f64> {
        animator
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .holds_until(self.recording()?.0)
    }

    /// Repeats the kept paint's animation bookkeeping at `now` for a frame that is not painted,
    /// as reusing it would; `false` when the paint would now draw differently: a button event
    /// fired, a `wait` it drew ended, or a ticked animation fired an event or destroyed a control.
    pub(super) fn repeat(&self, animator: &std::sync::Mutex<json_ui::Animator>, now: f64) -> bool {
        let Some((animation, fired)) = self.recording() else {
            return false;
        };
        let mut animator = animator.lock().unwrap_or_else(|poison| poison.into_inner());
        let events = animator.pending_events();
        animator.events_fired() == fired
            && animator.can_replay(animation)
            && animator.replay(animation, now)
            && animator.pending_events() == events
    }

    /// Advances a HUD paint whose only changed output is visible leaf opacity.
    /// Rejecting a leaf invalidates the partial paint so a normal draw can replace it.
    pub fn patch_fades(
        &mut self,
        engine: &super::FormEngine,
        now: f64,
        mut patch: impl FnMut(usize, &mut UiNode, u8, u8) -> bool,
    ) -> bool {
        let Some(last) = self.last.as_mut() else {
            return false;
        };
        let mut animator = engine.animator();
        let events = animator.pending_events();
        if animator.events_fired() != last.events_fired
            || !animator.can_replay(&last.animation)
            || animator.replay(&last.animation, now)
            || animator.pending_events() != events
        {
            return false;
        }
        let start = last.inputs.start.0;
        let ok = animator.patch_fades(&mut last.animation, |index, before, after| {
            index
                .checked_sub(start)
                .and_then(|offset| last.nodes.get_mut(offset))
                .is_some_and(|node| patch(index, node, before, after))
        });
        if !ok {
            drop(self.invalidate());
        }
        ok
    }

    pub(super) fn clip(&self) -> Option<([f32; 4], ui::UiNodeId)> {
        self.last.as_ref()?.clip
    }

    /// Appends the last paint's output to `frame` and repeats its bookkeeping, when `render`
    /// is the layout it painted and nothing else it read has changed; `None` paints afresh.
    pub(super) fn replay(
        &self,
        textures: Art<'_>,
        frame: &mut PaintFrame<'_>,
        art: ScreenArt<'_>,
        render: &FormRender,
        base: Option<usize>,
    ) -> Option<EngineFrame> {
        let last = self.last.as_ref()?;
        if last.animation.waits_for_render()
            || last.base != base
            || !std::ptr::eq(last.layout.as_ptr(), Arc::as_ptr(&render.nodes))
            || !last.inputs.matches(frame, &art)
        {
            return None;
        }
        let atlas = textures.set.lock();
        let mut animator = textures
            .animator
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if textures.set.revision(&atlas) != last.textures
            || animator.events_fired() != last.events_fired
            || !animator.can_replay(&last.animation)
        {
            return None;
        }
        if !animator.replay(&last.animation, frame.now) {
            return None;
        }
        frame.nodes.extend_from_slice(&last.nodes);
        *frame.next = last.next;
        Some(last.frame.clone())
    }
}
