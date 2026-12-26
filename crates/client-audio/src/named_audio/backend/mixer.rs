use crate::audio::{
    engine::MAX_VOICES,
    voice::{VoiceShared, VoiceSource},
};
use rodio::{Source, source::UniformSourceIterator};
use std::{
    any::Any,
    iter::Peekable,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

type Samples = Box<dyn Source<Item = f32> + Send>;
type Playback = Peekable<UniformSourceIterator<Samples, f32>>;

enum Queued {
    Waiting(Samples),
    Started(Box<Playback>),
}

impl Queued {
    /// Converts at first pull, preserving any sample inspected while reclaiming a slot.
    fn start(self, input: &MixerInput) -> Playback {
        match self {
            Self::Waiting(source) => {
                UniformSourceIterator::new(source, input.channels, input.rate).peekable()
            }
            Self::Started(source) => *source,
        }
    }
}

struct Entry<S> {
    slot: Arc<()>,
    source: S,
}

struct Slot {
    id: Weak<()>,
    voices: Vec<Weak<VoiceShared>>,
    media: bool,
    bare_voice: bool,
}

impl Slot {
    /// Captures can reuse any stopped voice. Direct hardware playback must have won this slot.
    fn replaceable(&self, route: &Route<'_>, incoming: &[Arc<VoiceShared>]) -> bool {
        let eligible = match route {
            Route::Capture(_) => true,
            Route::DirectHardware => incoming.iter().any(|voice| {
                voice
                    .replacement()
                    .is_some_and(|victim| victim.ptr_eq(&self.id))
            }),
            _ => false,
        };
        eligible
            && !self.voices.is_empty()
            && self
                .voices
                .iter()
                .all(|voice| voice.upgrade().is_none_or(|voice| voice.cancelled()))
    }
}

#[derive(Default)]
struct Pending {
    slots: Vec<Slot>,
    queued: Vec<Entry<Queued>>,
}

impl Pending {
    /// One queued successor may replace an active entry while its independent audio drains.
    fn replacement(
        &self,
        route: &Route<'_>,
        voices: &[Arc<VoiceShared>],
        full: bool,
    ) -> Option<(usize, Option<usize>)> {
        self.slots.iter().enumerate().find_map(|(index, slot)| {
            if !(full || slot.bare_voice) || !slot.replaceable(route, voices) {
                return None;
            }
            let queued = self
                .queued
                .iter()
                .position(|entry| slot.id.as_ptr() == Arc::as_ptr(&entry.slot));
            if queued.is_none() && (slot.id.strong_count() != 1 || voices.is_empty()) {
                return None;
            }
            Some((index, queued.filter(|_| !slot.bare_voice)))
        })
    }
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
    active: Vec<Entry<Playback>>,
    incoming: Vec<Entry<Queued>>,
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
        let limit = if media { 1 } else { MAX_VOICES };
        let slot = loop {
            pending.slots.retain(|slot| slot.id.strong_count() > 0);
            let full = pending
                .slots
                .iter()
                .filter(|slot| slot.media == media)
                .count()
                >= limit;
            let Some((index, adapted)) = pending.replacement(&route, voices, full) else {
                if full {
                    return false;
                }
                break Arc::new(());
            };
            let id = pending.slots[index].id.clone();
            let Some(position) = adapted else {
                pending.slots.swap_remove(index);
                break id.upgrade().unwrap_or_default();
            };

            // A composite source may still carry independent audio after all its voices stop.
            pending.slots[index].voices.clear();
            let Entry { slot, source } = pending.queued.remove(position);
            drop(pending);
            let mut source = source.start(self);
            if source.peek().is_none() {
                drop(source);
                pending = self.pending.lock().unwrap();
                pending.slots.retain(|entry| !entry.id.ptr_eq(&id));
                break slot;
            }
            pending = self.pending.lock().unwrap();
            pending.queued.push(Entry {
                slot,
                source: Queued::Started(Box::new(source)),
            });
            self.ready.store(true, Ordering::Release);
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
            bare_voice: (&source as &dyn Any).is::<VoiceSource>(),
        });
        pending.queued.push(Entry {
            slot,
            source: Queued::Waiting(Box::new(source)),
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
            let source = source.start(&self.input);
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
