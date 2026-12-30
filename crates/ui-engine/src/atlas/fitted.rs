//! Bounded image decodes, fitted to a shared page or a slot, whose inputs and completions follow
//! their atlas lifetime.

use super::{PAGE_SIDE, Source, image_slots::SlotImage};
use crossbeam_channel::{Receiver, Sender, TrySendError};
use render_model::UiTexturePage;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

/// `size` scaled down, keeping its aspect, so neither side exceeds `side`.
pub(super) fn fitted(size: [u32; 2], side: u32) -> [u32; 2] {
    let largest = size[0].max(size[1]);
    if largest <= side {
        return size;
    }
    size.map(|edge| (u64::from(edge) * u64::from(side) / u64::from(largest)).max(1) as u32)
}

impl Source {
    /// Whether the image is too large for a shared page, which then holds only a downscale.
    pub(super) fn is_fitted(&self) -> bool {
        self.size.into_iter().any(|side| side > PAGE_SIDE)
    }
}

/// A finished decode: texels to pack onto a shared page, or a whole slot page.
#[derive(Debug, PartialEq)]
pub(super) enum Decoded {
    Texels(Vec<u8>),
    Page(UiTexturePage),
}

type Completed = (String, Option<Decoded>);

struct Job {
    key: String,
    bytes: Arc<[u8]>,
    size: [u32; 2],
    slot: Option<SlotImage>,
    cancelled: Arc<AtomicBool>,
    done: Sender<Completed>,
}

impl super::jobs::ImageJob for Job {
    /// Skips retired inputs and never blocks a shared worker while publishing pixels.
    fn run(self) {
        self.run_with(super::decode);
    }
}

impl Job {
    /// Checks lifetime before decode and again before publishing its owned result.
    fn run_with(self, decode: impl FnOnce(&[u8], [u32; 2]) -> Option<Vec<u8>>) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let decoded = decode(&self.bytes, self.size).and_then(|texels| match self.slot {
            Some(slot) => slot.page(&texels).map(Decoded::Page),
            None => Some(Decoded::Texels(texels)),
        });
        if !self.cancelled.load(Ordering::Acquire) {
            let _ = self.done.try_send((self.key, decoded));
        }
    }
}

/// Shares one executing and one queued fitted decode across atlases.
fn worker() -> Option<&'static super::jobs::Worker<Job>> {
    static WORKER: OnceLock<Option<super::jobs::Worker<Job>>> = OnceLock::new();
    WORKER
        .get_or_init(|| super::jobs::Worker::new("ui-fitted-images"))
        .as_ref()
}

/// Runs one queued browser decode after the host yields.
#[cfg(target_arch = "wasm32")]
pub(crate) fn run_one() -> bool {
    worker().is_some_and(super::jobs::Worker::run_one)
}

/// One outstanding input or completion per atlas; dropping the owner cancels its queued work.
pub(super) struct FittedDecodes {
    pending: Option<String>,
    retry: Option<Job>,
    sender: Sender<Completed>,
    receiver: Receiver<Completed>,
    cancelled: Arc<AtomicBool>,
}

impl Default for FittedDecodes {
    fn default() -> Self {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        Self {
            pending: None,
            retry: None,
            sender,
            receiver,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for FittedDecodes {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl FittedDecodes {
    /// Keeps the reservation until its result is consumed, including time spent waiting to submit.
    pub(super) fn pending(&self) -> Option<&str> {
        self.pending.as_deref()
    }

    /// Whether a finished decode or a retry waits for the next [`Self::collect`].
    pub(super) fn completion_waiting(&self) -> bool {
        self.pending.is_some() && (self.retry.is_some() || !self.receiver.is_empty())
    }

    /// Whether a submitted decode has not finished yet.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn in_flight(&self) -> bool {
        self.pending.is_some() && self.receiver.is_empty() && self.retry.is_none()
    }

    /// Whether a full worker queue refused the last job, which the next collection submits again.
    #[cfg(test)]
    pub(super) fn refused(&self) -> bool {
        self.retry.is_some()
    }

    /// Admits one source without decoding inline or retaining later misses on backpressure.
    pub(super) fn request(&mut self, key: &str, source: &Source) {
        self.request_to(key, source, None, worker().map(super::jobs::Worker::sender));
    }

    /// [`Self::request`] for an image drawn from its own slot, finishing the slot's page too.
    pub(super) fn request_page(&mut self, key: &str, source: &Source, slot: SlotImage) {
        self.request_to(
            key,
            source,
            Some(slot),
            worker().map(super::jobs::Worker::sender),
        );
    }

    /// Applies the same reservation policy to a supplied bounded worker queue.
    fn request_to(
        &mut self,
        key: &str,
        source: &Source,
        slot: Option<SlotImage>,
        sender: Option<&Sender<Job>>,
    ) {
        if self.pending.is_some() {
            return;
        }
        self.pending = Some(key.to_owned());
        let job = Job {
            key: key.to_owned(),
            bytes: Arc::clone(&source.bytes),
            size: slot.map_or(source.packed, |slot| slot.size),
            slot,
            cancelled: Arc::clone(&self.cancelled),
            done: self.sender.clone(),
        };
        self.submit(job, sender);
    }

    /// Retries a retained input and releases its reservation only on terminal consumption.
    pub(super) fn collect(&mut self) -> Option<Completed> {
        self.pending.as_ref()?;
        if let Some(job) = self.retry.take() {
            self.submit(job, worker().map(super::jobs::Worker::sender));
        }
        let result = self.receiver.try_recv().ok()?;
        self.pending = None;
        Some(result)
    }

    /// Retains exactly one queued input or reports unavailable workers without blocking.
    fn submit(&mut self, job: Job, sender: Option<&Sender<Job>>) {
        let Some(sender) = sender else {
            let _ = job.done.try_send((job.key, None));
            return;
        };
        match sender.try_send(job) {
            Ok(()) => {}
            Err(TrySendError::Full(job)) => self.retry = Some(job),
            Err(TrySendError::Disconnected(job)) => {
                let _ = job.done.try_send((job.key, None));
            }
        }
    }
}

#[cfg(test)]
mod tests;
