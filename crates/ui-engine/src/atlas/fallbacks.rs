//! Images the server pack lacks: the local vanilla pack's and downloaded URLs.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use json_ui::TextureMeta;

use super::{
    BuiltinImages, MAX_EXTRA, ServerAtlas, Source, gui_sheet::GuiSheetSlices, source,
    source_reads::SourceReads,
};
use crate::sources::{LocalPack, RemoteImage, RemoteSource, is_remote};

/// Images and sidecars derived on first use when the pack has none of its own.
#[derive(Default)]
pub(super) struct FallbackCaches {
    /// Vanilla images and downloaded URLs, found on first use; `None` when absent.
    pub(super) extra: RefCell<BTreeMap<String, Option<Source>>>,
    /// Hotbar and status sprites sliced lazily from the pack's GUI sheets.
    pub(super) gui_sheet_crops: RefCell<BTreeMap<String, Option<Source>>>,
    pub(super) gui_sheet_slices: GuiSheetSlices,
    pub(super) local_reads: SourceReads,
    /// Local vanilla sidecars inherit independently from the texture image.
    pub(super) extra_sidecars: RefCell<BTreeMap<String, Option<TextureMeta>>>,
}

/// Client-side image sources below the server pack.
#[derive(Default)]
pub(super) struct InstalledSources {
    /// The local vanilla resource pack vanilla image paths read from.
    pub(super) vanilla: Option<Arc<dyn LocalPack>>,
    /// Referenced encoded images retained beside the carrier's UI JSON.
    pub(super) carrier: Option<Arc<assets::RuntimeUiAssets>>,
    pub(super) builtin: BuiltinImages,
}

/// Downloaded images and the ones paints still wait for.
#[derive(Default)]
pub(super) struct Downloads {
    pub(super) remote: Option<Arc<dyn RemoteSource>>,
    /// Downloaded URLs a paint asked for while they were still loading.
    pub(super) loading: RefCell<BTreeSet<String>>,
    /// Whether a paint this frame asked for a loading URL [`Self::loading`] had no room
    /// to track, so its completion cannot be noticed.
    pub(super) untracked: Cell<bool>,
}

impl ServerAtlas {
    /// The vanilla image or downloaded URL behind `key`. A vanilla miss is
    /// remembered; a URL still loading is asked again next time.
    pub(super) fn fallback(&self, key: &str) -> Option<Source> {
        if let Some(found) = self.fallbacks.extra.borrow().get(key) {
            return found.clone();
        }
        let (found, settled) = if is_remote(key) {
            match self.downloads.remote.as_ref()?.load(key) {
                RemoteImage::Ready(bytes) => (source(bytes), true),
                RemoteImage::Failed => (None, true),
                RemoteImage::Loading | RemoteImage::ReadyWithoutBody => (None, false),
            }
        } else {
            self.local_source(key)
        };
        if is_remote(key) {
            let mut loading = self.downloads.loading.borrow_mut();
            if settled {
                loading.remove(key);
            } else if loading.len() < MAX_EXTRA || loading.contains(key) {
                loading.insert(key.to_owned());
            } else {
                self.downloads.untracked.set(true);
            }
        }
        if settled {
            let mut extra = self.fallbacks.extra.borrow_mut();
            // Cache admission also bounds diagnostics when misses churn.
            if found.is_none() && extra.len() < MAX_EXTRA {
                tracing::debug!(target: "server_form", key, "UI texture unresolved");
            }
            if extra.len() >= MAX_EXTRA {
                extra.pop_first();
            }
            extra.insert(key.to_owned(), found.clone());
        }
        found
    }
}
