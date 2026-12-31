//! Background image work a later frame collects, which a retained frame must not outlive.

use super::{ServerAtlas, fitted::Decoded};
use crate::sources::is_remote;

impl ServerAtlas {
    /// Starts a frame's texture requests. Nothing the frame draws from here on is evicted until
    /// the next frame starts, whichever screen draws it, and misses left for a later frame
    /// accumulate until then, whichever request left them. Downloads a paint found loading stop
    /// waiting: this frame's paints request them again if they still draw them, so a download
    /// no screen draws any more is neither polled nor kept alive by repeated frames.
    pub fn begin_frame(&mut self) {
        self.residency.frame_starts = Some([self.protected(), self.residency.clock + 1]);
        if self.residency.yield_heads() {
            self.dirty = true;
            self.revision.bump();
        }
        self.slots.begin_frame();
        self.decode_deadline = None;
        self.decodes.deferred = false;
        self.downloads.untracked.set(false);
        self.downloads.loading.get_mut().clear();
    }

    /// Carries on the frame `replaced` was in, so a pack installed while a frame builds protects
    /// what the rest of it draws.
    pub(crate) fn continue_frame(&mut self, replaced: &Self) {
        if replaced.residency.frame_starts.is_some() {
            self.residency.frame_starts = Some([self.residency.clock + 1; 2]);
        }
    }

    /// The first request whose draws eviction must spare: the frame's, or this one's alone where
    /// the host does not mark frames.
    pub(super) fn protected(&self) -> u64 {
        self.residency
            .frame_starts
            .map_or(self.residency.clock, |[_, current]| current)
    }

    /// The first request of the previous frame: what was last drawn before it has been idle for
    /// a whole frame, so screens drawn on alternate frames never take each other's slots.
    pub(super) fn recent(&self) -> u64 {
        self.residency
            .frame_starts
            .map_or(self.residency.clock.saturating_sub(1), |[previous, _]| {
                previous
            })
            .max(1)
    }

    /// Files finished worker decodes; whether any finished. Each changes what a paint resolves,
    /// even before its texture is placed.
    pub(super) fn collect_decodes(&mut self) -> bool {
        let mut collected = false;
        while let Some((key, decoded)) = self.decodes.jobs.collect() {
            match decoded {
                Some(Decoded::Texels(texels)) => self.decodes.store(key, Some(texels)),
                Some(Decoded::Page(page)) => self.finish_slot(key, Some(page)),
                None => self.finish_slot(key, None),
            }
            self.revision.bump();
            collected = true;
        }
        collected
    }

    /// Whether native image collection has work in addition to regular atlas completions.
    pub(crate) fn native_poll_due(&self) -> bool {
        self.metadata.dirty
            || self.native.completion_waiting()
            || self.fallbacks.local_reads.completion_waiting()
            || self.fallbacks.gui_sheet_slices.completion_waiting()
            || self
                .pack
                .as_ref()
                .is_some_and(|pack| pack.reads.completion_waiting())
    }

    /// Whether decode work a later require would collect, or a decode left for a later frame,
    /// is waiting: a frame drawn without it may draw differently once it lands.
    /// A download a paint found still loading counts once it settles, ready or failed; one the
    /// paint could not track counts at once, so each frame asks again until it can be tracked.
    /// A slot a shrunk image wants counts once a frame leaves it undrawn, as the next may take it,
    /// and so does a page a portrait wants or must give up.
    pub fn completions_waiting(&self) -> bool {
        self.decodes.deferred
            || self.downloads.untracked.get()
            || self.decodes.jobs.completion_waiting()
            || self.residency.heads_waiting()
            || self
                .residency
                .frame_starts
                .is_some_and(|[_, current]| self.slots.promotion_waiting(current))
            || self.downloads.remote.as_ref().is_some_and(|remote| {
                self.downloads
                    .loading
                    .borrow()
                    .iter()
                    .any(|url| settled(remote.state(url)))
            })
    }

    /// Whether `key`'s image is still being read, downloaded or decoded for a page or slot. One
    /// that is absent, undecodable, or decoded without room anywhere is not.
    pub(crate) fn image_loading(&self, key: &str) -> bool {
        if self.residency.resident.contains_key(key)
            || self.client_rasters.contains_key(key)
            || self.decodes.failed(key)
        {
            return false;
        }
        if self.slots.claimed(key) {
            return true;
        }
        if self.decodes.pixels.contains_key(key) {
            return false;
        }
        let declared = self.image(key);
        let reading = self.has_image(key)
            && (self.gui_sheet_read_pending(key)
                || self
                    .pack
                    .as_ref()
                    .is_some_and(|pack| pack.read_pending(key)));
        // A settled lookup is remembered in `extra`, found or not.
        declared.is_some()
            || reading
            || self.fallback(key).is_some()
            || (!self.fallbacks.extra.borrow().contains_key(key)
                && (!is_remote(key) || self.downloads.remote.is_some()))
    }

    /// Whether background image work this atlas submitted has not finished yet, for tests that
    /// wait for it before comparing frames.
    #[cfg(any(test, feature = "test-support"))]
    pub fn image_work_in_flight(&self) -> bool {
        self.decodes.jobs.in_flight()
            || self.native.in_flight()
            || self.fallbacks.local_reads.in_flight()
            || self
                .pack
                .as_ref()
                .is_some_and(|pack| pack.reads.in_flight())
    }

    /// Whether a full worker queue refused image work this atlas asked for, so nothing finishes
    /// until a later frame asks again.
    #[cfg(test)]
    pub(crate) fn image_work_refused(&self) -> bool {
        self.decodes.jobs.refused()
            || self.native.refused()
            || self.fallbacks.local_reads.refused()
            || self.pack.as_ref().is_some_and(|pack| pack.reads.refused())
    }
}

/// Whether a download finished, with or without an image.
fn settled(state: crate::sources::RemoteImage) -> bool {
    matches!(
        state,
        crate::sources::RemoteImage::Ready(_) | crate::sources::RemoteImage::Failed
    )
}
