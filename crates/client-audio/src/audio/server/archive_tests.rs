//! Optional end-to-end check of a local pack, including archives with a wrapper directory.

use super::{ServerSoundPack, bank};
use crate::audio::{AudioEngine, AudioSettings, engine::Listener, route};
use resource_pack::test_support::pack_view;
use serde_json::Value;
use std::{collections::BTreeSet, io::Read, path::PathBuf, sync::Arc};

/// Collects only audio inputs from the resource pack in a distribution archive.
fn audio_files(path: PathBuf) -> Vec<(String, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let catalog = "sounds/sound_definitions.json";
    let prefix = zip
        .file_names()
        .find_map(|path| path.strip_suffix(catalog))
        .unwrap()
        .to_owned();
    let mut files = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).unwrap();
        let Some(name) = entry.name().strip_prefix(&prefix) else {
            continue;
        };
        if name != "sounds.json"
            && name != catalog
            && !name.ends_with(".ogg")
            && !name.ends_with(".wav")
            && !(name.ends_with(".json")
                && (name.starts_with("animations/") || name.starts_with("entity/")))
        {
            continue;
        }
        let name = name.to_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        files.push((name, data));
    }
    files
}

/// Compares explicit silences as well as audible entity and individual events.
fn check_routes(tables: &assets::SoundEventTables, root: &Value, base: &Value) {
    let entities = root["entity_sounds"]["entities"].as_object().unwrap();
    let mut events = 0;
    for (id, entity) in entities {
        for (name, entry) in entity["events"].as_object().unwrap() {
            let expected = entry.as_str().or_else(|| entry["sound"].as_str()).unwrap();
            let found = tables.entity_lookup(id, name, None);
            if expected.is_empty() {
                assert_eq!(found, assets::RouteLookup::Silent, "{id}/{name}");
            } else {
                assert_eq!(&*found.route().unwrap().sound, expected, "{id}/{name}");
            }
            events += 1;
        }
    }
    let individual = root["individual_event_sounds"]["events"]
        .as_object()
        .unwrap();
    for (event, value) in individual {
        let level = protocol::LevelAudioEvent {
            sound_event: event.as_str().into(),
            position: [1.0; 3],
            data: -1,
            actor_identifier: "".into(),
            is_baby: false,
            is_global: false,
            actor_unique_id: 0,
            fire_at_position: None,
        };
        let request = route::level_sound_request(tables, &level, &|_| None).unwrap();
        assert_eq!(&*request.name, value["sound"].as_str().unwrap());
    }
    let mut interactive = 0;
    for (material, set) in root["interactive_sounds"]["block_sounds"]
        .as_object()
        .unwrap()
    {
        for (event, value) in set["events"].as_object().unwrap() {
            let found = tables.interactive("player", event, material);
            let expected = if value.is_object() && value.get("sound").is_none() {
                base["interactive_sounds"]["block_sounds"][material]["events"][event]["sound"]
                    .as_str()
            } else {
                value.as_str().or_else(|| value["sound"].as_str())
            };
            assert_eq!(
                found.as_ref().map(|r| &*r.sound),
                expected.filter(|sound| !sound.is_empty()),
                "{material}/{event}"
            );
            if let Some(volume) = value["volume"].as_f64() {
                assert_eq!(found.unwrap().volume.min, volume as f32);
            }
            interactive += 1;
        }
    }
    eprintln!(
        "{} entities, {events} entity events, {} individual, {interactive} interactive",
        entities.len(),
        individual.len()
    );
}

#[test]
fn external_audio_archive() {
    let (Some(path), Some(base)) = (
        std::env::var_os("CINNABAR_TEST_AUDIO_ARCHIVE"),
        std::env::var_os("CINNABAR_TEST_BASE_PACK"),
    ) else {
        eprintln!(
            "skipping external_audio_archive: missing CINNABAR_TEST_AUDIO_ARCHIVE or CINNABAR_TEST_BASE_PACK"
        );
        return;
    };
    let mut files = audio_files(path.into());
    let view = pack_view(&files);
    let custom = ServerSoundPack::from_view(&view).unwrap();
    let raw = view.merged_sound_definitions();
    let routes: Value = pack_json::parse_jsonc(&view.read("sounds.json").unwrap()).unwrap();
    let base = PathBuf::from(base).canonicalize().unwrap();
    let base_routes: Value =
        pack_json::parse_jsonc(&std::fs::read(base.join("sounds.json")).unwrap()).unwrap();
    check_routes(
        &custom.overlay_tables(&base_routes).unwrap(),
        &routes,
        &base_routes,
    );
    let source: Value =
        pack_json::parse_jsonc(&view.read("sounds/sound_definitions.json").unwrap()).unwrap();
    if let Some(definitions) = source["sound_definitions"].as_object() {
        assert_eq!(definitions.len(), raw.len());
    }
    assert_eq!(custom.definitions.len(), raw.len());
    let mut paths = BTreeSet::new();
    let mut alternatives = 0;
    for (name, value) in &raw {
        let def = &custom.definitions[name.as_str()];
        let sounds = value["sounds"].as_array().unwrap();
        assert_eq!(def.alternatives.len(), sounds.len(), "{name}");
        for (alt, input) in def.alternatives.iter().zip(sounds) {
            assert_eq!(
                &*alt.name,
                input.as_str().or_else(|| input["name"].as_str()).unwrap()
            );
            paths.insert(alt.name.clone());
            alternatives += 1;
        }
    }
    check_animations(&files, &custom);
    let mut inherited = 0;
    for path in &paths {
        if !custom.contains(path) {
            let name = format!("{path}.fsb");
            let file = base
                .join(&name)
                .canonicalize()
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(file.starts_with(&base));
            files.push((name, std::fs::read(file).unwrap()));
            inherited += 1;
        }
    }
    paths.extend(custom.files.iter().cloned());
    if let Ok(name) = std::env::var("CINNABAR_TEST_SOUND_EVENT") {
        check_burst(Arc::new(custom), &name);
    }
    let count = |suffix: &str| {
        files
            .iter()
            .filter(|(name, _)| name.ends_with(suffix))
            .count()
    };
    eprintln!(
        "{} definitions, {alternatives} alternatives, {} OGG, {} WAV, {inherited} base files",
        raw.len(),
        count(".ogg"),
        count(".wav")
    );
    let pack = Arc::new(ServerSoundPack::from_view(&pack_view(&files)).unwrap());
    let mut bank = bank(pack);
    let mut bytes = 0;
    for path in &paths {
        let pcm = bank
            .pcm(path, false)
            .unwrap_or_else(|| panic!("decode failed for {path}"));
        assert!(pcm.frames() > 0, "{path}");
        bytes += std::mem::size_of_val(&*pcm.samples);
    }
    eprintln!("{} paths decoded, {bytes} PCM bytes", paths.len());
    let mut engine = AudioEngine::new(Some(bank));
    let settings = AudioSettings::default();
    let listener = Listener {
        position: [0.0; 3],
        right: [1.0, 0.0, 0.0],
    };
    for name in raw.keys() {
        let request = route::play_request(&protocol::PlayAudioEvent {
            name: name.as_str().into(),
            position: [0; 3],
            pitch: 1.0,
            volume: 1.0,
            loop_count: -1,
            server_sound_handle: None,
        });
        engine.enqueue(request);
        test_time::eventually("custom sound to start", || {
            let mut started = engine.pump(Some(listener), 0.0, &settings);
            assert_eq!(
                engine.stats.no_pcm + engine.stats.no_definition,
                0,
                "{name}"
            );
            started.first_mut().is_some_and(|s| s.next().is_some())
        });
    }
    assert_eq!(engine.stats.started as usize, raw.len());
    eprintln!("{:?}", engine.stats);
}

/// Exercises the actual entity alias and animation timeline readers for referenced clips.
fn check_animations(files: &[(String, Vec<u8>)], pack: &ServerSoundPack) {
    use particles::actor::{ActorEffectBindings, ClipEffect};
    let mut bindings = ActorEffectBindings::default();
    let mut clips = Vec::new();
    for (name, data) in files {
        if !name.starts_with("entity/") && !name.starts_with("animations/") {
            continue;
        }
        let Ok(doc) = pack_json::parse_jsonc::<Value>(data) else {
            continue;
        };
        if name.starts_with("animations/") {
            bindings.insert_animations(&doc);
        } else {
            bindings.insert_entity(&doc);
            let description = &doc["minecraft:client_entity"]["description"];
            if let Some(id) = description["identifier"].as_str() {
                for animation in description["animations"]
                    .as_object()
                    .into_iter()
                    .flat_map(|a| a.values())
                    .filter_map(Value::as_str)
                {
                    clips.push((id.to_owned(), animation.to_owned()));
                }
            }
        }
    }
    let mut sounds = 0;
    for (id, clip) in clips {
        for effect in bindings.clip_effects(&id, &clip, -1.0, f32::MAX) {
            if let ClipEffect::Sound { name, .. } = effect
                && pack.definitions.contains_key(name)
            {
                sounds += 1;
            }
        }
    }
    eprintln!("{sounds} animation cues resolved to custom definitions");
}

/// A finite effect should start immediately on every trigger once the warmup queue drains.
fn check_burst(pack: Arc<ServerSoundPack>, name: &str) {
    let finite: BTreeSet<_> = pack
        .definitions
        .values()
        .flat_map(|def| &def.alternatives)
        .filter(|alt| alt.stream != Some(true) && alt.weight > 0 && pack.contains(&alt.name))
        .map(|alt| alt.name.clone())
        .collect();
    let mut bank = bank(pack);
    test_time::eventually_within(
        std::time::Duration::from_secs(60),
        "custom effects to warm",
        || {
            bank.poll();
            !finite.iter().any(|path| bank.is_decoding(path))
        },
    );
    for path in &finite {
        assert!(
            matches!(
                bank.lookup(path, false),
                crate::audio::bank::PcmLookup::Ready(_)
            ),
            "cold {path}"
        );
    }
    let mut engine = AudioEngine::new(Some(bank));
    let (mut device, mut mixer) = crate::named_audio::AudioDevice::memory_mixer();
    let settings = AudioSettings::default();
    for _ in 0..32 {
        engine.enqueue(crate::audio::engine::SoundRequest::new(name));
        let mut sources = engine.pump(None, 0.0, &settings);
        assert_eq!(sources.len(), 1, "{:?}", engine.stats);
        assert!(device.play_source(sources.pop().unwrap()));
    }
    assert!(mixer.by_ref().take(9600).any(|s| s.abs() > 0.0));
    assert_eq!(engine.stats.started, 32);
    eprintln!("{} warm paths, burst {:?}", finite.len(), engine.stats);
}
