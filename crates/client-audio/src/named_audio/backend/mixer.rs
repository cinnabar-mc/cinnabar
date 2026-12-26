use crate::audio::{engine::MAX_VOICES, voice::VoiceShared};
use rodio::{Source, source::UniformSourceIterator};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

type Samples = Box<dyn Source<Item = f32> + Send>;

struct Entry<S> {
    slot: Arc<()>,
    source: S,
}

struct Slot {
    id: Weak<()>,
    voices: Vec<Weak<VoiceShared>>,
    media: bool,
}

impl Slot {
    fn cancelled(&self) -> bool {
        !self.voices.is_empty()
            && self
                .voices
                .iter()
                .all(|voice| voice.upgrade().is_none_or(|voice| voice.cancelled()))
    }
}

#[derive(Default)]
struct Pending {
    slots: Vec<Slot>,
    queued: Vec<Entry<Samples>>,
}

pub(super) enum Route<'a> {
    Capture(&'a Arc<()>),
    Hardware,
    DirectHardware,
    #[cfg(not(target_arch = "wasm32"))]
    Media,
}

pub(super) struct MixerInput {
    pending: Mutex<Pending>,
    ready: AtomicBool,
    channels: u16,
    rate: u32,
}

/// A pull-driven mix of everything played while capturing.
pub struct CaptureMixer {
    input: Arc<MixerInput>,
    active: Vec<Entry<UniformSourceIterator<Samples, f32>>>,
    incoming: Vec<Entry<Samples>>,
    channel: u16,
}

pub(super) fn mixer(channels: u16, rate: u32) -> (Arc<MixerInput>, CaptureMixer) {
    let input = Arc::new(MixerInput {
        pending: Mutex::default(),
        ready: AtomicBool::new(false),
        channels,
        rate,
    });
    let output = CaptureMixer {
        input: Arc::clone(&input),
        active: Vec::new(),
        incoming: Vec::new(),
        channel: 0,
    };
    (input, output)
}

impl MixerInput {
    /// Counts occupied hardware slots, including sources awaiting conversion or playback.
    pub(super) fn free(&self) -> usize {
        let pending = self.pending.lock().unwrap();
        MAX_VOICES
            - pending
                .slots
                .iter()
                .filter(|slot| !slot.media && slot.id.strong_count() > 0)
                .count()
    }

    /// Uses the slot of a cancelled victim or reserves a new slot before handing off the source.
    pub(super) fn submit(
        &self,
        source: impl Source<Item = f32> + Send + 'static,
        voices: &[Arc<VoiceShared>],
        route: Route<'_>,
    ) -> bool {
        let capture = match route {
            Route::Capture(owner) => Some(owner),
            _ => None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        let media = matches!(route, Route::Media);
        #[cfg(target_arch = "wasm32")]
        let media = false;
        let mut pending = self.pending.lock().unwrap();
        pending.slots.retain(|slot| slot.id.strong_count() > 0);
        let replacement = pending.slots.iter().position(|slot| {
            slot.media == media
                && (capture.is_some()
                    || (matches!(route, Route::DirectHardware)
                        && voices.iter().any(|voice| {
                            voice
                                .replacement()
                                .is_some_and(|victim| victim.ptr_eq(&slot.id))
                        })))
                && slot.cancelled()
        });
        let slot = if let Some(index) = replacement {
            let slot = pending.slots.swap_remove(index);
            slot.id.upgrade().unwrap_or_default()
        } else {
            let limit = if media { 1 } else { MAX_VOICES };
            if pending
                .slots
                .iter()
                .filter(|slot| slot.media == media && slot.id.strong_count() > 0)
                .count()
                >= limit
            {
                return false;
            }
            Arc::new(())
        };
        let discarded = pending
            .queued
            .iter()
            .position(|entry| Arc::ptr_eq(&slot, &entry.slot))
            .map(|index| pending.queued.remove(index));
        for voice in voices {
            voice.submit(capture, &slot);
        }
        pending.slots.push(Slot {
            id: Arc::downgrade(&slot),
            voices: voices.iter().map(Arc::downgrade).collect(),
            media,
        });
        pending.queued.push(Entry {
            slot,
            source: Box::new(source),
        });
        self.ready.store(true, Ordering::Release);
        drop(pending);
        drop(discarded);
        true
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn add(&self, source: impl Source<Item = f32> + Send + 'static) {
        assert!(self.submit(source, &[], Route::Hardware));
    }
}

impl CaptureMixer {
    /// Switches sources only between frames, keeping each interleaved channel aligned.
    fn start_pending(&mut self) {
        {
            let mut pending = self.input.pending.lock().unwrap();
            std::mem::swap(&mut self.incoming, &mut pending.queued);
            self.input.ready.store(false, Ordering::Relaxed);
        }
        for Entry { slot, source } in self.incoming.drain(..) {
            self.active.retain(|entry| !Arc::ptr_eq(&entry.slot, &slot));
            let source = UniformSourceIterator::new(source, self.input.channels, self.input.rate);
            self.active.push(Entry { slot, source });
        }
    }
}

impl Iterator for CaptureMixer {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.channel == 0 && self.input.ready.load(Ordering::Acquire) {
            self.start_pending();
        }
        self.channel += 1;
        if self.channel == self.input.channels {
            self.channel = 0;
        }
        let mut sum = 0.0;
        self.active.retain_mut(|entry| {
            if let Some(value) = entry.source.next() {
                sum += value;
                true
            } else {
                false
            }
        });
        (!self.active.is_empty()).then_some(sum)
    }
}

impl Source for CaptureMixer {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.input.channels
    }

    fn sample_rate(&self) -> u32 {
        self.input.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}
