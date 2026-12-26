use crate::audio::{
    engine::MAX_VOICES,
    voice::{BufferedVoice, VoiceShared, VoiceSource, unbounded_voice_hint},
};
use rodio::{
    Source,
    source::{Delay, UniformSourceIterator},
};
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

/// A delay before a single voice can add silence, but never a second audio track.
fn voice_only(source: &dyn Any) -> bool {
    source.is::<VoiceSource>()
        || source.is::<BufferedVoice>()
        || source.is::<Delay<VoiceSource>>()
        || source.is::<Delay<BufferedVoice>>()
}

enum MixerSource {
    Original(Samples),
    Converted(Box<Playback>),
}

impl MixerSource {
    /// Delay adds its remaining silence to both bounds. Loosening the stopped voice's
    /// hint leaves that silence intact but removes the upper bound. A mix or a source
    /// with an independent length does not forward that change.
    fn stopped(&self) -> bool {
        let Self::Original(source) = self else {
            return false;
        };
        let (lower, upper) = source.size_hint();
        upper == Some(lower)
            && (lower == 0 || unbounded_voice_hint(source.as_ref()) == (lower, None))
    }

    /// An adapter can still emit independent audio after all observed voices stop.
    /// A nonzero lower bound guarantees a tail without pulling any samples.
    fn tail(self, input: &MixerInput) -> Option<Self> {
        if self.stopped() {
            return None;
        }
        if let Self::Original(source) = &self
            && source.size_hint().0 > 0
        {
            return Some(self);
        }
        let mut source = self.convert(input);
        source.peek()?;
        Some(Self::Converted(source))
    }

    /// Keep a matching fixed-format source's size hints available during playback.
    fn start(self, input: &MixerInput) -> Self {
        if let Self::Original(source) = &self
            && source.current_frame_len().is_none()
            && source.channels() == input.channels
            && source.sample_rate() == input.rate
        {
            return self;
        }
        Self::Converted(self.convert(input))
    }

    fn convert(self, input: &MixerInput) -> Box<Playback> {
        match self {
            Self::Original(source) => {
                Box::new(UniformSourceIterator::new(source, input.channels, input.rate).peekable())
            }
            Self::Converted(source) => source,
        }
    }

    fn next(&mut self) -> Option<f32> {
        match self {
            Self::Original(source) => source.next(),
            Self::Converted(source) => source.next(),
        }
    }
}

struct Entry {
    slot: Arc<()>,
    source: MixerSource,
    voice_only: bool,
}

struct Slot {
    id: Weak<()>,
    voices: Vec<Weak<VoiceShared>>,
    media: bool,
    voice_only: bool,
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
    queued: Vec<Entry>,
}

impl Pending {
    /// The last entry for a slot is its current source. An older tail may still be draining.
    fn replacement(
        &self,
        route: &Route<'_>,
        voices: &[Arc<VoiceShared>],
        full: bool,
    ) -> Option<(usize, Option<usize>)> {
        self.slots.iter().enumerate().find_map(|(index, slot)| {
            if !(full || slot.voice_only) || !slot.replaceable(route, voices) {
                return None;
            }
            let queued = self
                .queued
                .iter()
                .rposition(|entry| slot.id.as_ptr() == Arc::as_ptr(&entry.slot));
            if queued.is_none()
                && (voices.is_empty() || (!slot.voice_only && slot.id.strong_count() != 1))
            {
                return None;
            }
            Some((index, queued))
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
    active: Vec<Entry>,
    incoming: Vec<Entry>,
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
        let (slot, discarded) = loop {
            pending.slots.retain(|slot| slot.id.strong_count() > 0);
            let full = pending
                .slots
                .iter()
                .filter(|slot| slot.media == media)
                .count()
                >= limit;
            let Some((index, queued)) = pending.replacement(&route, voices, full) else {
                if full {
                    return false;
                }
                break (Arc::new(()), None);
            };
            let id = pending.slots[index].id.clone();
            let Some(position) = queued else {
                pending.slots.swap_remove(index);
                break (id.upgrade().unwrap_or_default(), None);
            };
            let entry = pending.queued.remove(position);
            if pending.slots[index].voice_only {
                pending.slots.swap_remove(index);
                break (Arc::clone(&entry.slot), Some(entry));
            }
            pending.slots[index].voices.clear();
            drop(pending);
            let Entry { slot, source, .. } = entry;
            let tail = source.tail(self);
            pending = self.pending.lock().unwrap();
            if let Some(source) = tail {
                // Only one predecessor and one successor can own the slot. Further replacements
                // may discard the queued successor only when it has no audio of its own.
                let allow_successor = !voices.is_empty() && Arc::strong_count(&slot) == 1;
                pending.queued.push(Entry {
                    slot: Arc::clone(&slot),
                    source,
                    voice_only: false,
                });
                self.ready.store(true, Ordering::Release);
                if !allow_successor {
                    continue;
                }
            }
            pending.slots.retain(|entry| !entry.id.ptr_eq(&id));
            break (slot, None);
        };
        for voice in voices {
            voice.submit(capture, &slot);
        }
        let voice_only = voice_only(&source);
        pending.slots.push(Slot {
            id: Arc::downgrade(&slot),
            voices: voices.iter().map(Arc::downgrade).collect(),
            media,
            voice_only,
        });
        pending.queued.push(Entry {
            slot,
            source: MixerSource::Original(Box::new(source)),
            voice_only,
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
        for Entry {
            slot,
            source,
            voice_only,
        } in self.incoming.drain(..)
        {
            if Arc::strong_count(&slot) > 1 {
                self.active.retain(|old| {
                    !Arc::ptr_eq(&old.slot, &slot) || (!old.voice_only && !old.source.stopped())
                });
            }
            let source = source.start(&self.input);
            self.active.push(Entry {
                slot,
                source,
                voice_only,
            });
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

#[cfg(test)]
mod tests;
