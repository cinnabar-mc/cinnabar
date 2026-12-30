use super::tests::tone;
use super::*;
use assets::AudioAlternative;

/// Builds one finite definition, optionally marked for streamed playback.
fn definition(name: &str, category: &str, stream: bool) -> AudioDefinition {
    AudioDefinition {
        identifier: name.into(),
        category: Some(category.into()),
        subtitle: None,
        min_distance: None,
        max_distance: None,
        volume: None,
        pitch: None,
        use_legacy_max_distance: None,
        alternatives: Box::new([AudioAlternative {
            object_form: true,
            name: format!("sounds/{name}").into(),
            weight: 1,
            volume: None,
            pitch: None,
            is_3d: None,
            stream: Some(stream),
            load_on_low_memory: None,
        }]),
    }
}

/// Opens an isolated bank containing these definitions and encoded test sounds.
fn bank(
    name: &str,
    definitions: &[AudioDefinition],
    files: &[(String, Vec<u8>)],
) -> (SoundBank, PathBuf) {
    let catalog = RuntimeAudioCatalog::decode(
        &assets::encode_audio_catalog([0; 32], [0; 32], definitions).unwrap(),
    )
    .unwrap();
    let path = std::env::temp_dir().join(format!(
        "cinnabar-prewarm-{name}-{}.mcbesnd",
        std::process::id()
    ));
    std::fs::write(
        &path,
        assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", files).unwrap(),
    )
    .unwrap();
    (
        SoundBank::open(&path, Some(Arc::new(catalog)))
            .unwrap()
            .unwrap(),
        path,
    )
}

#[test]
fn prewarming_caches_common_sounds_and_leaves_streams_and_music_alone() {
    let definitions = [
        definition("ui.accept", "ui", false),
        definition("step.stone", "block", false),
        definition("dig.stone", "block", false),
        definition("ui.stream", "ui", true),
        definition("music.test", "music", false),
    ];
    let files: Vec<_> = definitions
        .iter()
        .map(|definition| (definition.alternatives[0].name.to_string(), tone()))
        .collect();
    let (mut bank, path) = bank("common", &definitions, &files);
    bank.prewarm_common();
    assert_eq!(bank.in_flight.len(), 3);
    assert!(!bank.is_decoding("sounds/ui.stream"));
    assert!(!bank.is_decoding("sounds/music.test"));
    let mut cache_bytes = 0;
    for name in ["ui.accept", "step.stone", "dig.stone"] {
        let path = format!("sounds/{name}");
        let pcm = bank.pcm(&path, false).unwrap();
        assert!(Arc::ptr_eq(&pcm, bank.cache.get(path.as_str()).unwrap()));
        cache_bytes += pcm.samples.len() * std::mem::size_of::<i16>();
    }
    assert_eq!(bank.cache_bytes, cache_bytes);
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn common_prewarm_includes_normal_memory_bank_effects_at_startup() {
    let mut click = definition("ui.click", "ui", false);
    click.alternatives[0].load_on_low_memory = Some(false);
    let (mut bank, path) = bank(
        "normal-memory",
        &[click],
        &[("sounds/ui.click".into(), tone())],
    );
    bank.prewarm_common();
    assert!(bank.is_decoding("sounds/ui.click"));
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn common_prewarm_waits_for_normal_memory_for_bank_only_waveforms() {
    let (mut bank, path) = bank(
        "bank-only",
        &[definition("ui.click", "ui", false)],
        &[("sounds/large".into(), tone())],
    );
    let view = resource_pack::test_support::pack_view(&[(
        "sounds/sound_definitions.json".into(),
        br#"{"ui.click":{"sounds":[{"name":"sounds/large","load_on_low_memory":false}]}}"#.to_vec(),
    )]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    assert!(!bank.is_decoding("sounds/large"));
    bank.poll_with_memory(true);
    assert!(!bank.is_decoding("sounds/large") && bank.cached("sounds/large").is_none());
    bank.poll_with_memory(false);
    assert!(bank.is_decoding("sounds/large"));
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn normal_memory_does_not_restart_the_common_prewarm_budget() {
    let mut definitions: Vec<_> = (0..=PREWARM_SOUNDS_PER_GROUP)
        .map(|i| definition(&format!("ui.click{i}"), "ui", false))
        .collect();
    definitions[0].alternatives[0].load_on_low_memory = Some(false);
    let files: Vec<_> = definitions
        .iter()
        .map(|def| (def.alternatives[0].name.to_string(), tone()))
        .collect();
    let (mut bank, path) = bank("common-budget", &definitions, &files);
    bank.install_server(Some(Arc::default()));
    assert_eq!(bank.in_flight.len(), PREWARM_SOUNDS_PER_GROUP);
    bank.poll_with_memory(false);
    assert!(!bank.is_decoding("sounds/ui.click0"));
    assert_eq!(
        bank.in_flight.len() + bank.cache.len(),
        PREWARM_SOUNDS_PER_GROUP
    );
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn common_prewarm_skips_zero_weight_bank_waveforms_in_server_definitions() {
    let files = [("sounds/off".into(), tone()), ("sounds/on".into(), tone())];
    let (mut bank, path) = bank(
        "zero-weight",
        &[definition("ui.click", "ui", false)],
        &files,
    );
    let view = resource_pack::test_support::pack_view(&[(
        "sounds/sound_definitions.json".into(),
        br#"{"ui.click":{"sounds":[{"name":"sounds/off","weight":0},"sounds/on"]}}"#.to_vec(),
    )]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    assert!(bank.is_decoding("sounds/on"));
    assert!(!bank.is_decoding("sounds/off"));
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn prewarming_bounds_each_group_and_skips_oversized_inputs() {
    let mut definitions = Vec::new();
    for (prefix, category) in [("ui", "ui"), ("step", "block"), ("dig", "block")] {
        for index in 0..PREWARM_SOUNDS_PER_GROUP + 1 {
            definitions.push(definition(
                &format!("{prefix}.sound{index}"),
                category,
                false,
            ));
        }
    }
    definitions.push(definition("ui.large", "ui", false));
    let files: Vec<_> = definitions
        .iter()
        .map(|definition| {
            let mut bytes = tone();
            if &*definition.identifier == "ui.large" {
                bytes.resize(PREWARM_BYTES + 1, 0);
            }
            (definition.alternatives[0].name.to_string(), bytes)
        })
        .collect();
    let (mut bank, path) = bank("bounds", &definitions, &files);
    bank.prewarm_common();
    assert_eq!(bank.in_flight.len(), 3 * PREWARM_SOUNDS_PER_GROUP);
    assert!(bank.in_flight_bytes <= PREWARM_BYTES);
    assert!(!bank.is_decoding("sounds/ui.large"));
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn prewarming_prepares_every_alternative_of_routed_combat_sounds() {
    let mut attack = definition("fixture.hit", "player", false);
    attack.alternatives = (0..PREWARM_SOUNDS_PER_GROUP + 2)
        .map(|index| AudioAlternative {
            name: format!("sounds/strike{index}").into(),
            ..attack.alternatives[0].clone()
        })
        .collect();
    let definitions = [
        attack,
        definition("fixture.hurt", "player", false),
        definition("fixture.unrelated", "player", false),
    ];
    let files: Vec<_> = definitions
        .iter()
        .flat_map(|definition| &definition.alternatives)
        .map(|alternative| (alternative.name.to_string(), tone()))
        .collect();
    let (mut bank, path) = bank("combat", &definitions, &files);
    bank.tables = SoundEventTables::from_json(
        &serde_json::json!({
            "entity_sounds": {
                "defaults": {"events": {"attack.strong": "fixture.unrelated"}},
                "entities": {"player": {"events": {
                    "attack.strong": "fixture.hit", "hurt": "fixture.hurt"
                }}}
            }
        }),
        &serde_json::json!({}),
    );
    bank.prewarm_common();
    for definition in &definitions[..2] {
        for alternative in &definition.alternatives {
            assert!(bank.is_decoding(&alternative.name), "{}", alternative.name);
        }
    }
    assert!(!bank.is_decoding("sounds/fixture.unrelated"));
    test_time::eventually("combat sounds prepared before input", || {
        bank.poll();
        definitions[..2].iter().all(|definition| {
            definition
                .alternatives
                .iter()
                .all(|alternative| bank.cache.contains_key(&alternative.name))
        })
    });
    let mut engine = crate::audio::engine::AudioEngine::new(Some(bank));
    for definition in &definitions[..2] {
        engine.enqueue(crate::audio::engine::SoundRequest::new(
            &*definition.identifier,
        ));
    }
    assert_eq!(
        engine
            .pump(None, 0.0, &crate::audio::settings::AudioSettings::default())
            .len(),
        2,
        "the first combat cues must start without a later decode pump"
    );
    drop(engine);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn removing_an_override_rewarms_the_vanilla_combat_cue() {
    let definitions = [definition("fixture.hit", "player", false)];
    let hit = "sounds/fixture.hit";
    let (mut bank, path) = bank("replaced", &definitions, &[(hit.into(), tone())]);
    bank.tables = SoundEventTables::from_json(
        &serde_json::json!({"individual_event_sounds": {"events": {"attack.strong": "fixture.hit"}}}),
        &serde_json::json!({}),
    );
    let vanilla = bank.pcm(hit, false).unwrap();
    let view = resource_pack::test_support::pack_view(&[(format!("{hit}.fsb"), tone())]);
    let pack = ServerSoundPack::from_view(&view).unwrap();
    bank.install_server(Some(Arc::new(pack)));
    assert!(bank.is_decoding(hit));
    bank.install_server(None);
    assert!(bank.is_decoding(hit));
    let restored = bank.pcm(hit, false).unwrap();
    assert_eq!(restored.samples, vanilla.samples);
    assert!(!Arc::ptr_eq(&restored, &vanilla));
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn prewarming_charges_the_selected_combat_waveform() {
    let definitions = [
        definition("fixture.hit", "player", false),
        definition("ui.click", "ui", false),
    ];
    let hit = "sounds/fixture.hit";
    let click = "sounds/ui.click";
    let mut large = tone();
    large.resize(PREWARM_BYTES + 1, 0);
    let files = [(hit.into(), tone()), (click.into(), large.clone())];
    let (mut bank, path) = bank("overrides", &definitions, &files);
    bank.tables = SoundEventTables::from_json(
        &serde_json::json!({"individual_event_sounds": {"events": {"attack.strong": "fixture.hit"}}}),
        &serde_json::json!({}),
    );
    let view = resource_pack::test_support::pack_view(&[
        (format!("{hit}.FSB"), large),
        (format!("{click}.fsb"), tone()),
    ]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    assert!(!bank.is_decoding(hit));
    assert!(bank.is_decoding(click));
    assert!(matches!(bank.lookup(hit, false), PcmLookup::Pending));
    drop(bank);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_pump_resolves_a_full_batch_of_completed_cold_starts() {
    use crate::audio::{AudioEngine, AudioSettings, engine::SoundRequest};
    use std::task::{Context, Poll, Waker};

    let definitions: Vec<_> = (0..MAX_QUEUED_DECODES)
        .map(|i| definition(&format!("cold.{i}"), "player", false))
        .collect();
    let files: Vec<_> = definitions
        .iter()
        .map(|def| (def.alternatives[0].name.to_string(), tone()))
        .collect();
    let catalog = RuntimeAudioCatalog::decode(
        &assets::encode_audio_catalog([0; 32], [0; 32], &definitions).unwrap(),
    )
    .unwrap();
    let bytes = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &files).unwrap();
    let prefix = assets::sound_bank::sound_bank_prefix_len(&bytes).unwrap();
    let index = SoundBankIndex::decode_prefix(&bytes[..prefix]).unwrap();
    let (bank, mut driver) = SoundBank::with_range_source(index, Some(Arc::new(catalog)));
    let mut engine = AudioEngine::new(Some(bank));
    for def in &definitions {
        engine.enqueue(SoundRequest::new(&*def.identifier));
    }
    let settings = AudioSettings::default();
    assert!(engine.pump(None, 0.0, &settings).is_empty());
    let mut context = Context::from_waker(Waker::noop());
    for _ in &definitions {
        let Poll::Ready(Some(request)) = std::pin::pin!(driver.next()).poll(&mut context) else {
            panic!("cold start did not reach the decoder");
        };
        let completion = std::pin::pin!(request.complete(Some(tone())));
        assert!(
            completion.poll(&mut context).is_ready(),
            "short cue stalled"
        );
    }
    let started = engine.pump(None, 1.0 / 30.0, &settings);
    assert_eq!(
        started.len() + engine.stats.voice_limit as usize,
        definitions.len()
    );
}

#[test]
fn custom_prewarm_continues_across_batches_and_shares_finite_paths() {
    use crate::audio::{AudioEngine, AudioSettings, engine::SoundRequest};
    let count = MAX_QUEUED_DECODES + 3;
    let mut files = Vec::new();
    let mut definitions = serde_json::Map::new();
    for i in 0..count {
        let path = format!("sounds/effect{i}");
        files.push((format!("{path}.fsb"), tone()));
        definitions.insert(
            format!("effect{i}"),
            serde_json::json!({
                "category":"neutral", "sounds":[path, {"name":path, "pitch":1.2}]
            }),
        );
    }
    files.push(("sounds/long.fsb".into(), tone()));
    definitions.insert(
        "long".into(),
        serde_json::json!({"sounds":[{"name":"sounds/long","stream":true}]}),
    );
    files.push((
        "sounds/sound_definitions.json".into(),
        serde_json::to_vec(&definitions).unwrap(),
    ));
    let bytes = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    let view = resource_pack::test_support::pack_view(&files);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    assert!(!bank.in_flight.is_empty());
    assert!(
        bank.in_flight.len() < MAX_QUEUED_DECODES,
        "leave room for demand"
    );
    test_time::eventually("all finite effects warmed", || {
        bank.poll();
        bank.in_flight.is_empty()
    });
    assert_eq!(bank.cache.len(), count);
    assert!(!bank.cache.contains_key("sounds/long"));
    assert!(bank.ready_streams.is_empty());
    let mut engine = AudioEngine::new(Some(bank));
    for _ in 0..32 {
        engine.enqueue(SoundRequest::new("effect0"));
    }
    let sources = engine.pump(None, 0.0, &AudioSettings::default());
    assert_eq!(sources.len(), 32);
    assert_eq!(
        engine.stats.voice_limit + engine.stats.queue_overflow + engine.stats.decode_backlog,
        0
    );
}

#[test]
fn a_finite_start_sharing_a_stream_decode_retains_the_pcm() {
    let (mut bank, path) = bank("shared-stream", &[], &[("shared".into(), tone())]);
    assert!(matches!(bank.lookup("shared", true), PcmLookup::Pending));
    assert!(matches!(bank.lookup("shared", false), PcmLookup::Pending));
    let pcm = bank.pcm("shared", false).unwrap();
    bank.release_unclaimed_streams();
    assert!(
        matches!(bank.lookup("shared",false),PcmLookup::Ready(kept) if Arc::ptr_eq(&kept,&pcm))
    );
    std::fs::remove_file(path).unwrap();
}

/// Builds an interactive event with a single route or per-material overrides.
fn step_routing(entry: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "interactive_sounds":{"entity_sounds":{"entities":{"player":{"events":{"step":entry}}}}}
    }))
    .unwrap()
}

/// Installs two step overrides in priority order above a bank event.
fn layered_step_bank(
    base: serde_json::Value,
    lower: serde_json::Value,
    higher: serde_json::Value,
) -> SoundBank {
    let bytes =
        assets::sound_bank::encode_sound_bank(&step_routing(base), b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    let layer = |entry| [("sounds.json".into(), step_routing(entry))];
    let view = resource_pack::test_support::layered_pack_view(&[&layer(lower), &layer(higher)]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    bank
}

#[test]
fn three_layer_material_map_does_not_revive_bank_materials() {
    let bank = layered_step_bank(
        serde_json::json!({"wood":"obsolete"}),
        serde_json::json!({"sound":"old"}),
        serde_json::json!({"stone":"new","default":""}),
    );
    let tables = bank.tables();
    assert_eq!(
        &*tables.interactive("player", "step", "stone").unwrap().sound,
        "new"
    );
    assert!(tables.interactive("player", "step", "wood").is_none());
}

#[test]
fn three_layer_route_does_not_revive_bank_volume() {
    let bank = layered_step_bank(
        serde_json::json!({"sound":"old","volume":0.5}),
        serde_json::json!({"stone":"x"}),
        serde_json::json!({"sound":"new"}),
    );
    let route = bank
        .tables()
        .interactive("player", "step", "stone")
        .unwrap();
    assert_eq!(&*route.sound, "new");
    assert_eq!((route.volume.min, route.volume.max), (1.0, 1.0));
}

#[test]
fn material_map_replaces_a_bank_route_and_silences_other_materials() {
    let base = step_routing(serde_json::json!({"sound":"old"}));
    let bytes = assets::sound_bank::encode_sound_bank(&base, b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    let view = resource_pack::test_support::pack_view(&[(
        "sounds.json".into(),
        step_routing(serde_json::json!({"stone":"new","default":""})),
    )]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    let tables = bank.tables();
    assert_eq!(
        &*tables.interactive("player", "step", "stone").unwrap().sound,
        "new"
    );
    assert!(tables.interactive("player", "step", "wood").is_none());
}

#[test]
fn material_map_replaces_a_pack_route_without_reviving_earlier_materials() {
    let layer = |entry| [("sounds.json".into(), step_routing(entry))];
    let view = resource_pack::test_support::layered_pack_view(&[
        &layer(serde_json::json!({"wood":"obsolete"})),
        &layer(serde_json::json!({"sound":"old"})),
        &layer(serde_json::json!({"stone":"new","default":""})),
        &layer(serde_json::json!({"stone":{"pitch":1.25}})),
    ]);
    let tables = ServerSoundPack::from_view(&view).unwrap().tables.unwrap();
    let route = tables.interactive("player", "step", "stone").unwrap();
    assert_eq!((&*route.sound, route.pitch.min), ("new", 1.25));
    assert!(tables.interactive("player", "step", "wood").is_none());
    assert!(tables.interactive("player", "step", "cloth").is_none());
}

#[test]
fn partial_material_events_inherit_the_base_sound_and_sibling_events() {
    let base = br#"{"interactive_sounds":{"block_sounds":{"cloth":{"events":{
        "fall":{"sound":"fall.cloth","volume":0.4},"step":{"sound":"step.cloth"}
    }}}}}"#;
    let bytes = assets::sound_bank::encode_sound_bank(base, b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    let view = resource_pack::test_support::pack_view(&[(
        "sounds.json".into(),
        br#"{
        "interactive_sounds":{"block_sounds":{"cloth":{"events":{
            "fall":{"sounds":"unused","volume":0.3,"pitch":[1.5,0.8]}
        }}}}}"#
            .to_vec(),
    )]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    let route = bank
        .tables()
        .interactive("player", "fall", "cloth")
        .unwrap();
    assert_eq!(&*route.sound, "fall.cloth");
    assert_eq!(route.volume.min, 0.3);
    assert_eq!((route.pitch.min, route.pitch.max), (0.8, 1.5));
    assert_eq!(
        &*bank
            .tables()
            .interactive("player", "step", "cloth")
            .unwrap()
            .sound,
        "step.cloth"
    );
    bank.install_server(None);
    assert_eq!(
        bank.tables()
            .interactive("player", "fall", "cloth")
            .unwrap()
            .volume
            .min,
        0.4
    );
}

#[test]
fn individual_volume_only_pack_preserves_the_inherited_sound() {
    let base = br#"{"individual_event_sounds":{"events":{"deny":{"sound":"click","volume":0.5}}}}"#;
    let bytes = assets::sound_bank::encode_sound_bank(base, b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    let view = resource_pack::test_support::pack_view(&[(
        "sounds.json".into(),
        br#"{"individual_event_sounds":{"events":{"deny":{"volume":0.3}}}}"#.to_vec(),
    )]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    let route = bank.tables().individual("deny").unwrap();
    assert_eq!(&*route.sound, "click");
    assert_eq!(route.volume.min, 0.3);
}

#[test]
fn server_definitions_inherit_bank_fields_but_explicit_arrays_replace_all_choices() {
    let mut base = definition("effect", "hostile", false);
    base.min_distance = Some(3.0);
    base.volume = Some(0.75);
    let (mut bank, path) = bank("fields", &[base], &[]);
    for (fields, expected) in [
        (r#""pitch":1.25"#, Some("sounds/effect")),
        (
            r#""pitch":1.25,"sounds":["sounds/new"]"#,
            Some("sounds/new"),
        ),
        (r#""pitch":1.25,"sounds":[]"#, None),
    ] {
        let view = resource_pack::test_support::pack_view(&[(
            "sounds/sound_definitions.json".into(),
            format!(
                r#"{{"format_version":"1.14.0","sound_definitions":{{"effect":{{{fields}}}}}}}"#
            )
            .into_bytes(),
        )]);
        bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
        let def = bank.definition("effect").unwrap();
        assert_eq!(def.category.as_deref(), Some("hostile"));
        assert_eq!(
            (def.min_distance, def.volume, def.pitch),
            (Some(3.0), Some(0.75), Some(1.25))
        );
        assert_eq!(def.alternatives.first().map(|alt| &*alt.name), expected);
    }
    bank.install_server(None);
    assert_eq!(bank.definition("effect").unwrap().pitch, None);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn custom_prewarm_respects_low_memory_before_and_during_playback() {
    use crate::audio::{AudioEngine, AudioSettings};
    let view = resource_pack::test_support::pack_view(&[
        ("sounds/large.fsb".into(), tone()),
        ("sounds/shared.fsb".into(), tone()),
        (
            "sounds/sound_definitions.json".into(),
            br#"{
            "large":{"sounds":[
                {"name":"sounds/large","load_on_low_memory":false},
                {"name":"sounds/shared","load_on_low_memory":false},
                "sounds/shared"
            ]}
        }"#
            .to_vec(),
        ),
    ]);
    let (bank, file) = bank(
        "low-memory",
        &[definition("large", "ui", false)],
        &[("sounds/large".into(), tone())],
    );
    let mut engine = AudioEngine::new(Some(bank));
    engine.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    let mut settings = AudioSettings::default();
    settings.low_memory = true;
    assert!(!engine.bank().unwrap().is_decoding("sounds/large"));
    test_time::eventually("playable shared effect warmed", || {
        engine.pump(None, 0.0, &settings);
        let bank = engine.bank().unwrap();
        assert!(!bank.is_decoding("sounds/large") && bank.cached("sounds/large").is_none());
        bank.cached("sounds/shared").is_some()
    });
    settings.low_memory = false;
    test_time::eventually("unrestricted effect warmed", || {
        engine.pump(None, 0.0, &settings);
        engine.bank().unwrap().cached("sounds/large").is_some()
    });
    drop(engine);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn shorthand_routes_keep_the_sound_across_partial_overlays() {
    let base = br#"{"individual_event_sounds":{"events":{"deny":"bank.click"}},
        "entity_sounds":{"entities":{"demo:a":{"events":{"hurt":{"sound":"bank.hurt"}}}}}}"#;
    let bytes = assets::sound_bank::encode_sound_bank(base, b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    let view = resource_pack::test_support::layered_pack_view(&[
        &[("sounds.json".into(), br#"{
            "entity_sounds":{"entities":{"demo:a":{"events":{"hurt":"custom.hurt","death":""}}}}
        }"#.to_vec())],
        &[("sounds.json".into(), br#"{
            "individual_event_sounds":{"events":{"deny":{"pitch":1.25}}},
            "entity_sounds":{"entities":{"demo:a":{"events":{"hurt":{"volume":0.3},"death":{"pitch":1.2}}}}}
        }"#.to_vec())],
    ]);
    bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
    let route = bank.tables().entity("demo:a", "hurt", None).unwrap();
    assert_eq!((&*route.sound, route.volume.min), ("custom.hurt", 0.3));
    let route = bank.tables().individual("deny").unwrap();
    assert_eq!((&*route.sound, route.pitch.min), ("bank.click", 1.25));
    assert_eq!(
        bank.tables().entity_lookup("demo:a", "death", None),
        assets::RouteLookup::Silent
    );
}

#[test]
fn entity_defaults_alone_adjust_bank_events() {
    let base = br#"{
        "entity_sounds":{"defaults":{"events":{"hurt":"bank.hurt"}}},
        "interactive_sounds":{"block_sounds":{"stone":{"events":{"step":"bank.step"}}},
            "entity_sounds":{"defaults":{"pitch":0.75}}}
    }"#;
    let bytes = assets::sound_bank::encode_sound_bank(base, b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_index(SoundBankIndex::decode_prefix(&bytes).unwrap(), None);
    for (overrides, volume, pitch) in [
        (
            r#"{"entity_sounds":{"defaults":{"volume":0.25}}}"#,
            0.25,
            0.75,
        ),
        (
            r#"{"interactive_sounds":{"entity_sounds":{"defaults":{"pitch":1.0}}}}"#,
            1.0,
            1.0,
        ),
    ] {
        let view =
            resource_pack::test_support::pack_view(&[("sounds.json".into(), overrides.into())]);
        bank.install_server(Some(Arc::new(ServerSoundPack::from_view(&view).unwrap())));
        assert_eq!(
            bank.tables()
                .entity("demo:a", "hurt", None)
                .unwrap()
                .volume
                .min,
            volume
        );
        assert_eq!(
            bank.tables()
                .interactive("demo:a", "step", "stone")
                .unwrap()
                .pitch
                .min,
            pitch
        );
    }
}
