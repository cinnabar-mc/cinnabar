//! Server resource-pack sound overrides: definitions, `sounds.json` routing and decodable files.
//!
//! The pack stack is prepared off the frame loop, so the result crosses through a generation-stamped
//! mailbox the engine polls each frame.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex},
};

use assets::{AudioAlternative, AudioDefinition, SoundEventTables, decode_sound};
use resource_pack::{LayeredPackView, PackDependency};
use serde_json::{Map, Value};

use super::voice::Pcm;

const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const WAVEFORM_EXTENSIONS: [&str; 3] = ["fsb", "ogg", "wav"];
const MAX_DEFINITIONS: usize = 8192;
/// Alternatives kept per definition and across the whole pack; extras are dropped.
const MAX_ALTERNATIVES: usize = 256;
const MAX_TOTAL_ALTERNATIVES: usize = 65_536;

#[derive(Default)]
pub struct ServerSoundPack {
    pub definitions: HashMap<Box<str>, AudioDefinition>,
    pub tables: Option<SoundEventTables>,
    /// Field-only overrides acquire their alternatives from the installed catalog.
    partial: HashMap<Box<str>, AudioDefinition>,
    /// Keep pack order because changing an event shape discards all earlier fields.
    routing_layers: Box<[Value]>,
    pub(super) files: HashSet<Box<str>>,
    view: Option<LayeredPackView>,
    /// Finite waveform candidates, ordered once on the pack preparation worker.
    pub(super) prewarm: Box<[Box<str>]>,
    /// Length of the prefix playable even when memory is constrained.
    low_memory_prewarm: usize,
}

impl std::fmt::Debug for ServerSoundPack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerSoundPack")
            .field("definitions", &self.definitions.len())
            .field("tables", &self.tables.is_some())
            .field("files", &self.files.len())
            .finish()
    }
}

fn float(value: Option<&Value>) -> Option<f32> {
    value?.as_f64().map(|n| n as f32).filter(|n| n.is_finite())
}

fn alternative(value: &Value) -> Option<AudioAlternative> {
    let (name, object) = match value {
        Value::String(name) => (name.as_str(), None),
        Value::Object(map) => (map.get("name")?.as_str()?, Some(map)),
        _ => return None,
    };
    let flag = |key: &str| object?.get(key)?.as_bool();
    Some(AudioAlternative {
        object_form: object.is_some(),
        name: name.into(),
        weight: object
            .and_then(|map| map.get("weight")?.as_u64())
            .map_or(1, |weight| weight.min(u64::from(u16::MAX)) as u16),
        volume: float(object.and_then(|map| map.get("volume"))),
        pitch: float(object.and_then(|map| map.get("pitch"))),
        is_3d: flag("is3D"),
        stream: flag("stream"),
        load_on_low_memory: flag("load_on_low_memory"),
    })
}

fn definition(name: &str, value: &Value) -> Option<AudioDefinition> {
    let map = value.as_object()?;
    let alternatives: Vec<AudioAlternative> = map
        .get("sounds")?
        .as_array()?
        .iter()
        .filter_map(alternative)
        .take(MAX_ALTERNATIVES)
        .collect();
    Some(definition_fields(
        name,
        map,
        alternatives.into_boxed_slice(),
    ))
}

fn definition_fields(
    name: &str,
    map: &Map<String, Value>,
    alternatives: Box<[AudioAlternative]>,
) -> AudioDefinition {
    let text = |key: &str| map.get(key).and_then(Value::as_str).map(Box::<str>::from);
    AudioDefinition {
        identifier: name.into(),
        category: map
            .get("category")
            .and_then(Value::as_str)
            .map(|name| name.to_ascii_lowercase().into()),
        subtitle: text("subtitle"),
        min_distance: float(map.get("min_distance")),
        max_distance: float(map.get("max_distance")),
        volume: float(map.get("volume")),
        pitch: float(map.get("pitch")),
        use_legacy_max_distance: map.get("__use_legacy_max_distance").map(|value| {
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned)
                .into()
        }),
        alternatives,
    }
}

/// 16-bit PCM RIFF/WAVE, mono or stereo at a playable rate; anything else is skipped.
pub(super) fn decode_wav(bytes: &[u8]) -> Option<Pcm> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut format, mut data) = (None, None);
    let mut at = 12_usize;
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().ok()?) as usize;
        let body = bytes.get(at + 8..(at + 8).checked_add(size)?.min(bytes.len()))?;
        match &bytes[at..at + 4] {
            b"fmt " if body.len() >= 16 => {
                let word = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
                let rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
                format = Some((word(0), word(2), rate, word(14)));
            }
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    // The Ogg decoder's rate range; a zero rate would never advance a voice.
    let ((1, channels @ 1..=2, rate @ 1000..=192_000, 16), data) = (format?, data?) else {
        return None;
    };
    let whole_frames = data.len() / (2 * usize::from(channels)) * 2 * usize::from(channels);
    Some(Pcm {
        channels: channels as u8,
        rate,
        samples: data[..whole_frames]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect::<Vec<_>>()
            .into(),
    })
}

/// Directory filters match exact suffixes, while waveform reads ignore ASCII case.
fn waveform_suffixes() -> &'static [String] {
    static SUFFIXES: LazyLock<Vec<String>> = LazyLock::new(|| {
        let mut suffixes = Vec::new();
        for extension in WAVEFORM_EXTENSIONS {
            for mask in 0..1 << extension.len() {
                let mut suffix = String::from(".");
                for (index, letter) in extension.chars().enumerate() {
                    suffix.push(if mask & (1 << index) == 0 {
                        letter
                    } else {
                        letter.to_ascii_uppercase()
                    });
                }
                suffixes.push(suffix);
            }
        }
        suffixes
    });
    &SUFFIXES
}

/// Gives pack priority precedence over extension preference within each layer.
fn waveform<T>(
    view: &LayeredPackView,
    path: &str,
    mut read: impl FnMut(&resource_pack::PackLayer<'_>, &str) -> Option<T>,
) -> Option<T> {
    let names = WAVEFORM_EXTENSIONS.map(|ext| format!("{path}.{ext}"));
    view.layers()
        .rev()
        .find_map(|layer| names.iter().find_map(|name| read(&layer, name)))
}

/// A sound identifies a route even with extra fields. Range overrides can also
/// carry an ignored `sounds` field without naming any materials.
fn is_material_map(entry: &Value) -> bool {
    entry.as_object().is_some_and(|fields| {
        !fields.contains_key("sound")
            && fields
                .keys()
                .any(|key| !matches!(key.as_str(), "volume" | "pitch" | "sounds"))
    })
}

/// Range overrides inherit shorthand sound names. Changing the route shape replaces the entry.
fn overlay(lower: &mut Value, higher: Value, event_map: bool) {
    match (lower, higher) {
        (slot @ Value::String(_), Value::Object(mut fields))
            if !fields.contains_key("sound")
                && (fields.contains_key("volume") || fields.contains_key("pitch")) =>
        {
            fields.insert("sound".into(), slot.take());
            *slot = Value::Object(fields);
        }
        (Value::Object(base), Value::Object(fields)) => {
            for (key, value) in fields {
                let events = key == "events";
                let slot = base.entry(key).or_insert(Value::Null);
                if event_map && is_material_map(slot) != is_material_map(&value) {
                    *slot = value;
                } else {
                    overlay(slot, value, events);
                }
            }
        }
        (slot, value) => *slot = value,
    }
}

/// Seed only the affected sets from the bank, then apply each override in stack order.
fn merged_routing(base: &Value, layers: &[Value]) -> Value {
    let mut routing = Value::Null;
    for path in [
        "/block_sounds",
        "/entity_sounds/entities",
        "/interactive_sounds/block_sounds",
        "/interactive_sounds/entity_sounds/entities",
        "/individual_event_sounds/events",
        "/individual_named_sounds/sounds",
    ] {
        let Some(Value::Object(lower)) = base.pointer(path) else {
            continue;
        };
        for entries in layers
            .iter()
            .filter_map(|layer| layer.pointer(path)?.as_object())
        {
            let section = routing_section(&mut routing, path);
            for name in entries.keys() {
                if section.get(name).is_none()
                    && let Some(original) = lower.get(name)
                {
                    section[name] = original.clone();
                }
            }
        }
    }
    for path in [
        "/entity_sounds/defaults",
        "/interactive_sounds/entity_sounds/defaults",
    ] {
        if let Some(original) = base.pointer(path)
            && layers.iter().any(|layer| layer.pointer(path).is_some())
        {
            *routing_section(&mut routing, path) = original.clone();
        }
    }
    for layer in layers {
        overlay(&mut routing, layer.clone(), false);
    }
    routing
}

/// Creates the object path for a known routing section.
fn routing_section<'a>(routing: &'a mut Value, path: &str) -> &'a mut Value {
    path.split('/')
        .skip(1)
        .fold(routing, |value, key| &mut value[key])
}

impl ServerSoundPack {
    /// `None` when the stack overrides no sound routing at all.
    pub fn from_view(view: &LayeredPackView) -> Option<Self> {
        let raw: Map<String, Value> = view.merged_sound_definitions();
        let mut alternatives_left = MAX_TOTAL_ALTERNATIVES;
        let mut partial = HashMap::new();
        let mut definitions = HashMap::new();
        for (name, value) in raw.into_iter().take(MAX_DEFINITIONS) {
            if let Some(fields) = value.as_object()
                && !fields.contains_key("sounds")
            {
                let def = definition_fields(&name, fields, Box::default());
                partial.insert(name.into_boxed_str(), def);
            } else if let Some(def) = definition(&name, &value)
                && let Some(left) = alternatives_left.checked_sub(def.alternatives.len())
            {
                alternatives_left = left;
                definitions.insert(name.into_boxed_str(), def);
            }
        }
        let routing_layers: Box<[_]> = view
            .read_layers_capped("sounds.json", u64::MAX)
            .filter_map(|layer| pack_json::parse_jsonc::<Value>(&layer).ok())
            .filter(Value::is_object)
            .collect();
        let routing = merged_routing(&Value::Null, &routing_layers);
        let blocks = Value::Object(view.merged_json_object("blocks.json", None));
        let tables = SoundEventTables::from_json(&routing, &blocks);
        // An individual event can supply only a volume or pitch for a bank sound.
        let partial_route = [
            "/individual_event_sounds/events",
            "/individual_named_sounds/sounds",
        ]
        .iter()
        .any(|path| {
            routing
                .pointer(path)
                .and_then(Value::as_object)
                .is_some_and(|entries| !entries.is_empty())
        });
        let tables = (partial_route || !tables.is_empty()).then_some(tables);
        let suffixes: Vec<_> = waveform_suffixes().iter().map(String::as_str).collect();
        let files: HashSet<Box<str>> = view
            .list_with_suffixes("", &suffixes)
            .into_iter()
            .filter_map(|path| {
                let (stem, _) = path.rsplit_once('.')?;
                if let Some(inputs) = view.dependencies() {
                    inputs.extend([PackDependency::File {
                        path: path.into(),
                        limit: MAX_FILE_BYTES,
                    }]);
                }
                Some(Box::from(stem.to_ascii_lowercase()))
            })
            .collect();
        if definitions.is_empty() && partial.is_empty() && tables.is_none() && files.is_empty() {
            return None;
        }
        let mut pack = Self {
            routing_layers,
            partial,
            definitions,
            tables,
            files,
            view: Some(LayeredPackView::new(view.shared_stack())),
            prewarm: Box::default(),
            low_memory_prewarm: 0,
        };
        pack.rank_prewarm_paths();
        Some(pack)
    }

    /// Only names shared by both catalogs need a combined definition.
    pub(super) fn inherited_definitions(
        &self,
        base: &assets::RuntimeAudioCatalog,
    ) -> HashMap<Box<str>, AudioDefinition> {
        self.definitions
            .iter()
            .chain(&self.partial)
            .filter_map(|(name, def)| {
                let lower = base.lookup(name)?;
                let mut merged = def.clone();
                if self.partial.contains_key(name) {
                    merged.alternatives = lower.alternatives.clone();
                }
                merged.category = merged.category.or_else(|| lower.category.clone());
                merged.subtitle = merged.subtitle.or_else(|| lower.subtitle.clone());
                merged.use_legacy_max_distance = merged
                    .use_legacy_max_distance
                    .or_else(|| lower.use_legacy_max_distance.clone());
                merged.min_distance = merged.min_distance.or(lower.min_distance);
                merged.max_distance = merged.max_distance.or(lower.max_distance);
                merged.volume = merged.volume.or(lower.volume);
                merged.pitch = merged.pitch.or(lower.pitch);
                Some((name.clone(), merged))
            })
            .collect()
    }

    /// Warm playable paths first so constrained clients can stop at the first excluded path.
    fn rank_prewarm_paths(&mut self) {
        let mut uses = HashMap::<&str, (usize, bool)>::new();
        for alt in self.definitions.values().flat_map(|def| &def.alternatives) {
            if alt.stream != Some(true) && alt.weight != 0 && self.contains(&alt.name) {
                let (count, allowed) = uses.entry(&alt.name).or_default();
                *count += 1;
                *allowed |= alt.load_on_low_memory != Some(false);
            }
        }
        let mut ranked: Vec<_> = uses.into_iter().collect();
        ranked.sort_unstable_by_key(|&(path, (count, allowed))| {
            (!allowed, std::cmp::Reverse(count), path)
        });
        self.low_memory_prewarm = ranked.partition_point(|&(_, (_, allowed))| allowed);
        self.prewarm = ranked
            .into_iter()
            .map(|(path, _)| Box::from(path))
            .collect();
    }

    /// Number of ranked paths eligible under the current memory setting.
    pub(super) fn prewarm_len(&self, low_memory: bool) -> usize {
        if low_memory {
            self.low_memory_prewarm
        } else {
            self.prewarm.len()
        }
    }

    /// Completes only affected sets against the bank. Empty sounds still override inherited ones.
    pub(super) fn overlay_tables(&self, base: &Value) -> Option<SoundEventTables> {
        let mut tables = self.tables.clone()?;
        if !base.is_null() && !self.routing_layers.is_empty() {
            let routing = merged_routing(base, &self.routing_layers);
            tables.merge(SoundEventTables::from_json(&routing, &Value::Null));
        }
        Some(tables)
    }

    /// Follows the decoder's extension and layer order without reading waveform bytes.
    pub(super) fn encoded_size(&self, path: &str) -> Option<usize> {
        waveform(self.view.as_ref()?, path, |layer, name| {
            layer
                .file_size(name)
                .filter(|&size| size <= MAX_FILE_BYTES)
                .map(|size| size as usize)
        })
    }

    /// Reads and decodes only the selected waveform on the bank's decoder worker.
    pub(super) fn decode(&self, path: &str) -> Option<Pcm> {
        let bytes = waveform(self.view.as_ref()?, path, |layer, name| {
            layer
                .read_file_with_limit(name, MAX_FILE_BYTES)
                .ok()
                .flatten()
        })?;
        if bytes.starts_with(b"RIFF") {
            return decode_wav(&bytes);
        }
        let sound = decode_sound(&bytes).ok()?;
        Some(Pcm {
            channels: sound.channels,
            rate: sound.sample_rate,
            samples: sound.samples.into(),
        })
    }

    pub(super) fn contains(&self, path: &str) -> bool {
        self.files.contains(path)
            || (path.bytes().any(|byte| byte.is_ascii_uppercase())
                && self.files.contains(path.to_ascii_lowercase().as_str()))
    }
}

static MAILBOX: Mutex<(u64, Option<Arc<ServerSoundPack>>)> = Mutex::new((0, None));

/// Serializes tests that publish to or observe the process-wide mailbox.
#[cfg(any(test, feature = "test-support"))]
pub static SERVER_SOUNDS_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Publishes the accepted session's server sounds; `None` clears them.
pub fn publish_server_sounds(pack: Option<Arc<ServerSoundPack>>) {
    let mut mailbox = MAILBOX.lock().unwrap_or_else(|poison| poison.into_inner());
    mailbox.0 += 1;
    mailbox.1 = pack;
}

/// Generation of the latest publication.
pub fn current_generation() -> u64 {
    MAILBOX
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .0
}

/// Releases the published pack, without a new publication, when `seen` is still the latest one.
/// The pack may own every archive of the ended session's stack, so it is freed off the frame.
pub(super) fn release_if_current(seen: u64) {
    let released = {
        let mut mailbox = MAILBOX.lock().unwrap_or_else(|poison| poison.into_inner());
        if mailbox.0 == seen {
            mailbox.1.take()
        } else {
            None
        }
    };
    if let Some(pack) = released {
        match bevy::tasks::AsyncComputeTaskPool::try_get() {
            Some(pool) => pool.spawn(async move { drop(pack) }).detach(),
            None => drop(pack),
        }
    }
}

/// The newly published server sounds since `seen`, if any; `Some(None)` means cleared.
pub fn poll_server_sounds(seen: &mut u64) -> Option<Option<Arc<ServerSoundPack>>> {
    let mailbox = MAILBOX.lock().unwrap_or_else(|poison| poison.into_inner());
    if mailbox.0 == *seen {
        return None;
    }
    *seen = mailbox.0;
    Some(mailbox.1.clone())
}

#[cfg(test)]
#[path = "server/loading_tests.rs"]
mod loading_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn definition_parses_scalar_and_object_alternatives() {
        let parsed = definition(
            "custom.beep",
            &json!({
                "category": "ui", "min_distance": 2, "__use_legacy_max_distance": "true",
                "sounds": ["sounds/a", {"name": "sounds/b", "volume": 0.5, "weight": 3, "is3D": false}]
            }),
        )
        .expect("definition");
        assert_eq!(parsed.alternatives.len(), 2);
        assert!(!parsed.alternatives[0].object_form);
        assert_eq!(parsed.alternatives[1].weight, 3);
        assert_eq!(parsed.alternatives[1].is_3d, Some(false));
        assert_eq!(parsed.min_distance, Some(2.0));
        assert_eq!(parsed.use_legacy_max_distance.as_deref(), Some("true"));
        assert!(definition("x", &json!({"category": "ui"})).is_none());
    }

    #[test]
    fn definition_keeps_a_bounded_number_of_alternatives() {
        let many = vec![json!({"name": "sounds/x", "weight": 65535}); MAX_ALTERNATIVES + 10];
        let parsed = definition("many", &json!({ "sounds": many })).expect("definition");
        assert_eq!(parsed.alternatives.len(), MAX_ALTERNATIVES);
    }

    pub(super) fn wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16_u32.to_le_bytes());
        for word in [1_u16, channels] {
            out.extend(word.to_le_bytes());
        }
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(16_u16.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn wav_pcm16_decodes_and_other_formats_are_skipped() {
        let pcm = decode_wav(&wav(2, 44_100, &[1, 2, 3, 4])).expect("wav");
        assert_eq!((pcm.channels, pcm.rate, pcm.frames()), (2, 44_100, 2));
        assert!(decode_wav(b"OggS").is_none());
        let mut float = wav(1, 8000, &[1]);
        float[20] = 3;
        assert!(decode_wav(&float).is_none());
    }

    // A zero rate never advances the voice, so it would play its first sample forever.
    #[test]
    fn wav_with_an_unusable_rate_is_skipped_and_partial_frames_dropped() {
        assert!(decode_wav(&wav(1, 0, &[1000, 1000])).is_none());
        assert!(decode_wav(&wav(1, 999, &[1000])).is_none());
        assert!(decode_wav(&wav(1, 192_001, &[1000])).is_none());
        let stereo = decode_wav(&wav(2, 48_000, &[1, 2, 3])).expect("wav");
        assert_eq!((stereo.frames(), stereo.samples.len()), (1, 2));
    }

    #[test]
    fn mailbox_reports_each_publication_once() {
        let _mailbox = SERVER_SOUNDS_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        publish_server_sounds(None);
        let mut seen = 0;
        assert!(matches!(poll_server_sounds(&mut seen), Some(None)));
        assert!(poll_server_sounds(&mut seen).is_none());
    }
}
