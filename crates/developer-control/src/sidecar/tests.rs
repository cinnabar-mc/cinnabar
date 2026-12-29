use serde_json::{Value, json};

use super::*;
use std::time::Duration;

fn setup(fixed_clock: bool) -> Setup {
    Setup {
        build: Build {
            version: "1.2.3".into(),
            commit: "abc123".into(),
            profile: "debug".into(),
        },
        os: "macOS 27.3".into(),
        gpu: Some("Test GPU".into()),
        fixed_clock,
        fps: 60,
        codec: Codec::H264,
    }
}

const CLEAN: Outcome = Outcome {
    encoder: Encoder::VideoToolbox,
    size: [1080, 1920],
    frames: 120,
    dropped_frames: 0,
    filled_frames: 0,
    complete: true,
};

fn manifest(fixed_clock: bool, outcome: Outcome) -> Manifest {
    Manifest::new(
        Path::new("/Users/someone/clips/clip.mp4"),
        setup(fixed_clock),
        ServerType::of_address("play.example.net:19132"),
        Scene {
            shader_pack: Some("Dusk".into()),
            resource_packs: vec![ResourcePack::server(Uuid::nil(), "1.0.0")],
            render_distance: Some(16),
            horizon_lod_chunks: Some(108),
        },
        outcome,
    )
}

/// The whole document, so a renamed, dropped or added field shows up here.
#[test]
fn the_manifest_reports_every_field_and_no_path_or_address() {
    assert_eq!(
        serde_json::to_value(manifest(false, CLEAN)).unwrap(),
        json!({
            "schema": 1,
            "video": "clip.mp4",
            "build": { "version": "1.2.3", "commit": "abc123", "profile": "debug" },
            "os": "macOS 27.3",
            "gpu": "Test GPU",
            "server_type": "remote",
            "fixed_clock": false,
            "resolution": { "width": 1080, "height": 1920 },
            "fps": 60,
            "codec": "h264",
            "encoder": "h264_videotoolbox",
            "frames": 120,
            "dropped_frames": 0,
            "filled_frames": 0,
            "shader_pack": "Dusk",
            "resource_packs": [{ "source": "server", "id": Uuid::nil().to_string(), "version": "1.0.0" }],
            "render_distance": 16,
            "horizon_lod_chunks": 108,
            "complete": true,
            "verified_realtime": true,
        })
    );
}

#[test]
fn only_a_complete_wall_clock_capture_is_verified_realtime() {
    let with = |change: fn(&mut Outcome)| {
        let mut outcome = CLEAN;
        change(&mut outcome);
        outcome
    };
    assert!(manifest(false, CLEAN).verified_realtime());
    assert!(!manifest(true, CLEAN).verified_realtime());
    for outcome in [
        with(|outcome| outcome.dropped_frames = 1),
        with(|outcome| outcome.filled_frames = 1),
        with(|outcome| outcome.complete = false),
        with(|outcome| outcome.frames = 0),
    ] {
        assert!(!manifest(false, outcome).verified_realtime(), "{outcome:?}");
        assert!(!manifest(true, outcome).verified_realtime(), "{outcome:?}");
    }
}

#[test]
fn server_types_keep_locality_only_and_the_furthest_wins() {
    for (address, expected) in [
        ("127.0.0.1:19132", ServerType::Local),
        ("localhost", ServerType::Local),
        ("192.168.1.20:19132", ServerType::Remote),
        ("play.example.net", ServerType::Remote),
    ] {
        assert_eq!(ServerType::of_address(address), expected);
    }
    assert!(ServerType::None < ServerType::Local && ServerType::Local < ServerType::Remote);
}

/// A server writes its packs' versions, so anything but three small numbers could name it.
#[test]
fn a_server_pack_version_keeps_only_its_numbers() {
    for (version, kept) in [
        ("1.2.3", Some("1.2.3")),
        ("1.2.3-play.example.net", Some("1.2.3")),
        ("1.2.3+10.1.2.3", Some("1.2.3")),
        ("10.1.2.3", None),
        ("play.example.net", None),
        ("1.2.example", None),
        ("1.2", None),
        ("", None),
    ] {
        let pack = serde_json::to_value(ResourcePack::server(Uuid::nil(), version)).unwrap();
        assert_eq!(
            pack.get("version").and_then(Value::as_str),
            kept,
            "{version}"
        );
    }
}

#[test]
fn both_sidecars_name_the_video_without_its_folder() {
    let mut paths = vec![
        ("/Users/someone/clips/clip.mp4", "clip.mp4"),
        (r"C:\Users\someone\clips\clip.mp4", "clip.mp4"),
        (r"/repo/C:\Users\someone\clip.mp4", "clip.mp4"),
        (r"\\host\someone\clip.mp4", "clip.mp4"),
        (r"C:/Users\alice\clip.mp4", "clip.mp4"),
        (r"/repo/C:/Users\alice\clip.mp4", "clip.mp4"),
        (r"\\server\share/dir\clip.mp4", "clip.mp4"),
        (r"/repo/\\server\share/dir\clip.mp4", "clip.mp4"),
        (r"//server/share\alice\clip.mp4", "clip.mp4"),
        ("clip.mp4", "clip.mp4"),
        ("clips/r\u{e9}sum\u{e9}.mp4", "r\u{e9}sum\u{e9}.mp4"),
    ];
    if cfg!(unix) {
        paths.push((r"clips/weird\name.mp4", r"weird\name.mp4"));
        paths.push((r"/clips/a:b/weird\name.mp4", r"weird\name.mp4"));
    }
    for (path, name) in paths {
        let video = Path::new(path);
        let manifest = Manifest::new(
            video,
            setup(false),
            ServerType::None,
            Scene::default(),
            CLEAN,
        );
        let log = EventLog::new(video, 60, false);
        for document in [
            serde_json::to_value(manifest).unwrap(),
            serde_json::to_value(log).unwrap(),
        ] {
            assert_eq!(document["video"], name, "{path}");
        }
    }
}

/// The size a player opens is the one FFmpeg wrote after cropping an odd side.
#[test]
fn the_manifest_reports_the_encoded_size() {
    let odd = Outcome {
        size: [1081, 1921],
        ..CLEAN
    };
    let document = serde_json::to_value(manifest(false, odd)).unwrap();
    assert_eq!(
        document["resolution"],
        json!({ "width": 1080, "height": 1920 })
    );
}

#[test]
fn events_serialize_as_flat_rows_on_the_video_timeline() {
    let mut log = EventLog::new(Path::new("clips/clip.mp4"), 60, false);
    let kinds = [
        EventKind::CameraKeyframe {
            index: 1,
            position: [1.0, 70.0, -2.5],
            yaw: 90.0,
            pitch: 10.0,
        },
        EventKind::PackChanged {
            resource_packs: Vec::new(),
        },
        EventKind::ShaderToggled { shader_pack: None },
        EventKind::CombatHit {
            target: ActorTarget::Player,
        },
        EventKind::Kill {
            target: ActorTarget::Entity,
        },
        EventKind::ChunkMilestone {
            milestone: 200,
            loaded_columns: 212,
        },
        EventKind::FrameTimeSample {
            fps: 60.0,
            mean_ms: 16.5,
            p99_ms: 17.0,
            max_ms: 20.0,
        },
    ];
    for (index, kind) in kinds.into_iter().enumerate() {
        log.push(400 + index as u64, 90 * index as u64, kind);
    }
    let row = |tick: u64, frame_index: u64, timestamp_ms: u64, mut rest: Value| {
        rest["tick"] = json!(tick);
        rest["frame_index"] = json!(frame_index);
        rest["timestamp_ms"] = json!(timestamp_ms);
        rest
    };
    assert_eq!(
        serde_json::to_value(&log).unwrap(),
        json!({
            "schema": 1, "video": "clip.mp4", "fps": 60, "fixed_clock": false,
            "events": [
                row(400, 0, 0, json!({
                    "kind": "camera_keyframe", "index": 1,
                    "position": [1.0, 70.0, -2.5], "yaw": 90.0, "pitch": 10.0
                })),
                row(401, 90, 1500, json!({ "kind": "pack_changed", "resource_packs": [] })),
                row(402, 180, 3000, json!({ "kind": "shader_toggled", "shader_pack": null })),
                row(403, 270, 4500, json!({ "kind": "combat_hit", "target": "player" })),
                row(404, 360, 6000, json!({ "kind": "kill", "target": "entity" })),
                row(405, 450, 7500, json!({
                    "kind": "chunk_milestone", "milestone": 200, "loaded_columns": 212
                })),
                row(406, 540, 9000, json!({
                    "kind": "frame_time_sample",
                    "fps": 60.0, "mean_ms": 16.5, "p99_ms": 17.0, "max_ms": 20.0
                })),
            ]
        })
    );
}

#[test]
fn sidecars_replace_an_earlier_recordings_files_and_leave_nothing_else() {
    let dir = std::env::temp_dir().join(format!("cinnabar-sidecar-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let video = dir.join("clip.v2.mp4");
    let paths = SidecarPaths::of(&video);
    assert_eq!(paths.manifest, dir.join("clip.v2.capture.json"));
    assert_eq!(paths.events, dir.join("clip.v2.events.json"));
    fs::write(&paths.manifest, "stale").unwrap();
    fs::write(&video, "stale").unwrap();
    paths.clear(&video).unwrap();
    assert!(!paths.manifest.exists() && !video.exists());
    for _ in 0..2 {
        paths
            .write(&manifest(false, CLEAN), &EventLog::new(&video, 60, false))
            .unwrap();
    }
    for path in [&paths.manifest, &paths.events] {
        let document: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(document["schema"], SCHEMA);
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_video_outlives_a_failure_to_remove_its_sidecars() {
    let directory = tempfile::tempdir().unwrap();
    let video = directory.path().join("clip.mp4");
    let paths = SidecarPaths::of(&video);
    fs::write(&video, "earlier").unwrap();
    fs::create_dir(&paths.events).unwrap();
    assert!(paths.clear(&video).is_err());
    assert_eq!(fs::read_to_string(&video).unwrap(), "earlier");
}

#[test]
fn hits_and_kills_are_credited_only_to_recent_attacks_on_that_actor() {
    let mut credit = CombatCredit::default();
    assert!(!credit.hurt(7, 10), "never attacked");
    credit.attacked(7, 10);
    credit.attacked(8, 12);
    assert!(!credit.hurt(9, 12));
    assert!(
        credit.hurt(7, 14),
        "a later attack elsewhere keeps the first"
    );
    assert!(!credit.hurt(7, 16), "one attack lands once");
    credit.attacked(7, 20);
    assert!(!credit.hurt(7, 41), "too late to be this attack");
    assert!(credit.died(7, 120));
    assert!(!credit.died(7, 120), "one death, one kill");
    assert!(!credit.died(8, 113), "too late to be this attack");
}

#[test]
fn chunk_milestones_fire_once_until_the_world_empties() {
    let mut milestones = ChunkMilestones::default();
    let mut reached = |loaded| match milestones.observe(loaded) {
        Some(EventKind::ChunkMilestone { milestone, .. }) => Some(milestone),
        _ => None,
    };
    assert_eq!(reached(9), None);
    assert_eq!(reached(49), Some(20));
    assert_eq!(reached(12), None);
    assert_eq!(reached(48), None);
    assert_eq!(reached(1_234), Some(1_000));
    assert_eq!(reached(0), None);
    assert_eq!(reached(10), Some(10));
}

#[test]
fn frame_times_sample_each_second_of_frames() {
    let mut times = FrameTimes::default();
    for _ in 0..99 {
        times.record(Duration::from_millis(10));
        assert_eq!(times.sample(), None);
    }
    times.record(Duration::from_millis(110));
    let Some(EventKind::FrameTimeSample {
        fps,
        mean_ms,
        p99_ms,
        max_ms,
    }) = times.sample()
    else {
        panic!("a second of frames made no sample");
    };
    assert!((fps - 100.0 / 1.1).abs() < 1e-9);
    assert!((mean_ms - 11.0).abs() < 1e-9);
    assert!((p99_ms - 10.0).abs() < 1e-9 && (max_ms - 110.0).abs() < 1e-9);
    assert_eq!(times.sample(), None);
}
