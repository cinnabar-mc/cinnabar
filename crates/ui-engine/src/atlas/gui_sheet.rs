//! Fallback hotbar and status sprites from the pack's classic GUI sheets.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use assets::HudTextureRole;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use image::{
    GenericImageView, Limits,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops,
};

use super::{MAX_SOURCE_SIDE, ServerAtlas, Source, dimensions, reader, source};

#[derive(Clone, Copy)]
pub(super) enum Sheet {
    Hotbar,
    Icons,
}

impl Sheet {
    /// The sheet and canonical sprite key for a missing standalone texture.
    pub(super) fn for_sprite(key: &str) -> Option<(Self, &'static str)> {
        if let Some(stem) = canonical_hotbar_stem(key) {
            return Some((Self::Hotbar, stem));
        }
        key.strip_prefix("textures/ui/")?;
        let stem = HudTextureRole::STATUS_ICONS
            .iter()
            .map(|&(role, _)| role_stem(role))
            .find(|&stem| stem == key)?;
        Some((Self::Icons, stem))
    }

    /// Extensionless key in the pack image index.
    pub(super) fn key(self) -> &'static str {
        let path = match self {
            Self::Hotbar => HudTextureRole::GUI_SHEET,
            Self::Icons => HudTextureRole::ICONS_SHEET,
        };
        path.strip_suffix(".png").unwrap_or(path)
    }

    /// The sprites a single decode resolves, including misses on a bad sheet.
    fn regions(self) -> impl Iterator<Item = (HudTextureRole, [u32; 4])> {
        let (slots, icons) = match self {
            Self::Hotbar => (HudTextureRole::HOTBAR_ROLES.as_slice(), [].as_slice()),
            Self::Icons => ([].as_slice(), HudTextureRole::STATUS_ICONS.as_slice()),
        };
        slots
            .iter()
            .filter_map(|&role| Some((role, role.gui_sheet_crop()?)))
            .chain(icons.iter().map(|&(role, [x, y])| {
                let [w, h] = role.expected_size();
                (role, [x, y, w, h])
            }))
    }
}

type Completed = Option<BTreeMap<String, Source>>;

struct Job {
    sheet: Sheet,
    bytes: Arc<[u8]>,
    cancelled: Arc<AtomicBool>,
    done: Sender<Completed>,
}

impl super::jobs::ImageJob for Job {
    /// Decodes, crops, and PNG-encodes the sheet's sprites off the frame thread.
    fn run(self) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let sliced = slice_sheet(self.sheet, &self.bytes, &self.cancelled);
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
    pending: Option<Sheet>,
    retry: Option<Job>,
    sender: Sender<Completed>,
    receiver: Receiver<Completed>,
}

/// Asynchronous GUI slicer scoped to an atlas's active pack lifetime.
pub(super) struct GuiSheetSlices {
    state: RefCell<SliceState>,
    cancelled: Arc<AtomicBool>,
}

impl Default for GuiSheetSlices {
    fn default() -> Self {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        Self {
            state: RefCell::new(SliceState {
                pending: None,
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
    /// One sheet at a time. Publishing its crops invalidates the frame, which requests
    /// the other sheet again if it still needs it.
    fn request(&self, sheet: Sheet, bytes: &Arc<[u8]>) {
        let mut state = self.state.borrow_mut();
        if state.pending.is_some() {
            return;
        }
        state.pending = Some(sheet);
        let job = Job {
            sheet,
            bytes: Arc::clone(bytes),
            cancelled: Arc::clone(&self.cancelled),
            done: state.sender.clone(),
        };
        Self::submit(&mut state, job);
    }

    /// Collects completed crops, if any, and retries backpressured submissions.
    fn collect(&mut self) -> Option<(Sheet, Completed)> {
        let state = self.state.get_mut();
        let sheet = state.pending?;
        if let Some(job) = state.retry.take() {
            Self::submit(state, job);
        }
        let result = state.receiver.try_recv().ok()?;
        state.pending = None;
        Some((sheet, result))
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

/// Horizontal extent of a status sprite and its touching neighbors, before scaling.
fn status_span([x, y, w, _]: [u32; 4]) -> [u32; 2] {
    let row = || {
        Sheet::Icons
            .regions()
            .map(|(_, rect)| rect)
            .filter(|r| r[1] == y)
    };
    let mut left = x;
    let mut right = x + w;
    while let Some([start, ..]) = row().find(|[x, _, w, _]| x + w == left) {
        left = start;
    }
    while let Some([_, _, width, _]) = row().find(|[x, ..]| *x == right) {
        right += width;
    }
    [left, right]
}

/// Crops one classic or HD sheet in a single pass.
fn slice_sheet(kind: Sheet, bytes: &[u8], cancelled: &AtomicBool) -> Completed {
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
    let [base_w, base_h] = match kind {
        Sheet::Hotbar => HudTextureRole::GUI_SHEET_SIZE,
        Sheet::Icons => assets::HUD_ICONS_SHEET_SIZE,
    };
    let scale_x = |v: u32| {
        ((u64::from(v) * u64::from(width) + u64::from(base_w / 2)) / u64::from(base_w)) as u32
    };
    let scale_y = |v: u32| {
        ((u64::from(v) * u64::from(height) + u64::from(base_h / 2)) / u64::from(base_h)) as u32
    };
    let crop = |[cx, cy, cw, ch]: [u32; 4]| {
        let x0 = scale_x(cx).min(width.saturating_sub(1));
        let x1 = scale_x(cx + cw).clamp(x0 + 1, width);
        let y0 = scale_y(cy).min(height.saturating_sub(1));
        let y1 = scale_y(cy + ch).clamp(y0 + 1, height);
        imageops::crop_imm(&sheet, x0, y0, x1 - x0, y1 - y0)
    };
    // Crosshair fill continues into unmapped space. Touching another black
    // sprite or sharing a row with the fill does not make a sprite background.
    let black_background = |rect| {
        let slot = crop(rect);
        let (left, top) = slot.offsets();
        let right = left + slot.width();
        let [start, end] = status_span(rect).map(scale_x);
        let end = end.max(right);
        let mut extends = false;
        for (x, y, pixel) in slot.pixels() {
            if pixel[3] == 0 {
                continue;
            }
            if pixel.0 != [0, 0, 0, 255] {
                return false;
            }
            let black = |column| sheet[(column, top + y)] == pixel;
            extends = extends
                || x == 0 && start > 0 && (start - 1..left).all(black)
                || x + 1 == slot.width() && end < width && (right..=end).all(black);
        }
        extends
    };
    let mut crops = BTreeMap::new();
    for (role, rect) in kind.regions() {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let region = crop(rect).to_image();
        if matches!(kind, Sheet::Icons)
            && (region.pixels().all(|pixel| pixel[3] == 0) || black_background(rect))
        {
            continue;
        }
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
fn role_stem(role: HudTextureRole) -> &'static str {
    let path = role.source_path();
    path.strip_suffix(".png").unwrap_or(path)
}

fn canonical_hotbar_stem(key: &str) -> Option<&'static str> {
    HudTextureRole::from_hotbar_texture_key(key).map(role_stem)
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

/// Remember misses as well as hits so a partial sheet is decoded only once.
fn store_crops(
    cache: &mut BTreeMap<String, Option<Source>>,
    sheet: Sheet,
    decoded: Option<&BTreeMap<String, Source>>,
) {
    for (role, _) in sheet.regions() {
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

    /// A corrupt standalone status image fails like an unreadable file. Its
    /// replacement uses the same atlas key, so the decode failure must not stick.
    pub(super) fn retry_status_from_sheet(&mut self, key: &str) -> bool {
        if self.decodes.failed.is_empty()
            || !matches!(Sheet::for_sprite(key), Some((Sheet::Icons, _)))
            || !self.decodes.failed(key)
            || !self.has_direct_image(Sheet::Icons.key())
        {
            return false;
        }
        let direct = self
            .sources
            .remove(key)
            .or_else(|| self.pack.as_mut()?.loaded.get_mut().get_mut(key)?.take());
        if direct.is_none() {
            return false;
        }
        self.decodes.failed.retain(|failed| failed != key);
        self.metadata.revision = self.metadata.revision.wrapping_add(1);
        self.metadata.dirty = true;
        self.revision.bump();
        true
    }

    /// Reads the pack's own image at `key` without consulting sheet crops.
    pub(super) fn direct_image(&self, key: &str) -> Option<Source> {
        match self.sources.get(key) {
            Some(source) => Some(source.clone()),
            None => self
                .pack
                .as_ref()?
                .image_capped(key, self.work.workers, || self.source_read_limit()),
        }
    }

    /// A failed status file can use the sheet. A pending read still takes priority.
    pub(super) fn gui_sheet_fallback(&self, key: &str) -> Option<(Sheet, &'static str)> {
        let (sheet, canonical) = Sheet::for_sprite(key)?;
        if self.has_direct_image(key)
            && (!matches!(sheet, Sheet::Icons) || !self.direct_image_failed(key))
        {
            return None;
        }
        (self.has_direct_image(sheet.key())
            && !self.direct_image_failed(sheet.key())
            && self
                .fallbacks
                .gui_sheet_crops
                .borrow()
                .get(canonical)
                .is_none_or(Option::is_some))
        .then_some((sheet, canonical))
    }

    /// A pending sheet read or crop must not let a lower layer become resident first.
    pub(super) fn gui_sheet_read_pending(&self, key: &str) -> bool {
        !self.hotbar_pack_blocked(key)
            && self.gui_sheet_fallback(key).is_some_and(|(_, canonical)| {
                !self
                    .fallbacks
                    .gui_sheet_crops
                    .borrow()
                    .contains_key(canonical)
            })
    }

    /// Publishes finished crops for the sheet the worker read.
    pub(super) fn collect_gui_sheet_slices(&mut self) -> bool {
        let Some((sheet, decoded)) = self.fallbacks.gui_sheet_slices.collect() else {
            return false;
        };
        store_crops(
            self.fallbacks.gui_sheet_crops.get_mut(),
            sheet,
            decoded.as_ref(),
        );
        true
    }

    /// Requests background slicing, or slices inline on hosts without workers.
    pub(super) fn gui_sheet_image(&self, key: &str) -> Option<Source> {
        let (sheet, canonical) = self.gui_sheet_fallback(key)?;
        if let Some(found) = self.fallbacks.gui_sheet_crops.borrow().get(canonical) {
            return found.clone();
        }
        let image = self.direct_image(sheet.key())?;
        if self.work.workers {
            self.fallbacks.gui_sheet_slices.request(sheet, &image.bytes);
            return None;
        }
        let decoded = slice_sheet(sheet, &image.bytes, &AtomicBool::new(false));
        store_crops(
            &mut self.fallbacks.gui_sheet_crops.borrow_mut(),
            sheet,
            decoded.as_ref(),
        );
        decoded?.remove(canonical)
    }
}
