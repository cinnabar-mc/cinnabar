//! Reuses a screen's last paint while everything it read is unchanged and its animations have
//! settled, repeating only the paint's bookkeeping: animation clocks and destroyed roots, mask
//! rasters and outlines it keeps resident.

use std::{collections::BTreeMap, sync::Arc};

use json_ui::{AnimationRecord, DrawNode, FormRender};
use ui::{SafeArea, UiNode};

use super::{Art, ScreenArt, masks::PreparedRasters, screen::PaintFrame};
use crate::{frame::EngineFrame, text_metrics::TextMetrics, textures::TextureRevision};

#[cfg(test)]
mod tests;

/// One screen's last paint, kept to be reused while nothing it was painted from has changed.
#[derive(Default)]
pub struct RetainedPaint {
    last: Option<Painted>,
    /// Paints run rather than reused, for cache tests and profiling.
    pub paints: usize,
    /// The atlas keys the screen last required, kept across paints and replays.
    pub(super) required: super::dependencies::RequiredKeys,
}

/// A completed paint and everything it read that a later frame compares.
pub(super) struct Painted {
    pub(super) inputs: PaintInputs,
    /// The painted layout; holding it keeps a later layout from reusing its identity.
    pub(super) layout: Arc<[DrawNode]>,
    pub(super) textures: TextureRevision,
    pub(super) events_fired: u64,
    pub(super) animation: AnimationRecord,
    pub(super) rasters: PreparedRasters,
    /// The nodes the paint appended, mask sprites resolved.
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
    clocks: Option<BTreeMap<String, f64>>,
}

impl PaintInputs {
    /// What a paint into `frame` under `art`, beginning now, reads.
    pub(super) fn of(frame: &PaintFrame<'_>, art: &ScreenArt<'_>) -> Self {
        Self {
            start: (frame.nodes.len(), *frame.next),
            metrics: frame.metrics,
            solid_page: frame.solid_page,
            safe_area: frame.safe_area,
            content: frame.content,
            language: frame.language,
            font: frame.font.identity(),
            nearest_sampling: art.nearest_sampling,
            opacity_scale: art.opacity_scale,
            pixel_snap_offset: art.pixel_snap_offset,
            clocks: art.clocks.cloned(),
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
            && self.clocks.as_ref() == art.clocks
    }
}

/// Whether a paint under `art` reads only state a retained paint compares: no pointer, hover,
/// focus, edit feedback, caller overlay, omitted controls, downloaded images or bounds observer.
pub(super) fn reusable(art: &ScreenArt<'_>) -> bool {
    art.paint_bounds.is_none()
        && art.omit_controls.is_empty()
        && art.view.is_none()
        && art.tooltip.is_none()
        && art.pointer.is_none()
        && art.images.is_none()
        && art.edit.is_none()
        && art.overlay.is_empty()
}

impl RetainedPaint {
    /// Drops the last paint, so the next one runs in full, and the keys resolved for its layout.
    pub fn forget(&mut self) {
        self.last = None;
        self.required.clear();
    }

    /// Keeps a completed paint whose animations have all settled.
    pub(super) fn remember(&mut self, painted: Painted) {
        debug_assert!(!painted.animation.playing());
        self.last = Some(painted);
    }

    /// Whether the last paint was kept and, its other inputs unchanged, would be reused at any
    /// later time: no animation it drew or ticked is still running.
    /// Whether the last paint was kept and, its other inputs unchanged, would be reused: every
    /// animation it drew has settled. Animations it only ticked may still run; repeating the
    /// paint's bookkeeping each frame (see [`Self::repeat`]) keeps them advancing.
    pub(super) fn settled(&self, animator: &std::sync::Mutex<json_ui::Animator>) -> bool {
        self.last.as_ref().is_some_and(|last| {
            animator
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .can_replay(&last.animation)
        })
    }

    /// Repeats the kept paint's animation bookkeeping at `now` for a frame that is not painted,
    /// as reusing it would; `false` when the paint would now draw differently: a ticked
    /// animation fired an event or destroyed a control.
    pub(super) fn repeat(&self, animator: &std::sync::Mutex<json_ui::Animator>, now: f64) -> bool {
        let Some(last) = self.last.as_ref() else {
            return false;
        };
        let mut animator = animator.lock().unwrap_or_else(|poison| poison.into_inner());
        let events = animator.pending_events();
        animator.can_replay(&last.animation)
            && animator.replay(&last.animation, now)
            && animator.pending_events() == events
    }

    /// Appends the last paint's output to `frame` and repeats its bookkeeping, when `render`
    /// is the layout it painted and nothing else it read has changed; `None` paints afresh.
    pub(super) fn replay(
        &self,
        textures: Art<'_>,
        frame: &mut PaintFrame<'_>,
        art: ScreenArt<'_>,
        render: &FormRender,
    ) -> Option<EngineFrame> {
        let last = self.last.as_ref()?;
        if !Arc::ptr_eq(&last.layout, &render.nodes) || !last.inputs.matches(frame, &art) {
            return None;
        }
        let mut atlas = textures.set.lock();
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
        // The paint read these outlines and published these rasters; doing so again keeps
        // them as recently used as painting would, and reveals any that went missing.
        for (key, size) in last.rasters.sources() {
            atlas.original_outline(key, size);
        }
        last.rasters.repeat(&mut atlas, textures.set);
        if textures.set.revision(&atlas) != last.textures {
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
