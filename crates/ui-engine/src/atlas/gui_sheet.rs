//! Fallback hotbar sprite slicing from classic `textures/gui/gui.png` sheets.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use crossbeam_channel::{Receiver, Sender, TrySendError};
use image::{
    Limits,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops,
};

use super::{MAX_SOURCE_SIDE, ServerAtlas, Source, dimensions, reader, source};

/// Extensionless JSON-UI key for `textures/gui/gui.png`.
pub(super) const KEY: &str = "textures/gui/gui";

const _: () = assert!(
    assets::HudTextureRole::GUI_SHEET.len() == KEY.len() + ".png".len(),
    "classic gui sheet constant must match KEY + .png"
);

type Completed = Option<BTreeMap<String, Source>>;

struct Job {
    bytes: Arc<[u8]>,
    cancelled: Arc<AtomicBool>,
    done: Sender<Completed>,
}

impl super::jobs::ImageJob for Job {
    /// Decodes, crops, and PNG-encodes classic `gui.png` hotbar sprites off the frame thread.
    fn run(self) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let sliced = slice_sheet(&self.bytes, &self.cancelled);
        if !self.cancelled.load(Ordering::Acquire) {
            let _ = self.done.try_send(sliced);
        }
    }
}

/// Shares one running slice job and one queued input across all atlases.
fn worker() -> Option<&'static super::jobs::Worker<Job>> {
    static WORKER: OnceLock<Option<super::jobs::Worker<Job>>> = OnceLock::new();
    WORKER
        .get_or_init(|| super::jobs::Worker::new("ui-gui-sheet"))
        .as_ref()
}

/// Runs one browser slice job after the host yields.
#[cfg(target_arch = "wasm32")]
pub(crate) fn run_one() -> bool {
    worker().is_some_and(super::jobs::Worker::run_one)
}

struct SliceState {
    pending: bool,
    retry: Option<Job>,
    sender: Sender<Completed>,
    receiver: Receiver<Completed>,
}

/// Asynchronous `textures/gui/gui.png` slicer scoped to an atlas's active pack lifetime.
pub(super) struct GuiSheetSlices {
    state: RefCell<SliceState>,
    cancelled: Arc<AtomicBool>,
}

impl Default for GuiSheetSlices {
    fn default() -> Self {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        Self {
            state: RefCell::new(SliceState {
                pending: false,
                retry: None,
                sender,
                receiver,
            }),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for GuiSheetSlices {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl GuiSheetSlices {
    /// Queues `slice_sheet` on the background worker if no job for this atlas state is active.
    pub(super) fn request(&self, bytes: &Arc<[u8]>) {
        let mut state = self.state.borrow_mut();
        if state.pending {
            return;
        }
        state.pending = true;
        let job = Job {
            bytes: Arc::clone(bytes),
            cancelled: Arc::clone(&self.cancelled),
            done: state.sender.clone(),
        };
        Self::submit(&mut state, job);
    }

    /// A completion or deferred submission needs a publication poll.
    pub(super) fn completion_waiting(&self) -> bool {
        let state = self.state.borrow();
        state.retry.is_some() || !state.receiver.is_empty()
    }

    /// Collects completed crops, if any, and retries backpressured submissions.
    pub(super) fn collect(&mut self) -> Option<Completed> {
        let state = self.state.get_mut();
        if !state.pending {
            return None;
        }
        if let Some(job) = state.retry.take() {
            Self::submit(state, job);
        }
        let result = state.receiver.try_recv().ok()?;
        state.pending = false;
        Some(result)
    }

    fn submit(state: &mut SliceState, job: Job) {
        let Some(sender) = worker().map(super::jobs::Worker::sender) else {
            let _ = job.done.try_send(None);
            return;
        };
        match sender.try_send(job) {
            Ok(()) => {}
            Err(TrySendError::Full(job)) => state.retry = Some(job),
            Err(TrySendError::Disconnected(job)) => {
                let _ = job.done.try_send(None);
            }
        }
    }
}

/// Crops all hotbar regions out of a classic/HD `textures/gui/gui` image in one pass.
fn slice_sheet(bytes: &[u8], cancelled: &AtomicBool) -> Option<BTreeMap<String, Source>> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let _ = dimensions(bytes)?;
    let mut image_reader = reader(bytes)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    image_reader.limits(limits);
    let sheet = image_reader.decode().ok()?.into_rgba8();
    let (width, height) = sheet.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let [base_w, base_h] = assets::HudTextureRole::GUI_SHEET_SIZE;
    let scale_x = |v: u32| {
        ((u64::from(v) * u64::from(width) + u64::from(base_w / 2)) / u64::from(base_w)) as u32
    };
    let scale_y = |v: u32| {
        ((u64::from(v) * u64::from(height) + u64::from(base_h / 2)) / u64::from(base_h)) as u32
    };
    let mut crops = BTreeMap::new();
    for role in assets::HudTextureRole::HOTBAR_ROLES {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let Some([cx, cy, cw, ch]) = role.gui_sheet_crop() else {
            continue;
        };
        let x0 = scale_x(cx).min(width.saturating_sub(1));
        let x1 = scale_x(cx + cw).clamp(x0 + 1, width);
        let y0 = scale_y(cy).min(height.saturating_sub(1));
        let y1 = scale_y(cy + ch).clamp(y0 + 1, height);
        let region = imageops::crop_imm(&sheet, x0, y0, x1 - x0, y1 - y0).to_image();
        let mut encoded = Vec::new();
        let encoder =
            PngEncoder::new_with_quality(&mut encoded, CompressionType::Fast, FilterType::NoFilter);
        if region.write_with_encoder(encoder).is_err() {
            continue;
        }
        if let Some(cropped) = source(encoded.into()) {
            crops.insert(role_stem(role).to_owned(), cropped);
        }
    }
    Some(crops)
}

/// The extensionless texture key `role` draws from.
fn role_stem(role: assets::HudTextureRole) -> &'static str {
    let path = role.source_path();
    path.strip_suffix(".png").unwrap_or(path)
}

fn canonical_hotbar_stem(key: &str) -> Option<&'static str> {
    assets::HudTextureRole::from_hotbar_texture_key(key).map(role_stem)
}

/// Respells a mixed-case hotbar key as the vanilla one, so every layer finds it under one key;
/// other keys stay as written.
pub(crate) fn canonical_key(key: &str) -> &str {
    if key.bytes().any(|byte| byte.is_ascii_uppercase()) {
        canonical_hotbar_stem(key).unwrap_or(key)
    } else {
        key
    }
}

fn store_hotbar_crops(
    cache: &mut BTreeMap<String, Option<Source>>,
    decoded: Option<&BTreeMap<String, Source>>,
) {
    for role in assets::HudTextureRole::HOTBAR_ROLES {
        let stem = role_stem(role);
        let value = decoded.and_then(|crops| crops.get(stem)).cloned();
        cache.insert(stem.to_owned(), value);
    }
}

impl ServerAtlas {
    /// Whether the active pack itself declares an image directly at `key`.
    pub(super) fn has_direct_image(&self, key: &str) -> bool {
        self.sources.contains_key(key)
            || self
                .pack
                .as_ref()
                .is_some_and(|pack| pack.images.contains_key(key))
    }

    fn direct_image_failed(&self, key: &str) -> bool {
        !self.sources.contains_key(key)
            && self
                .pack
                .as_ref()
                .is_some_and(|pack| matches!(pack.loaded.borrow().get(key), Some(None)))
    }

    /// Reads the pack's own image at `key` without consulting `gui.png` crops.
    pub(super) fn direct_image(&self, key: &str) -> Option<Source> {
        match self.sources.get(key) {
            Some(source) => Some(source.clone()),
            None => self
                .pack
                .as_ref()?
                .image_capped(key, self.work.workers, || self.source_read_limit()),
        }
    }

    /// Whether a missing pack hotbar key can fall back to the pack's `textures/gui/gui`.
    pub(super) fn has_gui_hotbar_fallback(&self, key: &str) -> bool {
        let Some(canonical) = canonical_hotbar_stem(key) else {
            return false;
        };
        !self.hotbar_pack_blocked(key)
            && self.has_direct_image(KEY)
            && !self.direct_image_failed(KEY)
            && self
                .fallbacks
                .gui_sheet_crops
                .borrow()
                .get(canonical)
                .is_none_or(Option::is_some)
    }

    /// Whether a hotbar sprite is waiting on an asynchronous read or slice of `textures/gui/gui`.
    pub(super) fn gui_sheet_read_pending(&self, key: &str) -> bool {
        let Some(canonical) = canonical_hotbar_stem(key) else {
            return false;
        };
        self.has_gui_hotbar_fallback(key)
            && !self.has_direct_image(key)
            && (!self
                .fallbacks
                .gui_sheet_crops
                .borrow()
                .contains_key(canonical)
                || self
                    .pack
                    .as_ref()
                    .is_some_and(|pack| pack.read_pending(KEY)))
    }

    /// Collects completed background `textures/gui/gui` slice crops so readiness and metadata
    /// invalidation publish cleanly.
    pub(super) fn collect_gui_sheet_slices(&mut self) -> bool {
        let Some(decoded) = self.fallbacks.gui_sheet_slices.collect() else {
            return false;
        };
        store_hotbar_crops(self.fallbacks.gui_sheet_crops.get_mut(), decoded.as_ref());
        true
    }

    /// Requests background slicing (or slices inline in tests without workers) for `gui.png`.
    pub(super) fn gui_hotbar_image(&self, key: &str) -> Option<Source> {
        let canonical = canonical_hotbar_stem(key)?;
        if !self.has_gui_hotbar_fallback(key) {
            return None;
        }
        if let Some(found) = self.fallbacks.gui_sheet_crops.borrow().get(canonical) {
            return found.clone();
        }
        let sheet = self.direct_image(KEY)?;
        if self.work.workers {
            self.fallbacks.gui_sheet_slices.request(&sheet.bytes);
            return None;
        }
        let decoded = slice_sheet(&sheet.bytes, &AtomicBool::new(false));
        store_hotbar_crops(
            &mut self.fallbacks.gui_sheet_crops.borrow_mut(),
            decoded.as_ref(),
        );
        self.fallbacks
            .gui_sheet_crops
            .borrow()
            .get(canonical)
            .cloned()
            .flatten()
    }
}
