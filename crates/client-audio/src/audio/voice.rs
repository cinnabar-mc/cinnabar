//! One playing sound: a resampling stereo source driven by atomics the engine updates per frame.

use super::recordings::StopSignal;
use rodio::Source;
use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};

/// Fixed voice output rate; rodio's mixer converts to the device rate.
pub const OUTPUT_RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 64;
const GAIN_SLEW: f32 = 0.002;

/// Decoded PCM16 shared between the cache and every voice playing it.
#[derive(Debug)]
pub struct Pcm {
    pub channels: u8,
    pub rate: u32,
    pub samples: Arc<[i16]>,
}

impl Pcm {
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }
}

/// The mixer that received the source. Recording ownership ends even if a caller keeps its mixer.
#[derive(Debug)]
struct VoiceSink {
    slot: Weak<()>,
    capture: Option<Weak<()>>,
}

/// Engine-to-mixer control block for one voice.
#[derive(Debug)]
pub struct VoiceShared {
    sinks: Mutex<Vec<VoiceSink>>,
    playback: OnceLock<Weak<Playback>>,
    replacement: OnceLock<Weak<()>>,
    stop: OnceLock<Arc<StopSignal>>,
    cancel: AtomicBool,
    done: AtomicBool,
    gain: AtomicU32,
    pan: AtomicU32,
    pitch: f32,
}

impl VoiceShared {
    pub fn new(gain: f32, pan: f32, pitch: f32) -> Arc<Self> {
        Arc::new(Self {
            sinks: Mutex::default(),
            playback: OnceLock::new(),
            replacement: OnceLock::new(),
            stop: OnceLock::new(),
            cancel: AtomicBool::new(false),
            done: AtomicBool::new(false),
            gain: AtomicU32::new(finite_or(gain, 0.0).to_bits()),
            pan: AtomicU32::new(finite_or(pan, 0.0).to_bits()),
            pitch: finite_or(pitch, 1.0),
        })
    }

    pub fn set(&self, gain: f32, pan: f32) {
        self.gain
            .store(finite_or(gain, 0.0).to_bits(), Ordering::Relaxed);
        self.pan
            .store(finite_or(pan, 0.0).to_bits(), Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// A cancelled voice with no known hardware submission can release its controls immediately.
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire) || (self.cancelled() && !self.on_hardware())
    }

    /// A cloned cursor may still be playing elsewhere or waiting for submission.
    pub(super) fn detached_capture(&self) -> bool {
        let sinks = self.sinks.lock().unwrap();
        if sinks.is_empty() {
            return false;
        }
        if self
            .playback
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|p| p.waiting.load(Ordering::Acquire) != 0)
        {
            return false;
        }
        sinks.iter().all(|sink| {
            sink.slot.strong_count() == 0
                || sink
                    .capture
                    .as_ref()
                    .is_some_and(|owner| owner.strong_count() == 0)
        })
    }

    /// Whether the source still plays on hardware or in the current capture.
    pub(super) fn playing(&self) -> bool {
        !self.cancelled() && !self.finished() && !self.detached_capture()
    }

    /// Associates each submitted cursor with its own mixer slot.
    pub(crate) fn submit(&self, capture: Option<&Arc<()>>, slot: &Arc<()>) {
        let mut sinks = self.sinks.lock().unwrap();
        sinks.retain(|sink| sink.slot.strong_count() != 0);
        sinks.push(VoiceSink {
            slot: Arc::downgrade(slot),
            capture: capture.map(Arc::downgrade),
        });
    }

    pub(super) fn on_hardware(&self) -> bool {
        self.hardware_slot().is_some()
    }

    /// Identifies a submitted hardware slot this voice can take over when played directly.
    pub(super) fn hardware_slot(&self) -> Option<Weak<()>> {
        self.sinks
            .lock()
            .unwrap()
            .iter()
            .find(|sink| sink.capture.is_none() && sink.slot.strong_count() != 0)
            .map(|sink| sink.slot.clone())
    }

    pub(super) fn replace(&self, slot: Weak<()>) {
        self.replacement
            .set(slot)
            .expect("one hardware victim per voice");
    }

    pub(crate) fn replacement(&self) -> Option<&Weak<()>> {
        self.replacement.get()
    }

    /// Keeps the last mix and shares only a stop signal once recording has ended.
    pub(super) fn detach(&self, stop: Arc<StopSignal>) {
        self.stop.set(stop).expect("a voice is detached once");
    }

    /// Whether the engine has asked the mixer to end this voice.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire) || self.stop.get().is_some_and(|stop| stop.cancelled())
    }
}

/// Keeps malformed controls out of the mixer state.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

fn load(cell: &AtomicU32) -> f32 {
    f32::from_bits(cell.load(Ordering::Relaxed))
}

pub struct VoiceSource {
    pcm: Arc<Pcm>,
    shared: Arc<VoiceShared>,
    position: f64,
    step: f64,
    block: [[f32; 2]; BLOCK_FRAMES],
    cursor: usize,
    filled: usize,
    looping: bool,
    repeats: u32,
    gain: f32,
    pending_right: Option<f32>,
}

impl VoiceSource {
    pub fn new(pcm: Arc<Pcm>, shared: Arc<VoiceShared>, looping: bool) -> Self {
        let gain = load(&shared.gain);
        let step = f64::from(pcm.rate) * f64::from(shared.pitch.max(0.01)) / f64::from(OUTPUT_RATE);
        Self {
            pcm,
            shared,
            position: 0.0,
            step,
            block: [[0.0; 2]; BLOCK_FRAMES],
            cursor: 0,
            filled: 0,
            looping,
            repeats: 0,
            gain,
            pending_right: None,
        }
    }

    /// Retains the route and stop controls even when Rodio caches the entire voice.
    pub fn buffered(self) -> BufferedVoice {
        self.controlled(Source::buffered)
    }

    /// Keep a short, fully cached loop under engine control.
    pub fn repeat_infinite(self) -> ControlledSource<rodio::source::Repeat<Self>, true> {
        self.controlled(Source::repeat_infinite)
    }

    /// Place the control outside adapters that can outlive the input samples.
    pub(crate) fn controlled<S, const ENGINE_FORMAT: bool>(
        self,
        adapt: impl FnOnce(Self) -> S,
    ) -> ControlledSource<S, ENGINE_FORMAT> {
        let playback = Arc::new(Playback {
            shared: Arc::clone(&self.shared),
            outermost: self.shared.playback.get().is_none(),
            waiting: AtomicUsize::new(0),
        });
        if playback.outermost {
            self.shared
                .playback
                .set(Arc::downgrade(&playback))
                .expect("one outer cursor per voice");
        }
        ControlledSource {
            samples: adapt(self),
            cursor: Some(Cursor::new(playback)),
        }
    }

    /// Reuses one decoder result, pitch and cancellation handle for every repeat.
    pub(super) fn with_repeats(mut self, repeats: u32) -> Self {
        self.repeats = repeats;
        self
    }

    /// Returns the control block shared with the engine for this source.
    pub(crate) fn shared(&self) -> &Arc<VoiceShared> {
        &self.shared
    }

    /// Whether a staged source can retire without advancing its sample position.
    pub(super) fn cancelled(&self) -> bool {
        self.shared.cancelled()
    }

    /// The pitch consumed by the resampler, exposed only for playback regressions.
    #[cfg(test)]
    pub(super) fn pitch(&self) -> f32 {
        self.shared.pitch
    }

    /// Interpolates immutable PCM ahead of playback. Live controls apply when each frame is read.
    fn refill(&mut self) {
        let frames = self.pcm.frames();
        let channels = usize::from(self.pcm.channels);
        self.cursor = 0;
        self.filled = 0;
        if frames == 0 {
            return;
        }
        let samples = &self.pcm.samples;
        for frame in &mut self.block {
            if self.position >= frames as f64 {
                if !self.looping {
                    // A high resampling step can cross several short passes at once.
                    let passes = (self.position / frames as f64) as u32;
                    if passes > self.repeats {
                        break;
                    }
                    self.repeats -= passes;
                }
                self.position %= frames as f64;
            }
            let base = self.position as usize;
            let fraction = (self.position - base as f64) as f32;
            let next = if base + 1 < frames {
                base + 1
            } else if self.looping || self.repeats > 0 {
                0
            } else {
                base
            };
            let mix = |channel: usize| {
                let a = f32::from(samples[base * channels + channel]) / 32768.0;
                let b = f32::from(samples[next * channels + channel]) / 32768.0;
                a + (b - a) * fraction
            };
            let left = mix(0);
            *frame = [left, if channels >= 2 { mix(1) } else { left }];
            self.position += self.step;
            self.filled += 1;
        }
    }

    /// A buffer can read to EOF before playback begins. Its last cursor reports completion.
    fn finish(&self) {
        if self.shared.playback.get().is_none() {
            self.shared.done.store(true, Ordering::Release);
        }
    }
}

impl Drop for VoiceSource {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Iterator for VoiceSource {
    type Item = f32;

    fn size_hint(&self) -> (usize, Option<usize>) {
        report_voice(&self.shared);
        if UNBOUNDED_HINT.is_set() {
            return (0, None);
        }
        let pending = usize::from(self.pending_right.is_some());
        (pending, self.shared.cancelled().then_some(pending))
    }

    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.pending_right.take() {
            return Some(right);
        }
        if self.shared.cancelled() {
            self.finish();
            return None;
        }
        if self.cursor == self.filled {
            self.refill();
            if self.filled == 0 {
                self.finish();
                return None;
            }
        }
        self.gain += (load(&self.shared.gain) - self.gain) * GAIN_SLEW;
        let [mut left, mut right] = self.block[self.cursor];
        self.cursor += 1;
        if self.pcm.channels < 2 {
            let pan = load(&self.shared.pan).clamp(-1.0, 1.0);
            left *= 1.0 - pan.max(0.0);
            right *= 1.0 + pan.min(0.0);
        }
        self.pending_right = Some(right * self.gain);
        Some(left * self.gain)
    }
}

scoped_tls::scoped_thread_local!(static UNBOUNDED_HINT: ());

/// Check whether an adapter forwards a cancelled voice's remaining sample count.
pub(crate) fn unbounded_voice_hint(source: &dyn Source<Item = f32>) -> (usize, Option<usize>) {
    UNBOUNDED_HINT.set(&(), || source.size_hint())
}

scoped_tls::scoped_thread_local!(static VOICE_QUERY: RefCell<Vec<Arc<VoiceShared>>>);

/// Rodio adapters forward metadata queries without exposing their sources. Borrow the
/// caller's collection only during these queries, without pulling any PCM.
pub(crate) fn observe_voices(source: &impl Source<Item = f32>) -> Vec<Arc<VoiceShared>> {
    let voices = RefCell::new(Vec::new());
    VOICE_QUERY.set(&voices, || {
        let _ = source.current_frame_len();
        let _ = source.channels();
        let _ = source.sample_rate();
        let _ = source.total_duration();
        let _ = source.size_hint();
    });
    voices.into_inner()
}

fn report_voice(shared: &Arc<VoiceShared>) {
    if !VOICE_QUERY.is_set() {
        return;
    }
    VOICE_QUERY.with(|voices| {
        let mut voices = voices.borrow_mut();
        if !voices.iter().any(|voice| Arc::ptr_eq(voice, shared)) {
            voices.push(Arc::clone(shared));
        }
    });
}

#[derive(Debug)]
struct Playback {
    shared: Arc<VoiceShared>,
    outermost: bool,
    waiting: AtomicUsize,
}

impl Drop for Playback {
    fn drop(&mut self) {
        if self.outermost {
            self.shared.done.store(true, Ordering::Release);
        }
    }
}

/// One mixer entry can contain several clones, or outlast the cursor it played.
struct Cursor {
    playback: Arc<Playback>,
    waiting: AtomicBool,
}

impl Cursor {
    fn new(playback: Arc<Playback>) -> Self {
        playback.waiting.fetch_add(1, Ordering::Relaxed);
        Self {
            playback,
            waiting: AtomicBool::new(true),
        }
    }

    fn release(&self) {
        if self.waiting.swap(false, Ordering::AcqRel) {
            self.playback.waiting.fetch_sub(1, Ordering::Release);
        }
    }
}

impl Clone for Cursor {
    fn clone(&self) -> Self {
        Self::new(Arc::clone(&self.playback))
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        self.release();
    }
}

pub type BufferedVoice = ControlledSource<rodio::source::Buffered<VoiceSource>, true>;

/// A cursor whose route and stop controls outlive any input read ahead by the adapter.
#[derive(Clone)]
pub struct ControlledSource<S, const ENGINE_FORMAT: bool> {
    samples: S,
    cursor: Option<Cursor>,
}

impl<S, const ENGINE_FORMAT: bool> ControlledSource<S, ENGINE_FORMAT> {
    fn report(&self) {
        if VOICE_QUERY.is_set()
            && let Some(cursor) = &self.cursor
        {
            cursor.release();
            report_voice(&cursor.playback.shared);
        }
    }
}

impl<S: Iterator<Item = f32>, const ENGINE_FORMAT: bool> Iterator
    for ControlledSource<S, ENGINE_FORMAT>
{
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let playback = &self.cursor.as_ref()?.playback;
        if !playback.shared.cancelled()
            && let Some(sample) = self.samples.next()
        {
            return Some(sample);
        }
        self.cursor = None;
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.report();
        if self
            .cursor
            .as_ref()
            .is_none_or(|c| c.playback.shared.cancelled())
        {
            (0, (!UNBOUNDED_HINT.is_set()).then_some(0))
        } else {
            (0, self.samples.size_hint().1)
        }
    }
}

impl<S: Source<Item = f32>, const ENGINE_FORMAT: bool> Source
    for ControlledSource<S, ENGINE_FORMAT>
{
    fn current_frame_len(&self) -> Option<usize> {
        self.report();
        if ENGINE_FORMAT {
            None
        } else {
            self.samples.current_frame_len()
        }
    }

    fn channels(&self) -> u16 {
        self.report();
        if ENGINE_FORMAT {
            2
        } else {
            self.samples.channels()
        }
    }

    fn sample_rate(&self) -> u32 {
        self.report();
        if ENGINE_FORMAT {
            OUTPUT_RATE
        } else {
            self.samples.sample_rate()
        }
    }

    fn total_duration(&self) -> Option<Duration> {
        self.report();
        self.samples.total_duration()
    }
}

impl Source for VoiceSource {
    fn current_frame_len(&self) -> Option<usize> {
        report_voice(&self.shared);
        None
    }

    fn channels(&self) -> u16 {
        report_voice(&self.shared);
        2
    }

    fn sample_rate(&self) -> u32 {
        report_voice(&self.shared);
        OUTPUT_RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        report_voice(&self.shared);
        None
    }
}

/// Distance curve a sound definition selects, as the native mixer applies it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Rolloff {
    /// Full volume within `min`, then `min / distance`, which stops falling at `max`.
    Inverse { min: f32, max: f32 },
    /// Full volume at the source, silent at `max`.
    Linear { max: f32 },
}

impl Rolloff {
    const DEFAULT_MIN: f32 = 1.0;
    const DEFAULT_MAX: f32 = 10_000.0;

    /// Reads a definition's optional distances; absent, zero and negative pairs get the default.
    pub(super) fn from_definition(min: Option<f32>, max: Option<f32>) -> Self {
        let (min, max) = (min.unwrap_or(0.0), max.unwrap_or(0.0));
        if min > 0.0 {
            let max = if max > 0.0 { max } else { Self::DEFAULT_MAX };
            Self::Inverse { min, max }
        } else if min == 0.0 && max > 0.0 {
            Self::Linear { max }
        } else {
            Self::Inverse {
                min: Self::DEFAULT_MIN,
                max: Self::DEFAULT_MAX,
            }
        }
    }

    /// Gain at `distance` blocks from the listener.
    pub(super) fn gain(self, distance: f32) -> f32 {
        if !distance.is_finite() {
            return 0.0;
        }
        match self {
            Self::Inverse { min, max } => {
                if distance <= min {
                    1.0
                } else {
                    min / distance.min(max.max(min))
                }
            }
            Self::Linear { max } => ((max - distance) / max).clamp(0.0, 1.0),
        }
    }
}

/// Linear falloff from full volume at `min` to silence at `max` blocks.
pub(super) fn attenuation(distance: f32, min: f32, max: f32) -> f32 {
    if !distance.is_finite() {
        return 0.0;
    }
    if distance <= min {
        return 1.0;
    }
    if max <= min {
        return 0.0;
    }
    ((max - distance) / (max - min)).clamp(0.0, 1.0)
}

/// Stereo pan in `[-1, 1]` for a source at `delta` from the listener, `right` the listener's right axis.
pub(super) fn pan_for(delta: [f32; 3], right: [f32; 3]) -> f32 {
    let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    if distance < 1.0e-3 {
        return 0.0;
    }
    let across = (delta[0] * right[0] + delta[1] * right[1] + delta[2] * right[2]) / distance;
    across * (distance / 2.0).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(samples: Vec<i16>, channels: u8, rate: u32) -> Arc<Pcm> {
        Arc::new(Pcm {
            channels,
            rate,
            samples: samples.into(),
        })
    }

    #[test]
    fn review_non_finite_controls_cannot_poison_a_voice() {
        let shared = VoiceShared::new(1.0, 0.0, f32::INFINITY);
        let mut source = VoiceSource::new(pcm(vec![1000; 4], 1, OUTPUT_RATE), shared.clone(), true);
        shared.set(f32::NAN, f32::NAN);
        assert!(source.by_ref().take(32).all(|sample| sample.is_finite()));
        shared.set(1.0, 0.0);
        assert!(source.take(32).all(|sample| sample.is_finite()));
    }

    #[test]
    fn attenuation_is_linear_between_bounds() {
        assert_eq!(attenuation(0.0, 0.0, 16.0), 1.0);
        assert!((attenuation(8.0, 0.0, 16.0) - 0.5).abs() < 1e-6);
        assert_eq!(attenuation(16.0, 0.0, 16.0), 0.0);
        assert_eq!(attenuation(40.0, 0.0, 16.0), 0.0);
        assert_eq!(attenuation(90.0, 100.0, 200.0), 1.0);
        assert_eq!(attenuation(f32::NAN, 0.0, 16.0), 0.0);
    }

    #[test]
    fn rolloff_follows_the_definitions_distances() {
        let default = Rolloff::from_definition(None, None);
        assert_eq!(default.gain(0.5), 1.0);
        assert!((default.gain(8.0) - 0.125).abs() < 1e-6);
        assert_eq!(default, Rolloff::from_definition(Some(-1.0), Some(16.0)));
        assert_eq!(default, Rolloff::from_definition(Some(f32::NAN), None));

        let linear = Rolloff::from_definition(None, Some(16.0));
        assert_eq!(linear.gain(0.0), 1.0);
        assert!((linear.gain(8.0) - 0.5).abs() < 1e-6);
        assert_eq!(linear.gain(40.0), 0.0);

        let inverse = Rolloff::from_definition(Some(5.0), Some(20.0));
        assert_eq!(inverse.gain(5.0), 1.0);
        assert!((inverse.gain(10.0) - 0.5).abs() < 1e-6);
        assert!(
            (inverse.gain(40.0) - 0.25).abs() < 1e-6,
            "stops falling at max"
        );
        assert_eq!(inverse.gain(f32::NAN), 0.0);
    }

    #[test]
    fn pan_follows_the_listener_right_axis() {
        assert!(pan_for([4.0, 0.0, 0.0], [1.0, 0.0, 0.0]) > 0.9);
        assert!(pan_for([-4.0, 0.0, 0.0], [1.0, 0.0, 0.0]) < -0.9);
        assert_eq!(pan_for([0.0; 3], [1.0, 0.0, 0.0]), 0.0);
        assert!(pan_for([0.2, 0.0, 0.0], [1.0, 0.0, 0.0]) < 0.2);
    }

    #[test]
    fn one_shot_ends_and_reports_done() {
        let shared = VoiceShared::new(1.0, 0.0, 1.0);
        // 48 kHz source at unit pitch advances one frame per output frame.
        let mut source =
            VoiceSource::new(pcm(vec![16384; 4], 1, OUTPUT_RATE), shared.clone(), false);
        let out: Vec<f32> = source.by_ref().collect();
        assert_eq!(out.len(), 8);
        assert!(shared.finished());
        assert!(out.iter().all(|value| *value > 0.0));
    }

    #[test]
    fn cached_audio_finishes_after_the_last_cursor() {
        let shared = VoiceShared::new(1.0, 0.0, 1.0);
        let source = VoiceSource::new(pcm(vec![16384; 4], 1, OUTPUT_RATE), shared.clone(), false);
        let mut buffered = source.buffered();
        let mut other = buffered.clone();
        assert!(!shared.finished());
        assert_eq!(buffered.by_ref().count(), 8);
        assert!(!shared.finished());
        assert_eq!(other.next(), Some(0.5));
        shared.cancel();
        assert_eq!(other.next(), None);
        assert!(shared.finished());
    }

    #[test]
    fn cancel_stops_a_loop_and_pan_shifts_energy() {
        let shared = VoiceShared::new(1.0, 1.0, 1.0);
        let mut source =
            VoiceSource::new(pcm(vec![16384; 4], 1, OUTPUT_RATE), shared.clone(), true);
        let (left, right) = (source.next().unwrap(), source.next().unwrap());
        assert!(right > left);
        for _ in 0..40 {
            source.next();
        }
        shared.cancel();
        assert!(source.next().is_none() || source.next().is_none());
        assert!(shared.finished());
    }

    #[test]
    fn pitch_two_consumes_twice_as_fast() {
        let shared = VoiceShared::new(1.0, 0.0, 2.0);
        let source = VoiceSource::new(pcm(vec![1000; 8], 1, OUTPUT_RATE), shared, false);
        assert_eq!(source.count(), 8);
    }

    #[test]
    fn buffered_interpolation_tracks_fractional_loops_and_live_controls_bit_for_bit() {
        for channels in [1, 2] {
            let pcm = pcm(vec![31000, -7000, 500, 0, -30000, 11000], channels, 44_100);
            let pitch = 1.37;
            let shared = VoiceShared::new(1.0, 0.0, pitch);
            let mut source = VoiceSource::new(Arc::clone(&pcm), Arc::clone(&shared), true);
            let mut phase = 0.0_f64;
            let mut gain = 1.0_f32;
            for i in 0..BLOCK_FRAMES * 3 + 7 {
                let (target, pan) = if i % 17 < 8 { (0.25, -0.7) } else { (0.9, 0.2) };
                shared.set(target, pan);
                phase %= pcm.frames() as f64;
                let index = phase.floor() as usize;
                let fraction = (phase - phase.floor()) as f32;
                gain += (target - gain) * GAIN_SLEW;
                for channel in 0_usize..2 {
                    let sample = |frame: usize| {
                        let stride = usize::from(channels);
                        let offset = frame % pcm.frames() * stride + channel.min(stride - 1);
                        f32::from(pcm.samples[offset]) / 32768.0
                    };
                    let a = sample(index);
                    let value = a + (sample(index + 1) - a) * fraction;
                    let factor = if channels == 2 {
                        1.0
                    } else {
                        [1.0 - pan.max(0.0), 1.0 + pan.min(0.0)][channel]
                    };
                    assert_eq!(source.next(), Some(value * factor * gain));
                }
                phase += f64::from(pcm.rate) * f64::from(pitch) / f64::from(OUTPUT_RATE);
            }
            assert!(source.next().is_some());
            shared.cancel();
            assert!(source.next().is_some());
            assert_eq!(source.next(), None);
        }
    }

    #[test]
    fn one_shot_retires_only_after_its_partial_final_block() {
        let shared = VoiceShared::new(1.0, 0.0, 0.5);
        let mut source = VoiceSource::new(
            pcm(vec![16384; BLOCK_FRAMES + 1], 1, OUTPUT_RATE),
            Arc::clone(&shared),
            false,
        );
        for _ in 0..(BLOCK_FRAMES + 1) * 4 {
            assert_eq!(source.next(), Some(0.5));
            assert!(!shared.finished());
        }
        assert_eq!(source.next(), None);
        assert!(shared.finished());
    }
}
