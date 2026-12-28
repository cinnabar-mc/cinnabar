use std::{
    io::{Cursor, Write},
    sync::Arc,
};

use assets::{SoundEventTables, sound_bank::SoundBankIndex};
use resource_pack::{LayeredPackView, validate_handoff};
use serde_json::json;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::ServerSoundPack;
use crate::audio::bank::SoundBank;

fn view(files: &[(&str, &[u8])]) -> LayeredPackView {
    let id = "42ee1e2f-5604-47cb-ab4c-7a978f9a83be";
    let manifest = json!({"format_version":2,"header":{"uuid":id,"version":[1,0,0]},"modules":[{"type":"resources"}]}).to_string();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes) in
        std::iter::once(("manifest.json", manifest.as_bytes())).chain(files.iter().copied())
    {
        zip.start_file(
            path,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(bytes).unwrap();
    }
    let archive = protocol::ResourcePackArchive::unencrypted(
        id.parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        zip.finish().unwrap().into_inner(),
    );
    LayeredPackView::new(validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![archive]),
    ))
}

fn bank(pack: Arc<ServerSoundPack>) -> SoundBank {
    let bytes = assets::sound_bank::encode_sound_bank(b"{}", b"{}", b"{}", &[]).unwrap();
    let mut bank = SoundBank::from_parts(
        SoundBankIndex::decode_prefix(&bytes).unwrap(),
        SoundEventTables::default(),
        None,
    );
    bank.install_server(Some(pack));
    bank
}

#[test]
fn every_sound_remains_playable_when_total_pcm_exceeds_the_cache_budget() {
    let wav = super::tests::wav(1, 8000, &vec![1234; 3 * 1024 * 1024]);
    let paths: Vec<_> = (0..18).map(|i| format!("sounds/tone{i}.wav")).collect();
    let definitions: serde_json::Map<_, _> = (0..18)
        .map(|i| {
            (
                format!("tone{i}"),
                json!({"category":"ui", "sounds":[format!("sounds/tone{i}")]}),
            )
        })
        .collect();
    let json = serde_json::to_vec(&json!({"sound_definitions":definitions})).unwrap();
    let mut files = vec![("sounds/sound_definitions.json", json.as_slice())];
    files.extend(paths.iter().map(|path| (path.as_str(), wav.as_slice())));
    let pack = Arc::new(ServerSoundPack::from_view(&view(&files)).unwrap());
    let mut bank = bank(pack);
    for i in 0..18 {
        let path = format!("sounds/tone{i}");
        let pcm = bank
            .pcm(&path, false)
            .unwrap_or_else(|| panic!("{path} must remain playable"));
        assert_eq!(pcm.samples.first(), Some(&1234));
    }
    assert_eq!(
        bank.pcm("sounds/tone0", false).unwrap().samples.first(),
        Some(&1234)
    );
}

#[test]
fn waveform_only_override_is_playable_without_redeclaring_a_definition() {
    let wav = super::tests::wav(1, 8000, &[1234, -1234]);
    let pack = ServerSoundPack::from_view(&view(&[("sounds/random/click.wav", &wav)]))
        .expect("a waveform override is a sound pack");
    let pcm = bank(Arc::new(pack))
        .pcm("sounds/random/click", false)
        .expect("override PCM");
    assert_eq!(&*pcm.samples, &[1234, -1234]);
}

#[test]
fn waveform_paths_follow_the_archive_case_insensitive_lookup() {
    let wav = super::tests::wav(1, 8000, &[1234, -1234]);
    let pack = ServerSoundPack::from_view(&view(&[("SOUNDS/RANDOM/CLICK.WAV", &wav)]))
        .expect("mixed-case waveform override");
    let mut bank = bank(Arc::new(pack));
    for path in ["sounds/random/click", "SOUNDS/RANDOM/CLICK"] {
        let pcm = bank.pcm(path, false).expect("override PCM");
        assert_eq!(&*pcm.samples, &[1234, -1234]);
    }
}

#[test]
fn server_blocks_json_supplies_materials_to_sound_routing() {
    let blocks = br#"{"stone":{"sound":"stone"}}"#;
    let sounds = br#"{"block_sounds":{"stone":{"events":{"break":"dig.stone"}}}}"#;
    let pack =
        ServerSoundPack::from_view(&view(&[("blocks.json", blocks), ("sounds.json", sounds)]))
            .expect("server block sound tables");
    let tables = pack.tables.as_ref().expect("tables");
    assert_eq!(tables.material_of("minecraft:stone"), Some("stone"));
    assert_eq!(tables.material_of("example:missing"), Some("stone"));
    assert_eq!(
        tables.block("stone", "break").unwrap().sound.as_ref(),
        "dig.stone"
    );
}

#[test]
fn replacing_a_pack_drops_old_failures_cached_pcm_and_pending_decodes() {
    let old = super::tests::wav(1, 8000, &[1234; 4000]);
    let new = super::tests::wav(1, 8000, &[-2345; 4000]);
    let old = Arc::new(
        ServerSoundPack::from_view(&view(&[
            ("sounds/shared.wav", &old),
            ("sounds/pending.wav", &old),
        ]))
        .unwrap(),
    );
    let new = Arc::new(
        ServerSoundPack::from_view(&view(&[
            ("sounds/shared.wav", &new),
            ("sounds/pending.wav", &new),
            ("sounds/missing.wav", &new),
        ]))
        .unwrap(),
    );
    let mut bank = bank(old);
    assert_eq!(
        bank.pcm("sounds/shared", false).unwrap().samples.first(),
        Some(&1234)
    );
    assert!(matches!(
        bank.lookup("sounds/pending", false),
        crate::audio::bank::PcmLookup::Pending
    ));
    assert!(bank.pcm("sounds/missing", false).is_none());
    bank.install_server(Some(new));
    for path in ["sounds/shared", "sounds/pending", "sounds/missing"] {
        assert_eq!(bank.pcm(path, false).unwrap().samples.first(), Some(&-2345));
    }
    bank.poll();
    assert_eq!(
        bank.pcm("sounds/pending", false).unwrap().samples.first(),
        Some(&-2345)
    );
}

#[test]
fn admitted_custom_sound_reaches_the_output_mixer() {
    let Some(path) = std::env::var_os("CINNABAR_TEST_SOUND_PACK") else {
        eprintln!(
            "skipping admitted_custom_sound_reaches_the_output_mixer: missing CINNABAR_TEST_SOUND_PACK fixture"
        );
        return;
    };
    let Some(event) = std::env::var_os("CINNABAR_TEST_SOUND_EVENT") else {
        eprintln!(
            "skipping admitted_custom_sound_reaches_the_output_mixer: missing CINNABAR_TEST_SOUND_EVENT fixture"
        );
        return;
    };
    let bytes = std::fs::read(&path).expect("admitted sound archive");
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    let id = manifest["header"]["uuid"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let version = manifest["header"]["version"]
        .as_array()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(".");
    drop(zip);
    let archive = protocol::ResourcePackArchive::unencrypted(id, version, String::new(), bytes);
    let view = LayeredPackView::new(validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![archive]),
    ));
    let pack = Arc::new(ServerSoundPack::from_view(&view).expect("admitted sounds"));
    let event = event.to_str().unwrap();
    let alternatives = pack.definitions[event].alternatives.clone();
    let mut bank = bank(pack);
    for alternative in &alternatives {
        let pcm = bank
            .pcm(&alternative.name, false)
            .expect("custom sound decoded");
        assert!(pcm.samples.iter().any(|sample| *sample != 0));
    }
    let mut engine = crate::audio::AudioEngine::new(Some(bank));
    engine.enqueue(crate::audio::engine::SoundRequest::new(event));
    let sources = engine.pump(None, 0.0, &crate::audio::AudioSettings::default());
    assert!(!sources.is_empty());
    let (mut device, mixer) = crate::named_audio::AudioDevice::memory_mixer();
    for source in sources {
        assert!(device.play_source(source));
    }
    let samples: Vec<i16> = mixer
        .take(crate::audio::voice::OUTPUT_RATE as usize * 2)
        .map(|sample| (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)
        .collect();
    assert!(samples.iter().any(|sample| *sample != 0));
    if let Some(output) = std::env::var_os("CINNABAR_TEST_SOUND_CAPTURE") {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(output).unwrap();
        output
            .write_all(&super::tests::wav(
                2,
                crate::audio::voice::OUTPUT_RATE,
                &samples,
            ))
            .unwrap();
    }
}

// Leaving a server must not leave its sounds, and the archives they read, pinned by the mailbox.
#[test]
fn ending_the_session_releases_the_published_pack_but_not_a_newer_one() {
    let _mailbox = super::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let wav = super::tests::wav(1, 8000, &[1234, -1234]);
    let pack = || {
        Arc::new(ServerSoundPack::from_view(&view(&[("sounds/random/click.wav", &wav)])).unwrap())
    };
    let mut engine = crate::audio::AudioEngine::new(None);
    let ended = pack();
    let released = Arc::downgrade(&ended);
    super::publish_server_sounds(Some(ended));
    engine.poll_server();
    engine.clear_server_if_current();
    test_time::eventually("the ended session's sounds are released", || {
        released.upgrade().is_none()
    });

    let next = pack();
    let kept = Arc::downgrade(&next);
    super::publish_server_sounds(Some(next));
    engine.clear_server_if_current();
    assert!(kept.upgrade().is_some(), "a newer session's pack survives");
    super::publish_server_sounds(None);
}

#[test]
fn custom_layers_preserve_unrelated_routes_and_choose_the_highest_waveform() {
    let upper = super::tests::wav(1, 48000, &[42; 8]);
    let view = resource_pack::test_support::layered_pack_view(&[
        &[
            (
                "sounds.json".into(),
                br#"{
                "individual_event_sounds":{"events":{"deny":"lower","attach":"old"}},
                "entity_sounds":{"entities":{"demo:a":{"events":{"hurt":"ouch"}}}}
            }"#
                .to_vec(),
            ),
            ("sounds/hit.ogg".into(), b"broken lower file".to_vec()),
        ],
        &[
            (
                "sounds.json".into(),
                br#"{
                "individual_event_sounds":{"events":{"attach":"new"}},
                "entity_sounds":{"entities":{"demo:b":{"events":{"hurt":""}}}}
            }"#
                .to_vec(),
            ),
            ("sounds/hit.wav".into(), upper.clone()),
        ],
    ]);
    let pack = ServerSoundPack::from_view(&view).unwrap();
    let tables = pack.tables.as_ref().unwrap();
    assert_eq!(&*tables.individual("deny").unwrap().sound, "lower");
    assert_eq!(&*tables.individual("attach").unwrap().sound, "new");
    assert_eq!(
        &*tables.entity("demo:a", "hurt", None).unwrap().sound,
        "ouch"
    );
    assert_eq!(
        tables.entity_lookup("demo:b", "hurt", None),
        assets::RouteLookup::Silent
    );
    assert_eq!(pack.encoded_size("sounds/hit"), Some(upper.len()));
    assert_eq!(pack.decode("sounds/hit").unwrap().samples[0], 42);
}

#[test]
fn custom_effects_play_even_without_an_optional_local_sound_bank() {
    use crate::audio::{AudioEngine, AudioSettings, engine::SoundRequest};
    let wav = super::tests::wav(1, 48000, &[42; 8]);
    let pack = ServerSoundPack::from_view(&view(&[
        ("sounds/hit.wav", &wav),
        (
            "sounds/sound_definitions.json",
            br#"{"hit":{"sounds":["sounds/hit"]}}"#,
        ),
    ]))
    .unwrap();
    let mut engine = AudioEngine::new(None);
    engine.install_server(Some(Arc::new(pack)));
    engine.enqueue(SoundRequest::new("hit"));
    assert!(engine.has_bank());
    test_time::eventually("server-only sound reaches playback", || {
        !engine.pump(None, 0.0, &AudioSettings::default()).is_empty()
    });
    engine.install_server(None);
    assert!(!engine.has_bank());
}

#[test]
fn custom_alternatives_keep_zero_weight_and_category_case_is_ignored() {
    let pack=ServerSoundPack::from_view(&view(&[
        ("sounds/sound_definitions.json",br#"{"format_version":"1.20.20",
        "sound_definitions":{"cue":{"category":"MuSiC","min_distance":2,"max_distance":32,
        "sounds":[{"name":"off","weight":0}, // never picked
        {"name":"on","is3D":true,"weight":2,"volume":0.25,"pitch":1.5,"stream":true,"load_on_low_memory":false}]}}}"#)
    ])).unwrap();
    let def = &pack.definitions["cue"];
    assert_eq!(def.alternatives[0].weight, 0);
    assert_eq!(def.category.as_deref(), Some("music"));
    assert_eq!(
        (def.min_distance, def.max_distance),
        (Some(2.0), Some(32.0))
    );
    let alt = &def.alternatives[1];
    assert_eq!(
        (alt.weight, alt.volume, alt.pitch),
        (2, Some(0.25), Some(1.5))
    );
    assert_eq!(
        (alt.is_3d, alt.stream, alt.load_on_low_memory),
        (Some(true), Some(true), Some(false))
    );
}

#[path = "archive_tests.rs"]
mod archive_tests;
