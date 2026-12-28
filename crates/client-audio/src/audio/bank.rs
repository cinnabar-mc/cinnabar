//! Startup-loaded sound bank: routing tables, definition catalog, on-demand FSB decode and cache.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem::size_of_val,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use assets::{
    AudioDefinition, RuntimeAudioCatalog, SoundEventTables, decode_sound,
    sound_bank::{SoundBankEntry, SoundBankIndex},
};
use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use std::{fs::File, io::Read};
use tokio::sync::{
    OwnedSemaphorePermit, Semaphore,
    mpsc::{Receiver, Sender as SyncSender, channel as sync_channel, error::TrySendError},
};

mod host;
pub use host::{SoundDecodeDriver, SoundDecodeRequest};

use super::{server::ServerSoundPack, voice::Pcm};

pub const SOUND_BANK_FILENAME: &str = assets::carriers::AUDIO_BANK.output;
#[cfg(not(target_arch = "wasm32"))]
const HEADER_READ_BYTES: usize = assets::sound_bank::HEADER_BYTES;
const CACHE_BUDGET_BYTES: usize = 96 * 1024 * 1024;
/// Worker threads decoding bank entries, so a streamed track cannot hold up every first-play sound.
const DECODE_WORKERS: usize = 2;
/// Decodes queued at once, and their compressed bytes; a lookup beyond either is `Busy`.
pub(super) const MAX_QUEUED_DECODES: usize = 64;
const MAX_QUEUED_DECODE_BYTES: usize = 32 * 1024 * 1024;
/// Completed PCM waiting for the next pump. A larger track takes the whole queue alone.
const MAX_COMPLETED_BYTES: usize = 16 * 1024 * 1024;
const PREWARM_SOUNDS_PER_GROUP: usize = 4;
const PREWARM_BYTES: usize = 1024 * 1024;

/// Where the sound bank sits relative to the world carrier.
pub fn sound_bank_path(world_asset_path: &Path) -> PathBuf {
    world_asset_path.with_file_name(SOUND_BANK_FILENAME)
}

/// One `music_definitions.json` record: the sound event and the gap before the next track.
#[derive(Clone, Debug, PartialEq)]
pub struct MusicEntry {
    pub event_name: Box<str>,
    pub min_delay: f32,
    pub max_delay: f32,
}

#[derive(Default)]
pub struct SoundBank {
    #[cfg(not(target_arch = "wasm32"))]
    file: Option<Arc<File>>,
    index: Option<SoundBankIndex>,
    tables: SoundEventTables,
    base_sounds: Value,
    catalog: Option<Arc<RuntimeAudioCatalog>>,
    server: Option<Arc<ServerSoundPack>>,
    merged: Option<SoundEventTables>,
    inherited: HashMap<Box<str>, AudioDefinition>,
    next_prewarm: usize,
    music: HashMap<Box<str>, MusicEntry>,
    cache: HashMap<Box<str>, Arc<Pcm>>,
    cache_order: VecDeque<Box<str>>,
    cache_bytes: usize,
    failed: HashSet<Box<str>>,
    decoder: Option<Decoder>,
    decode_generation: u64,
    definitions: Arc<()>,
    /// Paths being decoded, with their stream flag and compressed size.
    in_flight: HashMap<Box<str>, (bool, usize)>,
    in_flight_bytes: usize,
    /// Decoded streamed sounds, held until the next pump's starts take them.
    ready_streams: HashMap<Box<str>, Arc<Pcm>>,
}

/// Where a sound's PCM stands; reading and decoding never run on the calling (main) thread.
pub enum PcmLookup {
    Ready(Arc<Pcm>),
    Pending,
    /// The decode backlog is full; the caller may retry later.
    Busy,
    Failed,
}

enum DecodeSource {
    #[cfg(not(target_arch = "wasm32"))]
    Bank(BankEntry),
    Range(SoundBankEntry),
    Server,
}

/// A queued entry that keeps the bank file opened during loading alive.
#[cfg(not(target_arch = "wasm32"))]
struct BankEntry {
    file: Arc<File>,
    entry: SoundBankEntry,
}

#[cfg(not(target_arch = "wasm32"))]
impl BankEntry {
    /// Reads this entry by offset on a worker; returns None if its bytes cannot be read.
    fn read(&self) -> Option<Vec<u8>> {
        let mut bytes = vec![0_u8; self.entry.len as usize];
        let mut consumed = 0;
        while consumed < bytes.len() {
            let offset = self.entry.offset.checked_add(consumed as u64)?;
            #[cfg(unix)]
            let result =
                std::os::unix::fs::FileExt::read_at(&*self.file, &mut bytes[consumed..], offset);
            #[cfg(windows)]
            let result = std::os::windows::fs::FileExt::seek_read(
                &*self.file,
                &mut bytes[consumed..],
                offset,
            );
            match result {
                Ok(0) => return None,
                Ok(read) => consumed += read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    bevy::log::debug!(%error, offset, "sound bank read failed");
                    return None;
                }
            }
        }
        Some(bytes)
    }
}

type DecodeJob = (u64, Box<str>, DecodeSource, EncodedPermit);
type DecodeResult = (u64, Box<str>, Option<Pcm>, OwnedSemaphorePermit);
type CurrentServer = Arc<Mutex<(u64, Option<Arc<ServerSoundPack>>)>>;

#[derive(Clone)]
struct Completions {
    results: SyncSender<DecodeResult>,
    bytes: Arc<Semaphore>,
}

impl Completions {
    /// Allows a full batch of short cues to complete between pumps.
    fn channel() -> (Self, Receiver<DecodeResult>) {
        let (results, done) = sync_channel(MAX_QUEUED_DECODES);
        let bytes = Arc::new(Semaphore::new(MAX_COMPLETED_BYTES));
        (Self { results, bytes }, done)
    }

    /// Holds the decoded byte charge until the bank consumes or discards this result.
    async fn send(&self, epoch: u64, path: Box<str>, pcm: Option<Pcm>) -> bool {
        let size = pcm.as_ref().map_or(0, |pcm| size_of_val(&*pcm.samples));
        let permit = Arc::clone(&self.bytes)
            .acquire_many_owned(size.min(MAX_COMPLETED_BYTES) as u32)
            .await
            .expect("the PCM budget stays open");
        self.results.send((epoch, path, pcm, permit)).await.is_ok()
    }
}

struct EncodedPermit {
    bytes: usize,
    total: Arc<AtomicUsize>,
}

impl Drop for EncodedPermit {
    fn drop(&mut self) {
        self.total.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct Decoder {
    jobs: SyncSender<DecodeJob>,
    done: Receiver<DecodeResult>,
    generation: Arc<AtomicU64>,
    encoded_bytes: Arc<AtomicUsize>,
    server: CurrentServer,
    external: bool,
}

impl Decoder {
    /// Starts the bounded pool shared by reads and decodes across pack generations.
    #[cfg(not(target_arch = "wasm32"))]
    fn spawn(generation: u64, server: Option<Arc<ServerSoundPack>>) -> Option<Self> {
        let (jobs, job_queue) = sync_channel::<DecodeJob>(MAX_QUEUED_DECODES);
        let (results, done) = Completions::channel();
        let job_queue = Arc::new(Mutex::new(job_queue));
        let server = Arc::new(Mutex::new((generation, server)));
        let generation = Arc::new(AtomicU64::new(generation));
        for index in 0..DECODE_WORKERS {
            let job_queue = Arc::clone(&job_queue);
            let results = results.clone();
            let generation = Arc::clone(&generation);
            let server = Arc::clone(&server);
            std::thread::Builder::new()
                .name(format!("sound-decode-{index}"))
                .spawn(move || {
                    loop {
                        let job = job_queue
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .blocking_recv();
                        let Some((epoch, path, source, permit)) = job else {
                            return;
                        };
                        if generation.load(Ordering::Acquire) != epoch {
                            continue;
                        }
                        let pcm = match source {
                            DecodeSource::Bank(entry) => {
                                entry.read().and_then(|bytes| decode_pcm(&bytes, &path))
                            }
                            DecodeSource::Range(_) => None,
                            DecodeSource::Server => {
                                let pack = {
                                    let current = server
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    (current.0 == epoch).then(|| current.1.clone()).flatten()
                                };
                                pack.and_then(|pack| pack.decode(&path))
                            }
                        };
                        drop(permit);
                        if generation.load(Ordering::Acquire) != epoch {
                            continue;
                        }
                        if !bevy::tasks::block_on(results.send(epoch, path, pcm)) {
                            return;
                        }
                    }
                })
                .ok()?;
        }
        Some(Self {
            jobs,
            done,
            generation,
            encoded_bytes: Arc::new(AtomicUsize::new(0)),
            server,
            external: false,
        })
    }

    /// Reserves encoded bytes until a worker finishes or discards the job.
    fn reserve(&self, bytes: usize) -> Option<EncodedPermit> {
        self.encoded_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |held| {
                held.checked_add(bytes)
                    .filter(|total| *total <= MAX_QUEUED_DECODE_BYTES)
            })
            .ok()?;
        Some(EncodedPermit {
            bytes,
            total: Arc::clone(&self.encoded_bytes),
        })
    }
}

/// Decodes one sound into shared playback data on a worker.
fn decode_pcm(bytes: &[u8], path: &str) -> Option<Pcm> {
    let sound = decode_sound(bytes)
        .map_err(|error| bevy::log::debug!(%error, path, "sound decode failed"))
        .ok()?;
    Some(Pcm {
        channels: sound.channels,
        rate: sound.sample_rate,
        samples: sound.samples.into(),
    })
}

fn parse_music(bytes: &[u8]) -> HashMap<Box<str>, MusicEntry> {
    let Ok(Value::Object(map)) = pack_json::parse_jsonc::<Value>(bytes) else {
        return HashMap::new();
    };
    map.iter()
        .filter_map(|(key, value)| {
            let event_name = value.get("event_name")?.as_str()?;
            let delay = |name: &str, fallback: f64| {
                value.get(name).and_then(Value::as_f64).unwrap_or(fallback) as f32
            };
            Some((
                Box::from(key.as_str()),
                MusicEntry {
                    event_name: event_name.into(),
                    min_delay: delay("min_delay", 60.0),
                    max_delay: delay("max_delay", 180.0),
                },
            ))
        })
        .collect()
}

impl SoundBank {
    /// Opens the bank file; `Ok(None)` when absent so audio stays silent instead of failing startup.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(
        path: &Path,
        catalog: Option<Arc<RuntimeAudioCatalog>>,
    ) -> Result<Option<Self>, String> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("open {}: {error}", path.display())),
        };
        let mut header = [0_u8; HEADER_READ_BYTES];
        file.read_exact(&mut header)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let prefix_len = assets::sound_bank::sound_bank_prefix_len(&header)
            .map_err(|error| error.to_string())?;
        let mut prefix = vec![0_u8; prefix_len];
        prefix[..HEADER_READ_BYTES].copy_from_slice(&header);
        file.read_exact(&mut prefix[HEADER_READ_BYTES..])
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let index = SoundBankIndex::decode_prefix(&prefix).map_err(|error| error.to_string())?;
        let mut bank = Self::from_index(index, catalog);
        bank.file = Some(Arc::new(file));
        Ok(Some(bank))
    }

    /// Builds routing and cache state from an already verified bank prefix.
    fn from_index(index: SoundBankIndex, catalog: Option<Arc<RuntimeAudioCatalog>>) -> Self {
        let json = |bytes: &[u8]| pack_json::parse_jsonc::<Value>(bytes).unwrap_or(Value::Null);
        let base_sounds = json(index.sounds_json());
        let tables = SoundEventTables::from_json(&base_sounds, &json(index.materials_json()));
        Self {
            music: parse_music(index.music_json()),
            index: Some(index),
            base_sounds,
            tables,
            catalog,
            ..Self::default()
        }
    }

    /// A native bank can serve a pack without an installed carrier.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn server_only(&self) -> bool {
        self.index.is_none()
    }

    /// Feeds at most one batch per pump and leaves queue space for immediate playback.
    fn prewarm_server(&mut self, low_memory: bool) {
        let Some(pack) = &self.server else { return };
        let end = pack
            .prewarm_len(low_memory)
            .min(self.next_prewarm + DECODE_WORKERS);
        if self.next_prewarm >= end {
            return;
        }
        let pack = Arc::clone(pack);
        for path in &pack.prewarm[self.next_prewarm..end] {
            if self.in_flight.len() >= DECODE_WORKERS || self.cache_bytes >= CACHE_BUDGET_BYTES {
                break;
            }
            if matches!(self.lookup(path, false), PcmLookup::Busy) {
                break;
            }
            self.next_prewarm += 1;
        }
    }

    /// Prepares finite combat alternatives before common UI, footstep and block sounds.
    pub fn prewarm_common(&mut self) {
        let Some(catalog) = &self.catalog else { return };
        let mut combat: HashSet<_> = self
            .tables()
            .individual_events()
            .filter(|(event, _)| event.starts_with("attack."))
            .map(|(_, route)| route.sound.clone())
            .collect();
        combat.extend(
            self.tables()
                .entity_events(assets::facts::VanillaEntity::Player.identifier())
                .filter(|(event, _)| event.starts_with("attack.") || *event == "hurt")
                .map(|(_, route)| route.sound),
        );
        let mut definitions: Vec<_> = catalog.definitions().iter().collect();
        definitions.sort_by_key(|definition| !combat.contains(&definition.identifier));
        let mut counts = [0; 3];
        let mut remaining = PREWARM_BYTES;
        let mut paths = Vec::new();
        for def in definitions {
            let definition = self.inherited.get(&def.identifier).unwrap_or(def);
            let group = if combat.contains(&definition.identifier) {
                None
            } else if definition.category.as_deref() == Some("ui") {
                Some(0)
            } else if definition.identifier.starts_with("step.") {
                Some(1)
            } else if definition.identifier.starts_with("dig.")
                || definition.identifier.starts_with("hit.")
            {
                Some(2)
            } else {
                continue;
            };
            for alternative in &definition.alternatives {
                if group.is_some_and(|group| counts[group] == PREWARM_SOUNDS_PER_GROUP) {
                    break;
                }
                if alternative.weight == 0
                    || alternative.stream == Some(true)
                    || alternative.load_on_low_memory == Some(false)
                    || paths.contains(&alternative.name)
                {
                    continue;
                }
                let Some(entry) = self
                    .index
                    .as_ref()
                    .and_then(|index| index.entry(&alternative.name))
                else {
                    continue;
                };
                let size = match &self.server {
                    Some(pack) if pack.contains(&alternative.name) => {
                        pack.encoded_size(&alternative.name)
                    }
                    _ => Some(entry.len as usize),
                };
                let Some(size) = size.filter(|&size| size <= remaining) else {
                    continue;
                };
                paths.push(alternative.name.clone());
                remaining -= size;
                if let Some(group) = group {
                    counts[group] += 1;
                }
            }
        }
        for path in paths {
            if matches!(self.lookup(&path, false), PcmLookup::Busy) {
                break;
            }
        }
    }

    /// Vanilla routing with the server pack's `sounds.json` layered on top.
    pub fn tables(&self) -> &SoundEventTables {
        self.merged.as_ref().unwrap_or(&self.tables)
    }

    pub fn music(&self, key: &str) -> Option<&MusicEntry> {
        self.music.get(key)
    }

    pub fn file_count(&self) -> usize {
        self.index.as_ref().map_or(0, SoundBankIndex::len)
    }

    /// Replaces the session's server pack; `None` restores vanilla definitions.
    pub fn install_server(&mut self, pack: Option<Arc<ServerSoundPack>>) {
        if match (&self.server, &pack) {
            (None, None) => true,
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            _ => false,
        } {
            return;
        }
        self.inherited = pack
            .as_ref()
            .zip(self.catalog.as_deref())
            .map(|(pack, catalog)| pack.inherited_definitions(catalog))
            .unwrap_or_default();
        self.merged = pack
            .as_ref()
            .and_then(|pack| pack.overlay_tables(&self.base_sounds))
            .map(|overlay| {
                let mut merged = self.tables.clone();
                merged.merge(overlay);
                merged
            });
        let overridden = |path: &str| {
            self.server
                .iter()
                .chain(&pack)
                .any(|pack| pack.contains(path))
        };
        self.cache_order.retain(|path| {
            if !overridden(path) {
                return true;
            }
            if let Some(pcm) = self.cache.remove(path) {
                self.cache_bytes -= size_of_val(&*pcm.samples);
            }
            false
        });
        self.ready_streams.retain(|path, _| !overridden(path));
        self.failed.clear();
        self.server = pack;
        self.definitions = Arc::new(());
        self.decode_generation = self.decode_generation.wrapping_add(1);
        if let Some(decoder) = &self.decoder {
            *decoder
                .server
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                (self.decode_generation, self.server.clone());
            decoder
                .generation
                .store(self.decode_generation, Ordering::Release);
        }
        self.in_flight.clear();
        self.in_flight_bytes = 0;
        self.next_prewarm = 0;
        self.prewarm_common();
        // Settings arrive with the first pump. Only queue universally playable paths here.
        self.prewarm_server(true);
    }

    /// Identifies the active definitions across pack swaps and complete bank replacements.
    pub(super) fn definition_generation(&self) -> &Arc<()> {
        &self.definitions
    }

    /// Definition by name, the server pack winning over the vanilla catalog.
    pub fn definition(&self, name: &str) -> Option<&AudioDefinition> {
        self.inherited
            .get(name)
            .or_else(|| self.server.as_ref()?.definitions.get(name))
            .or_else(|| self.catalog.as_ref()?.lookup(name))
    }

    /// Checks a borrowed catalog path before a cache miss needs an owned job key.
    pub(super) fn cached(&self, path: &str) -> Option<Arc<Pcm>> {
        self.cache.get(path).cloned()
    }

    /// PCM for an alternative's sound path (no extension), queueing a background decode on a
    /// miss; workers read and decode the file, and non-streaming sounds are cached.
    pub fn lookup(&mut self, path: &str, stream: bool) -> PcmLookup {
        if let Some(found) = self.cached(path) {
            return PcmLookup::Ready(found);
        }
        if let Some(found) = self.ready_streams.get(path).cloned() {
            if !stream && size_of_val(&*found.samples) <= CACHE_BUDGET_BYTES {
                self.ready_streams.remove(path);
                self.remember(path, &found);
            }
            return PcmLookup::Ready(found);
        }
        if self.failed.contains(path) {
            return PcmLookup::Failed;
        }
        if let Some((stream_only, _)) = self.in_flight.get_mut(path) {
            *stream_only &= stream;
            return PcmLookup::Pending;
        }
        let server = self.server.as_ref().is_some_and(|pack| pack.contains(path));
        let entry = self.index.as_ref().and_then(|index| index.entry(path));
        if !server && entry.is_none() {
            self.failed.insert(path.into());
            return PcmLookup::Failed;
        }
        // Server jobs retain a path and generation; bank jobs retain the opened file.
        let size = if server {
            0
        } else {
            entry.map_or(0, |entry| entry.len as usize)
        };
        if !self.in_flight.is_empty()
            && (self.in_flight.len() >= MAX_QUEUED_DECODES
                || self.in_flight_bytes.saturating_add(size) > MAX_QUEUED_DECODE_BYTES)
        {
            return PcmLookup::Busy;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.decoder.is_none() {
            self.decoder = Decoder::spawn(self.decode_generation, self.server.clone());
        }
        let Some(decoder) = &self.decoder else {
            self.failed.insert(path.into());
            return PcmLookup::Failed;
        };
        let Some(permit) = decoder.reserve(size) else {
            return PcmLookup::Busy;
        };
        let jobs = decoder.jobs.clone();
        let source = match server {
            true => Some(DecodeSource::Server),
            false => entry.and_then(|entry| {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(file) = &self.file {
                    return Some(DecodeSource::Bank(BankEntry {
                        file: Arc::clone(file),
                        entry,
                    }));
                }
                decoder.external.then_some(DecodeSource::Range(entry))
            }),
        };
        let Some(source) = source else {
            self.failed.insert(path.into());
            return PcmLookup::Failed;
        };
        let job = (self.decode_generation, path.into(), source, permit);
        match jobs.try_send(job) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return PcmLookup::Busy,
            Err(TrySendError::Closed(_)) => {
                self.failed.insert(path.into());
                return PcmLookup::Failed;
            }
        }
        self.in_flight.insert(path.into(), (stream, size));
        self.in_flight_bytes += size;
        PcmLookup::Pending
    }

    /// Whether a decode of `path` is still running.
    pub fn is_decoding(&self, path: &str) -> bool {
        self.in_flight.contains_key(path)
    }

    /// Collects finished decodes.
    pub fn poll(&mut self) {
        self.poll_with_memory(false);
    }

    /// Collects decodes and advances speculative work for the active playback settings.
    pub(super) fn poll_with_memory(&mut self, low_memory: bool) {
        if let Some(decoder) = &self.decoder
            && decoder.external
            && decoder.jobs.is_closed()
            && !self.in_flight.is_empty()
        {
            self.decode_generation = self.decode_generation.wrapping_add(1);
            decoder
                .generation
                .store(self.decode_generation, Ordering::Release);
            self.failed
                .extend(self.in_flight.drain().map(|(path, _)| path));
            self.in_flight_bytes = 0;
        }
        // Snapshot one bounded batch so workers refilling it cannot extend this pump.
        let available = self
            .decoder
            .as_ref()
            .map_or(0, |decoder| decoder.done.len());
        for _ in 0..available {
            let Some((generation, path, pcm, _permit)) = self
                .decoder
                .as_mut()
                .and_then(|decoder| decoder.done.try_recv().ok())
            else {
                break;
            };
            if generation != self.decode_generation {
                continue;
            }
            let (stream, size) = self.in_flight.remove(&path).unwrap_or_default();
            self.in_flight_bytes -= size;
            match pcm.map(Arc::new) {
                None => {
                    self.failed.insert(path);
                }
                Some(pcm) if stream => {
                    self.ready_streams.insert(path, pcm);
                }
                Some(pcm) => self.remember(&path, &pcm),
            }
        }
        self.prewarm_server(low_memory);
    }

    /// Drops decoded streams no start claimed, so an abandoned track is not held in memory.
    pub fn release_unclaimed_streams(&mut self) {
        self.ready_streams.clear();
    }

    fn remember(&mut self, path: &str, pcm: &Arc<Pcm>) {
        let size = size_of_val(&*pcm.samples);
        if size > CACHE_BUDGET_BYTES {
            self.ready_streams.insert(path.into(), Arc::clone(pcm));
            return;
        }
        // End speculative work at the first eviction so it cannot cycle through the cache.
        if self.cache_bytes + size > CACHE_BUDGET_BYTES {
            self.next_prewarm = self.server.as_ref().map_or(0, |pack| pack.prewarm.len());
        }
        while self.cache_bytes + size > CACHE_BUDGET_BYTES {
            let Some(oldest) = self.cache_order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.cache.remove(&oldest) {
                self.cache_bytes -= size_of_val(&*evicted.samples);
            }
        }
        self.cache.insert(path.into(), Arc::clone(pcm));
        self.cache_order.push_back(path.into());
        self.cache_bytes += size;
    }

    #[cfg(test)]
    pub fn insert_test_pcm(&mut self, path: &str, pcm: Arc<Pcm>) {
        self.remember(path, &pcm);
    }

    #[cfg(test)]
    pub fn from_parts(
        index: SoundBankIndex,
        tables: SoundEventTables,
        catalog: Option<Arc<RuntimeAudioCatalog>>,
    ) -> Self {
        let mut bank = Self::from_index(index, catalog);
        bank.tables = tables;
        bank
    }

    /// Waits for `path` to decode or fail, panicking if the test timeout passes.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pcm(&mut self, path: &str, stream: bool) -> Option<Arc<Pcm>> {
        let mut decoded = None;
        test_time::eventually("audio decoding to finish", || {
            match self.lookup(path, stream) {
                PcmLookup::Ready(pcm) => {
                    decoded = Some(pcm);
                    true
                }
                PcmLookup::Failed => true,
                PcmLookup::Pending | PcmLookup::Busy => {
                    self.poll();
                    false
                }
            }
        });
        decoded
    }
}

#[cfg(test)]
mod prewarm_tests;
#[cfg(test)]
mod reload_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Seek;

    #[test]
    fn review_ready_stream_is_shared_by_all_starts_until_released() {
        let bytes = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &[]).unwrap();
        let index = SoundBankIndex::decode_prefix(&bytes).unwrap();
        let mut bank = SoundBank::from_parts(index, SoundEventTables::default(), None);
        let pcm = Arc::new(Pcm {
            channels: 1,
            rate: 48_000,
            samples: vec![1000; 2].into(),
        });
        bank.ready_streams
            .insert("sounds/stream".into(), pcm.clone());
        for _ in 0..2 {
            let PcmLookup::Ready(found) = bank.lookup("sounds/stream", true) else {
                panic!("concurrent starts must share the completed decode");
            };
            assert!(Arc::ptr_eq(&pcm, &found));
        }
        bank.release_unclaimed_streams();
        assert!(bank.ready_streams.is_empty());
    }

    #[test]
    fn absent_bank_is_none_and_music_parses() {
        let missing = std::env::temp_dir().join("cinnabar-no-such-sound-bank.mcbesnd");
        assert!(SoundBank::open(&missing, None).unwrap().is_none());
        let music = parse_music(
            br#"{"creative":{"event_name":"music.game.creative","min_delay":30,"max_delay":90}}"#,
        );
        assert_eq!(music["creative"].max_delay, 90.0);
    }

    /// One PCM16 mono FSB5 of two frames at 48 kHz.
    pub(super) fn tone() -> Vec<u8> {
        let mut fsb = b"FSB5".to_vec();
        let mode = (9_u64 << 1) | (2_u64 << 34);
        for value in [1_u32, 1, 8, 0, 4, 2, 0, 0] {
            fsb.extend(value.to_le_bytes());
        }
        fsb.resize(60, 0);
        fsb.extend(mode.to_le_bytes());
        fsb.extend([0, 0x40, 0, 0xc0]);
        fsb
    }

    #[test]
    fn lookup_queues_a_descriptor_without_touching_the_file() {
        let bytes = assets::sound_bank::encode_sound_bank(
            b"{}",
            b"{}",
            b"{}",
            &[("sounds/tone".to_owned(), tone())],
        )
        .unwrap();
        let path = std::env::temp_dir().join(format!(
            "cinnabar-no-frame-read-{}.mcbesnd",
            std::process::id()
        ));
        std::fs::write(&path, bytes).unwrap();
        let mut bank = SoundBank::open(&path, None).unwrap().unwrap();
        let mut probe = bank.file.as_ref().unwrap().try_clone().unwrap();
        let before = probe.stream_position().unwrap();
        let (jobs, mut job_queue) = sync_channel(MAX_QUEUED_DECODES);
        let (_results, done) = Completions::channel();
        bank.decoder = Some(Decoder {
            jobs,
            done,
            generation: Arc::new(AtomicU64::new(0)),
            encoded_bytes: Arc::new(AtomicUsize::new(0)),
            server: Arc::new(Mutex::new((0, None))),
            external: false,
        });
        assert!(matches!(
            bank.lookup("sounds/tone", false),
            PcmLookup::Pending
        ));
        assert_eq!(
            probe.stream_position().unwrap(),
            before,
            "lookup must leave file I/O to workers"
        );
        assert!(job_queue.try_recv().is_ok());
        drop(bank);
        drop(probe);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn file_read_failure_is_reported_by_the_worker() {
        let bytes = assets::sound_bank::encode_sound_bank(
            b"{}",
            b"{}",
            b"{}",
            &[("sounds/tone".to_owned(), tone())],
        )
        .unwrap();
        let path = std::env::temp_dir().join(format!(
            "cinnabar-worker-read-failure-{}.mcbesnd",
            std::process::id()
        ));
        std::fs::write(&path, bytes).unwrap();
        let mut bank = SoundBank::open(&path, None).unwrap().unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(0)
            .unwrap();
        assert!(matches!(
            bank.lookup("sounds/tone", false),
            PcmLookup::Pending
        ));
        assert!(bank.pcm("sounds/tone", false).is_none());
        assert!(bank.in_flight.is_empty());
        assert_eq!(bank.in_flight_bytes, 0);
        assert_eq!(
            bank.decoder
                .as_ref()
                .unwrap()
                .encoded_bytes
                .load(Ordering::Relaxed),
            0
        );
        drop(bank);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn queued_entries_decode_their_own_samples() {
        let files: Vec<_> = (0..8_i16)
            .map(|value| {
                let mut bytes = tone();
                let start = bytes.len() - 2 * std::mem::size_of::<i16>();
                bytes[start..start + std::mem::size_of::<i16>()]
                    .copy_from_slice(&value.to_le_bytes());
                (format!("sounds/offset{value}"), bytes)
            })
            .collect();
        let path = std::env::temp_dir().join(format!(
            "cinnabar-bank-offsets-{}.mcbesnd",
            std::process::id()
        ));
        std::fs::write(
            &path,
            assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &files).unwrap(),
        )
        .unwrap();
        let mut bank = SoundBank::open(&path, None).unwrap().unwrap();
        for (name, _) in &files {
            assert!(matches!(bank.lookup(name, false), PcmLookup::Pending));
        }
        for (value, (name, _)) in files.iter().enumerate() {
            let pcm = bank.pcm(name, false).unwrap();
            assert_eq!(pcm.samples[0], value as i16);
        }
        drop(bank);
        std::fs::remove_file(path).unwrap();
    }

    // A first play must not read its compressed file on the frame thread that asked for it.
    #[test]
    fn a_first_play_reads_its_file_on_a_decode_worker() {
        const LARGE: usize = 4 * 1024 * 1024;
        let mut large = tone();
        large.resize(LARGE, 0);
        let files = [
            ("sounds/warm".to_owned(), tone()),
            ("sounds/large".to_owned(), large),
        ];
        let bytes =
            assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &files).expect("encode");
        let path = std::env::temp_dir().join(format!(
            "cinnabar-bank-caller-{}.mcbesnd",
            std::process::id()
        ));
        std::fs::write(&path, bytes).expect("write");
        let mut bank = SoundBank::open(&path, None)
            .expect("open")
            .expect("present");
        assert!(bank.pcm("sounds/warm", false).is_some(), "workers started");
        let before = test_alloc::thread_allocated_bytes();
        let lookup = bank.lookup("sounds/large", false);
        let copied = test_alloc::thread_allocated_bytes() - before;
        assert!(matches!(lookup, PcmLookup::Pending));
        assert!(
            copied < (LARGE / 16) as u64,
            "the caller allocated {copied} bytes for a {LARGE}-byte file"
        );
        bank.pcm("sounds/large", false);
        assert!(!bank.is_decoding("sounds/large"), "a worker finished it");
        drop(bank);
        let _ = std::fs::remove_file(&path);
    }

    // Distinct first plays must not queue every compressed file at once.
    #[test]
    fn queued_decodes_are_bounded_until_polled() {
        let files: Vec<_> = (0..MAX_QUEUED_DECODES + 8)
            .map(|index| (format!("sounds/tone{index}"), tone()))
            .collect();
        let bytes =
            assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &files).expect("encode");
        let path = std::env::temp_dir().join(format!(
            "cinnabar-bank-backlog-{}.mcbesnd",
            std::process::id()
        ));
        std::fs::write(&path, bytes).expect("write");
        let mut bank = SoundBank::open(&path, None)
            .expect("open")
            .expect("present");
        let busy = files
            .iter()
            .filter(|(name, _)| matches!(bank.lookup(name, false), PcmLookup::Busy))
            .count();
        assert_eq!(busy, 8);
        assert!(
            bank.pcm("sounds/tone0", false).is_some(),
            "the backlog drains"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn open_reads_an_encoded_bank_and_decodes_a_pcm_file() {
        // One PCM16 mono FSB5 of two frames at 48 kHz.
        let mut fsb = b"FSB5".to_vec();
        let mode = (9_u64 << 1) | (2_u64 << 34);
        for value in [1_u32, 1, 8, 0, 4, 2, 0, 0] {
            fsb.extend(value.to_le_bytes());
        }
        fsb.resize(60, 0);
        fsb.extend(mode.to_le_bytes());
        fsb.extend([0, 0x40, 0, 0xc0]);
        let bytes = assets::sound_bank::encode_sound_bank(
            br#"{}"#,
            b"{}",
            b"{}",
            &[("sounds/test/tone".to_owned(), fsb)],
        )
        .expect("encode");
        let path =
            std::env::temp_dir().join(format!("cinnabar-bank-{}.mcbesnd", std::process::id()));
        std::fs::write(&path, bytes).expect("write");
        let mut bank = SoundBank::open(&path, None)
            .expect("open")
            .expect("present");
        let pcm = bank.pcm("sounds/test/tone", false).expect("decode");
        assert_eq!((pcm.channels, pcm.rate, pcm.frames()), (1, 48_000, 2));
        assert!(bank.pcm("sounds/test/missing", false).is_none());
        assert_eq!(bank.file_count(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
