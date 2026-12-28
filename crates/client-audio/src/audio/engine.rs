//! Voice management: definition resolution, randomization, attenuation, limits and managed loops.

use assets::audio_category::AudioCategory;
use std::{collections::HashMap, sync::Arc};

use assets::FloatRange;
use bevy::prelude::Resource;

use super::{
    bank::{PcmLookup, SoundBank},
    echo::{EchoLedger, EchoOrigin, EchoSubject},
    local::ElytraMotion,
    settings::AudioSettings,
    voice::{Rolloff, VoiceShared, VoiceSource, pan_for},
};

/// Concurrent voice ceiling; needs native measurement.
pub(crate) const MAX_VOICES: usize = 48;
const MAX_QUEUED: usize = 256;
/// Starts waiting on a decode, across frames.
const MAX_PENDING: usize = 64;
/// Radius within which a world sound at unit volume may start; louder requests scale it.
const START_RADIUS: f32 = 16.0;
/// Seconds an ambience loop takes to fade in or out; needs native measurement.
const LOOP_FADE_SECONDS: f32 = 1.5;
const ELYTRA: &str = "elytra.loop";
/// A one-shot still decoding after this long is dropped rather than played late.
const MAX_DECODE_WAIT_SECONDS: f64 = 1.0;

mod device;
mod music;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub position: [f32; 3],
    pub right: [f32; 3],
}

/// A routed playback request offered before decoding or voice creation.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundEvent {
    pub name: Arc<str>,
    pub position: Option<[f32; 3]>,
    pub looping: bool,
}

impl From<&SoundRequest> for SoundEvent {
    /// Copies only the immutable facts needed for a playback decision.
    fn from(request: &SoundRequest) -> Self {
        Self {
            name: request.name.clone(),
            position: request.position,
            looping: request.looping || request.repeats > 0,
        }
    }
}

/// A request to play a named sound definition; ranges are sampled once at start.
#[derive(Clone, Debug)]
pub struct SoundRequest {
    pub name: Arc<str>,
    /// World position in blocks; `None` plays non-positionally.
    pub position: Option<[f32; 3]>,
    pub volume: FloatRange,
    pub pitch: FloatRange,
    pub looping: bool,
    /// Additional passes of a finite packet sound.
    pub(super) repeats: u32,
    /// Jukebox cell that owns this record, so its stop silences only this voice.
    pub jukebox: Option<[i32; 3]>,
}

impl SoundRequest {
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self {
            name: name.into(),
            position: None,
            volume: FloatRange::ONE,
            pitch: FloatRange::ONE,
            looping: false,
            repeats: 0,
            jukebox: None,
        }
    }

    pub fn at(mut self, position: [f32; 3]) -> Self {
        self.position = Some(position);
        self
    }

    pub fn with_ranges(mut self, volume: FloatRange, pitch: FloatRange) -> Self {
        self.volume = volume;
        self.pitch = pitch;
        self
    }

    pub fn scaled(mut self, volume: f32, pitch: f32) -> Self {
        self.volume = FloatRange {
            min: self.volume.min * volume,
            max: self.volume.max * volume,
        };
        self.pitch = FloatRange {
            min: self.pitch.min * pitch,
            max: self.pitch.max * pitch,
        };
        self
    }
}

/// Desired state of one looping ambience channel.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopSpec {
    pub name: Arc<str>,
    pub volume: f32,
}

#[derive(Clone)]
struct ManagedLoop {
    sound: LoopSpec,
    /// Moving sources supply their own envelope instead of the ambience fade.
    follow: Option<[f32; 3]>,
}

#[derive(Debug, Default)]
pub struct EngineStats {
    pub started: u64,
    pub no_bank: u64,
    pub no_definition: u64,
    pub no_pcm: u64,
    pub out_of_range: u64,
    pub no_listener: u64,
    pub voice_limit: u64,
    pub queue_overflow: u64,
    pub decode_backlog: u64,
    pub stale: u64,
    pub unrouted: u64,
    pub backend_failed: u64,
}

struct Voice {
    shared: Arc<VoiceShared>,
    name: Arc<str>,
    category: AudioCategory,
    /// Definition x alternative x request volume, fixed at start.
    base: f32,
    level: f32,
    target_level: f32,
    fade_per_second: f32,
    position: Option<[f32; 3]>,
    rolloff: Rolloff,
    key: Option<&'static str>,
    managed: bool,
    jukebox: Option<[i32; 3]>,
    priority: u8,
    gain: f32,
}

/// Uniform rolls per start: one picks the alternative, and volume and pitch take two each
/// for their triangular spread.
const START_ROLLS: usize = 5;

/// A start waiting for its PCM; replayed with the same rolls so it resolves identically.
struct PendingStart {
    request: SoundRequest,
    managed: Option<&'static str>,
    roll: [f32; START_ROLLS],
    path: Box<str>,
    category: AudioCategory,
    /// Loops and streamed tracks wait for their decode however long it takes.
    patient: bool,
    queued_at: f64,
}

fn priority(category: AudioCategory) -> u8 {
    match category {
        AudioCategory::Ui => 4,
        AudioCategory::Music | AudioCategory::Records | AudioCategory::Weather => 3,
        AudioCategory::Ambient => 1,
        _ => 2,
    }
}

#[derive(Resource)]
pub struct AudioEngine {
    bank: Option<SoundBank>,
    voices: Vec<Voice>,
    output: device::VoiceOutput,
    queue: Vec<SoundRequest>,
    loops: HashMap<&'static str, ManagedLoop>,
    rng: u64,
    pub stats: EngineStats,
    server_seen: u64,
    clock: f64,
    echoes: EchoLedger,
    last_server_thunder: f64,
    pending: Vec<PendingStart>,
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new(None)
    }
}

impl AudioEngine {
    pub fn new(bank: Option<SoundBank>) -> Self {
        let seed = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0x9e37_79b9, |elapsed| elapsed.as_nanos() as u64);
        Self {
            bank,
            voices: Vec::new(),
            output: device::VoiceOutput::default(),
            queue: Vec::new(),
            loops: HashMap::new(),
            rng: seed | 1,
            stats: EngineStats::default(),
            server_seen: 0,
            clock: 0.0,
            echoes: EchoLedger::default(),
            last_server_thunder: f64::NEG_INFINITY,
            pending: Vec::new(),
        }
    }

    /// Whether a sound both the client and the server may voice should play; see [`EchoLedger`].
    pub fn admit_echo(
        &mut self,
        origin: EchoOrigin,
        event: &str,
        subject: EchoSubject,
        window: f64,
    ) -> bool {
        self.echoes
            .admit(origin, event, subject, window, self.clock)
    }

    pub fn note_server_thunder(&mut self) {
        self.last_server_thunder = self.clock;
    }

    /// Whether the server voiced any thunder within the last `seconds`.
    pub fn server_thundered_within(&self, seconds: f64) -> bool {
        self.clock - self.last_server_thunder <= seconds
    }

    pub fn has_bank(&self) -> bool {
        self.bank.is_some()
    }

    pub fn bank(&self) -> Option<&SoundBank> {
        self.bank.as_ref()
    }

    /// Uniform sample in `[0, 1)` from an internal SplitMix64 stream.
    pub fn unit(&mut self) -> f32 {
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 40) as f32 / (1_u64 << 24) as f32
    }

    pub fn enqueue(&mut self, request: SoundRequest) {
        if self.queue.len() >= MAX_QUEUED {
            self.stats.queue_overflow += 1;
            return;
        }
        bevy::log::trace!(sound = %request.name, audio_seconds = self.clock, "audio cue queued");
        self.queue.push(request);
    }

    pub fn is_playing_category(&self, category: AudioCategory) -> bool {
        self.voices
            .iter()
            .any(|voice| voice.category == category && voice.shared.playing())
            || self.pending.iter().any(|start| start.category == category)
    }

    /// Applies the same stop request to live voices and recordings still being drained.
    fn stop_voices(&self, matches: impl Fn(&str, AudioCategory, Option<[i32; 3]>, bool) -> bool) {
        for voice in &self.voices {
            if matches(&voice.name, voice.category, voice.jukebox, voice.managed) {
                voice.shared.cancel();
            }
        }
        self.output.recordings.stop(matches);
    }

    /// Cancels every voice playing `name`, and starts of it requested earlier but not yet begun.
    pub fn stop_named(&mut self, name: &str) {
        self.stop_voices(|sound, _, _, _| sound == name);
        self.queue.retain(|request| &*request.name != name);
        self.pending.retain(|start| &*start.request.name != name);
    }

    /// Cancels the record owned by the jukebox at `cell`, playing or not yet started.
    pub fn stop_jukebox(&mut self, cell: [i32; 3]) {
        self.stop_voices(|_, _, jukebox, _| jukebox == Some(cell));
        self.queue.retain(|request| request.jukebox != Some(cell));
        self.pending
            .retain(|start| start.request.jukebox != Some(cell));
    }

    /// Whether the jukebox at `cell` has a record queued, decoding, or playing.
    pub fn is_jukebox_active(&self, cell: [i32; 3]) -> bool {
        self.queue
            .iter()
            .any(|request| request.jukebox == Some(cell))
            || (self.pending.iter()).any(|start| start.request.jukebox == Some(cell))
            || (self.voices.iter())
                .any(|voice| voice.jukebox == Some(cell) && voice.shared.playing())
    }

    /// Cancels every voice and not-yet-started sound of `category`.
    pub fn stop_category(&mut self, category: AudioCategory) {
        self.stop_voices(|_, bucket, _, _| bucket == category);
        self.pending.retain(|start| start.category != category);
        if let Some(bank) = self.bank.as_ref() {
            self.queue.retain(|request| {
                bank.definition(&request.name).is_none_or(|definition| {
                    AudioCategory::from_definition(definition.category.as_deref()) != category
                })
            });
        }
    }

    pub fn stop_all(&mut self) {
        self.queue.clear();
        self.pending.clear();
        self.loops.clear();
        self.echoes.clear();
        self.stop_voices(|_, _, _, _| true);
    }

    /// Ends everything a world binding owned. Interface sounds keep playing, so the click of
    /// the button that left the world is still heard.
    pub fn stop_world_sounds(&mut self) {
        let interface = |category| category == AudioCategory::Ui;
        match self.bank.as_ref() {
            Some(bank) => self.queue.retain(|request| {
                bank.definition(&request.name).is_some_and(|definition| {
                    interface(AudioCategory::from_definition(
                        definition.category.as_deref(),
                    ))
                })
            }),
            None => self.queue.clear(),
        }
        self.pending
            .retain(|start| start.managed.is_none() && interface(start.category));
        self.loops.clear();
        self.echoes.clear();
        self.stop_voices(|_, category, _, managed| managed || !interface(category));
    }

    /// Declares or clears the loop on `key` for the next pump.
    pub fn set_loop(&mut self, key: &'static str, spec: Option<LoopSpec>) {
        self.pending.retain(|start| {
            start.managed.is_none_or(|pending_key| {
                pending_key != key
                    || spec
                        .as_ref()
                        .is_some_and(|spec| spec.name == start.request.name)
            })
        });
        match spec {
            Some(sound) => {
                self.loops.insert(
                    key,
                    ManagedLoop {
                        sound,
                        follow: None,
                    },
                );
            }
            None => {
                self.loops.remove(key);
            }
        }
    }

    /// Tracks one glide, dropping its gain and any pending decode on exit.
    pub fn update_elytra(&mut self, flight: Option<ElytraMotion>) {
        let Some(flight) = flight else {
            if self.loops.contains_key(ELYTRA) {
                self.set_loop(ELYTRA, None);
            }
            return;
        };
        let wind = self.loops.entry(ELYTRA).or_insert_with(|| ManagedLoop {
            sound: LoopSpec {
                name: ELYTRA.into(),
                volume: 0.0,
            },
            follow: None,
        });
        wind.follow = Some(flight.position);
        wind.sound.volume = flight.volume(wind.sound.volume);
    }

    pub fn install_server(&mut self, pack: Option<Arc<super::server::ServerSoundPack>>) {
        #[cfg(not(target_arch = "wasm32"))]
        if pack.is_some() {
            self.bank.get_or_insert_with(SoundBank::default);
        } else if self.bank.as_ref().is_some_and(SoundBank::server_only) {
            self.bank = None;
        }
        if let Some(bank) = self.bank.as_mut() {
            bank.install_server(pack);
        }
    }

    /// Drops the server pack on disconnect unless a newer session already published its own.
    pub fn clear_server_if_current(&mut self) {
        if super::server::current_generation() == self.server_seen {
            self.install_server(None);
            super::server::release_if_current(self.server_seen);
        }
    }

    pub fn poll_server(&mut self) {
        if let Some(update) = super::server::poll_server_sounds(&mut self.server_seen) {
            self.install_server(update);
        }
    }

    /// Advances fades, starts queued and loop voices, and refreshes every voice's gain and pan.
    pub fn pump(
        &mut self,
        listener: Option<Listener>,
        dt: f32,
        settings: &AudioSettings,
    ) -> Vec<VoiceSource> {
        self.pump_inner(
            listener,
            dt,
            settings,
            None::<fn(&[SoundEvent]) -> Option<Vec<bool>>>,
        )
    }

    /// Offers new starts once before decoding. None or malformed decisions play normally.
    /// Previously admitted decoding requests and already playing voices are not reoffered.
    pub fn pump_filtered(
        &mut self,
        listener: Option<Listener>,
        dt: f32,
        settings: &AudioSettings,
        filter: impl FnMut(&[SoundEvent]) -> Option<Vec<bool>>,
    ) -> Vec<VoiceSource> {
        self.pump_inner(listener, dt, settings, Some(filter))
    }

    /// Shares playback ordering between ordinary and filtered pumps without idle observations.
    fn pump_inner(
        &mut self,
        listener: Option<Listener>,
        dt: f32,
        settings: &AudioSettings,
        filter: Option<impl FnMut(&[SoundEvent]) -> Option<Vec<bool>>>,
    ) -> Vec<VoiceSource> {
        self.output.staged.retain(|source| !source.cancelled());
        self.output
            .hardware_staged
            .retain(|source| !source.cancelled());
        self.output
            .retained_loops
            .retain(|voice| !voice.shared.finished());
        self.voices.retain(|voice| !voice.shared.finished());
        for voice in self
            .voices
            .extract_if(.., |voice| voice.shared.detached_capture())
        {
            let stop = self.output.recordings.signal(
                Arc::clone(&voice.name),
                voice.category,
                voice.jukebox,
                voice.managed,
            );
            voice.shared.detach(stop);
            if voice.managed {
                self.output.retained_loops.push(voice);
            }
        }
        self.clock += f64::from(dt.max(0.0));
        let mut started = Vec::new();
        self.resume_decoded(&mut started, listener, settings);
        self.update_loop_targets();
        let missing = self.missing_loops();
        let requests = std::mem::take(&mut self.queue);
        let decisions = filter.and_then(|mut filter| {
            let events: Vec<_> = requests
                .iter()
                .map(SoundEvent::from)
                .chain(missing.iter().map(|(_, spec)| SoundEvent {
                    name: spec.sound.name.clone(),
                    position: spec.follow,
                    looping: true,
                }))
                .collect();
            if events.is_empty() {
                return None;
            }
            filter(&events).filter(|verdict| verdict.len() == events.len())
        });
        let allowed = |index: usize| decisions.as_ref().is_none_or(|v| v[index]);
        let offset = requests.len();
        let missing = missing
            .into_iter()
            .enumerate()
            .filter(|(i, _)| allowed(offset + i))
            .map(|(_, start)| start)
            .collect();
        self.reconcile_loops(&mut started, listener, settings, missing);
        for (index, request) in requests.into_iter().enumerate() {
            if allowed(index)
                && let Some(source) = self.start(&request, listener, settings, None)
            {
                started.push(source);
            }
        }
        self.refresh(listener, dt, settings);
        started.retain(|source| !source.cancelled());
        if let Some(bank) = self.bank.as_mut() {
            bank.release_unclaimed_streams();
        }
        started
    }

    /// Starts deferred sounds whose decode finished; drops one-shots that waited too long.
    fn resume_decoded(
        &mut self,
        started: &mut Vec<VoiceSource>,
        listener: Option<Listener>,
        settings: &AudioSettings,
    ) {
        let Some(bank) = self.bank.as_mut() else {
            self.pending.clear();
            return;
        };
        bank.poll_with_memory(settings.low_memory);
        let clock = self.clock;
        for start in std::mem::take(&mut self.pending) {
            if !start.patient && clock - start.queued_at > MAX_DECODE_WAIT_SECONDS {
                continue;
            }
            if self
                .bank
                .as_ref()
                .is_some_and(|bank| bank.is_decoding(&start.path))
            {
                self.pending.push(start);
                continue;
            }
            let pending_count = self.pending.len();
            if let Some(source) = self.start_rolled(
                &start.request,
                listener,
                settings,
                start.managed,
                start.roll,
            ) {
                started.push(source);
            }
            if self.pending.len() > pending_count {
                self.pending.last_mut().expect("deferred start").queued_at = start.queued_at;
            }
        }
    }

    /// Snapshots loop starts before asking for decisions, so none bypass the filter.
    fn missing_loops(&self) -> Vec<(&'static str, ManagedLoop)> {
        self.loops
            .iter()
            .filter(|(key, _)| {
                !self
                    .voices
                    .iter()
                    .any(|voice| voice.key == Some(**key) && voice.shared.playing())
                    && !self
                        .pending
                        .iter()
                        .any(|start| start.managed == Some(**key))
            })
            .map(|(key, spec)| (*key, spec.clone()))
            .collect()
    }

    /// Updates existing loop fades before deciding which replacement starts are missing.
    fn update_loop_targets(&mut self) {
        for voice in self
            .voices
            .iter_mut()
            .chain(&mut self.output.retained_loops)
        {
            let Some(key) = voice.key else { continue };
            match self.loops.get(key) {
                Some(spec) if spec.sound.name == voice.name => {
                    voice.target_level = spec.sound.volume;
                    if voice.position.is_some() {
                        voice.position = spec.follow;
                    }
                }
                _ => {
                    voice.target_level = 0.0;
                    voice.key = None;
                }
            }
        }
    }

    fn reconcile_loops(
        &mut self,
        started: &mut Vec<VoiceSource>,
        listener: Option<Listener>,
        settings: &AudioSettings,
        missing: Vec<(&'static str, ManagedLoop)>,
    ) {
        for (key, spec) in missing {
            let mut request = SoundRequest::new(spec.sound.name);
            request.looping = true;
            if let Some(source) = self.start(&request, listener, settings, Some(key)) {
                started.push(source);
            }
        }
    }

    fn refresh(&mut self, listener: Option<Listener>, dt: f32, settings: &AudioSettings) {
        for voice in self
            .voices
            .iter_mut()
            .chain(&mut self.output.retained_loops)
        {
            let step = voice.fade_per_second * dt;
            voice.level = if step.is_finite() && voice.fade_per_second > 0.0 {
                if voice.level < voice.target_level {
                    (voice.level + step).min(voice.target_level)
                } else {
                    (voice.level - step).max(voice.target_level)
                }
            } else {
                voice.target_level
            };
            let (spatial, pan) = match (voice.position, listener) {
                (Some(position), Some(listener)) => {
                    let delta = [
                        position[0] - listener.position[0],
                        position[1] - listener.position[1],
                        position[2] - listener.position[2],
                    ];
                    let distance =
                        (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
                    (voice.rolloff.gain(distance), pan_for(delta, listener.right))
                }
                (Some(_), None) => (0.0, 0.0),
                (None, _) => (1.0, 0.0),
            };
            voice.gain = settings.effective(voice.category) * voice.base * voice.level * spatial;
            voice.shared.set(voice.gain, pan);
            if voice.key.is_none() && voice.target_level == 0.0 && voice.level == 0.0 {
                voice.shared.cancel();
            }
        }
    }

    fn start(
        &mut self,
        request: &SoundRequest,
        listener: Option<Listener>,
        settings: &AudioSettings,
        managed: Option<&'static str>,
    ) -> Option<VoiceSource> {
        if self.bank.is_none() {
            self.stats.no_bank += 1;
            return None;
        }
        let roll = std::array::from_fn(|_| self.unit());
        self.start_rolled(request, listener, settings, managed, roll)
    }

    /// Admits a stronger voice without freeing a slot still owned by stalled hardware.
    fn reserve_voice(
        &mut self,
        priority: u8,
        gain: f32,
    ) -> Result<Option<std::sync::Weak<()>>, ()> {
        let reserves_hardware = self.output.reserves_hardware();
        let mut count = 0;
        let victim = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, voice)| {
                !voice.shared.detached_capture()
                    && (!voice.shared.cancelled()
                        || (reserves_hardware && voice.shared.on_hardware()))
            })
            .inspect(|_| count += 1)
            .min_by(|(_, a), (_, b)| {
                (a.priority, a.gain, a.shared.cancelled())
                    .partial_cmp(&(b.priority, b.gain, b.shared.cancelled()))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        if count < MAX_VOICES {
            return Ok(None);
        }
        let Some((index, victim)) = victim else {
            return Err(());
        };
        if (priority, gain) > (victim.priority, victim.gain) {
            let slot = if victim.shared.cancelled() {
                None
            } else {
                victim
                    .shared
                    .hardware_slot()
                    .or_else(|| victim.shared.replacement().cloned())
            };
            victim.shared.cancel();
            if reserves_hardware || !victim.shared.on_hardware() {
                self.voices.remove(index);
            }
            return Ok(slot);
        }
        Err(())
    }

    fn start_rolled(
        &mut self,
        request: &SoundRequest,
        listener: Option<Listener>,
        settings: &AudioSettings,
        managed: Option<&'static str>,
        roll: [f32; START_ROLLS],
    ) -> Option<VoiceSource> {
        let bank = self.bank.as_mut()?;
        let Some(definition) = bank.definition(&request.name) else {
            self.stats.no_definition += 1;
            return None;
        };
        let mut alternatives = definition
            .alternatives
            .iter()
            .filter(|alt| !(settings.low_memory && alt.load_on_low_memory == Some(false)));
        let total: u64 = alternatives.clone().map(|alt| u64::from(alt.weight)).sum();
        if total == 0 {
            self.stats.no_definition += 1;
            return None;
        }
        let mut pick = ((f64::from(roll[0]) * total as f64) as u64).min(total - 1);
        let chosen = alternatives
            .find(|alt| {
                let weight = u64::from(alt.weight);
                if pick < weight {
                    true
                } else {
                    pick -= weight;
                    false
                }
            })
            .expect("the draw is below the total eligible weight");
        let category = AudioCategory::from_definition(definition.category.as_deref());
        let request_volume = request.volume.sample(roll[1], roll[2]);
        // Vanilla widens the start radius by the raw volume but clamps the playback gain to unity.
        let request_gain = if request_volume.is_finite() {
            request_volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let volume = definition.volume.unwrap_or(1.0) * chosen.volume.unwrap_or(1.0) * request_gain;
        let pitch = (definition.pitch.unwrap_or(1.0)
            * chosen.pitch.unwrap_or(1.0)
            * request.pitch.sample(roll[3], roll[4]))
        .clamp(0.05, 8.0);
        // A pending decode can finish several updates after the initial request.
        let spec = managed.and_then(|key| self.loops.get(key));
        let position = spec.and_then(|spec| spec.follow).or(request.position);
        let flat = matches!(category, AudioCategory::Music | AudioCategory::Ui);
        let position = position.filter(|_| chosen.is_3d.unwrap_or(!flat));
        let rolloff = Rolloff::from_definition(definition.min_distance, definition.max_distance);
        let stream = chosen.stream == Some(true);
        let mut distance_gain = 1.0;
        if let Some(position) = position {
            let Some(listener) = listener else {
                self.stats.no_listener += 1;
                return None;
            };
            let delta: f32 = (0..3)
                .map(|axis| (position[axis] - listener.position[axis]).powi(2))
                .sum::<f32>()
                .sqrt();
            distance_gain = rolloff.gain(delta);
            // Loops and records keep playing out of range; only a fresh world sound is gated.
            let gated = managed.is_none() && request.jukebox.is_none();
            let beyond_start = gated && delta >= START_RADIUS * request_volume.max(1.0);
            if distance_gain <= 0.0 || beyond_start {
                self.stats.out_of_range += 1;
                return None;
            }
        }
        let pcm = if let Some(pcm) = bank.cached(&chosen.name) {
            pcm
        } else {
            let path = chosen.name.clone();
            let lookup = bank.lookup(&path, stream);
            if matches!(lookup, PcmLookup::Busy) {
                self.stats.decode_backlog += 1;
            }
            match lookup {
                PcmLookup::Ready(pcm) => pcm,
                PcmLookup::Pending | PcmLookup::Busy => {
                    if self.pending.len() >= MAX_PENDING {
                        self.stats.queue_overflow += 1;
                        return None;
                    }
                    self.pending.push(PendingStart {
                        request: request.clone(),
                        managed,
                        roll,
                        path,
                        category,
                        patient: managed.is_some() || stream,
                        queued_at: self.clock,
                    });
                    return None;
                }
                PcmLookup::Failed => {
                    self.stats.no_pcm += 1;
                    return None;
                }
            }
        };
        let (level, target_level, fade_per_second) = match spec {
            Some(spec) if spec.follow.is_some() => (spec.sound.volume, spec.sound.volume, 0.0),
            Some(spec) => (0.0, spec.sound.volume, 1.0 / LOOP_FADE_SECONDS),
            None => (1.0, 1.0, 0.0),
        };
        let new_priority = priority(category);
        let new_gain = settings.effective(category) * volume * distance_gain;
        let admission_gain = if fade_per_second > 0.0 {
            new_gain
        } else {
            new_gain * level
        };
        let replacement = if self.voices.len() >= MAX_VOICES {
            match self.reserve_voice(new_priority, admission_gain) {
                Ok(replacement) => replacement,
                Err(()) => {
                    self.stats.voice_limit += 1;
                    return None;
                }
            }
        } else {
            None
        };
        let shared = VoiceShared::new(new_gain * level, 0.0, pitch);
        if let Some(slot) = replacement {
            shared.replace(slot);
        }
        let source = VoiceSource::new(pcm, Arc::clone(&shared), request.looping)
            .with_repeats(request.repeats);
        self.voices.push(Voice {
            shared,
            name: Arc::clone(&request.name),
            category,
            base: volume,
            level,
            target_level,
            fade_per_second,
            position,
            rolloff,
            key: managed,
            managed: managed.is_some(),
            jukebox: request.jukebox,
            priority: new_priority,
            gain: admission_gain,
        });
        self.stats.started += 1;
        bevy::log::trace!(sound = %request.name, audio_seconds = self.clock, "audio voice ready");
        Some(source)
    }
}

#[cfg(test)]
pub(super) mod tests;

#[cfg(test)]
#[path = "engine_review_tests.rs"]
mod review_tests;
