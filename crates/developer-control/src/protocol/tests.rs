use serde_json::json;

use super::*;
use crate::camera::Easing;

#[test]
fn sign_in_fixture_accepts_only_fixed_states_without_account_data() {
    assert_eq!(
        parse(json!({ "cmd": "sign_in_fixture", "state": "opened" })).unwrap(),
        Command::SignInFixture {
            state: SignInFixtureState::Opened
        }
    );
    assert!(
        parse(json!({ "cmd": "sign_in_fixture", "state": "opened", "code": "secret" })).is_err()
    );
    assert!(parse(json!({ "cmd": "sign_in_fixture", "state": "real_account" })).is_err());
}

fn parse(value: serde_json::Value) -> Result<Command, String> {
    let mut value = value;
    value["token"] = json!("t");
    Request::parse(&value.to_string())
        .map_err(|error| error.message)?
        .command()
}

#[test]
fn gyro_samples_parse_from_the_loopback_protocol() {
    assert_eq!(
        parse(json!({"cmd":"gyro_sample","gyro_rad_s":[0,1,0],"dt_s":0.01})).unwrap(),
        Command::GyroSample {
            gyro_rad_s: [0., 1., 0.],
            gravity: None,
            dt_s: 0.01,
            rotation: 0
        }
    );
    assert!(parse(json!({"cmd":"gyro_sample","gyro_rad_s":[0,1],"dt_s":0.01})).is_err());
}

#[test]
fn commands_parse_from_their_wire_form() {
    assert_eq!(
        parse(json!({ "cmd": "connect", "address": "127.0.0.1:19132" })).unwrap(),
        Command::Connect {
            address: "127.0.0.1:19132".into(),
            auth_cache: None,
        }
    );
    assert_eq!(
        parse(json!({ "cmd": "connect", "address": "example.invalid:19132", "auth_cache": "/test/private-token.json" })).unwrap(),
        Command::Connect {
            address: "example.invalid:19132".into(),
            auth_cache: Some("/test/private-token.json".into()),
        }
    );
    assert_eq!(
        parse(json!({ "cmd": "chat", "text": "/showcase souls" })).unwrap(),
        Command::Chat {
            text: "/showcase souls".into()
        }
    );
    let Command::Input(input) = parse(json!({
        "cmd": "input", "hold": ["Digit1"], "press": ["key.attack"], "press_frames": 3,
        "move": { "forward": 1 }, "sprint": true, "hotbar": 2,
        "look": { "yaw": 90, "pitch": -10, "frames": 30 }
    }))
    .unwrap() else {
        panic!("not input");
    };
    assert_eq!(input.hold, ["Digit1"]);
    assert_eq!(input.press_frames, Some(3));
    assert_eq!(input.movement.unwrap().forward, 1.0);
    assert_eq!(input.look.unwrap().frames, 30);
    let Command::CameraPath(path) = parse(json!({
        "cmd": "camera_path", "easing": "linear",
        "keyframes": [{ "t": 0, "position": [0, 70, 0], "yaw": 0, "pitch": 10 }]
    }))
    .unwrap() else {
        panic!("not a camera path");
    };
    assert_eq!(path.easing, Easing::Linear);
    let Command::RecordStart(record) =
        parse(json!({ "cmd": "record_start", "path": "clip.mp4" })).unwrap()
    else {
        panic!("not record_start");
    };
    assert_eq!(record.fps, DEFAULT_FPS);
    assert!(record.fixed_clock && record.audio);
    assert_eq!(record.encoder, video_encode::EncoderChoice::Libx264);
    assert_eq!(record.size, None);
    let Command::RecordStart(portrait) = parse(json!({
        "cmd": "record_start", "path": "clip.mp4", "size": [1080, 1920], "encoder": "auto"
    }))
    .unwrap() else {
        panic!("not record_start");
    };
    assert_eq!(portrait.size, Some([1080, 1920]));
    assert_eq!(portrait.encoder, video_encode::EncoderChoice::Auto);
    portrait.validate().unwrap();
    assert_eq!(
        parse(json!({ "cmd": "wait_for", "condition": { "chunks_loaded": { "radius": 4 } } }))
            .unwrap(),
        Command::WaitFor {
            condition: Condition::ChunksLoaded { radius: 4 },
            timeout_ms: None,
            max_ticks: None
        }
    );
    assert_eq!(
        parse(json!({
            "cmd": "wait_for", "condition": { "item": { "matches": "stone" } }, "max_ticks": 40
        }))
        .unwrap(),
        Command::WaitFor {
            condition: Condition::Item {
                matches: "stone".into(),
                count: 1
            },
            timeout_ms: None,
            max_ticks: Some(40)
        }
    );
    assert_eq!(parse(json!({ "cmd": "quit" })).unwrap(), Command::Quit);
}

#[test]
fn pointer_wheel_and_test_cape_parse_from_wire() {
    let Command::Input(input) = parse(json!({
        "cmd": "input", "pointer": {"x": 10, "y": 20}, "wheel": {"y": -1}, "press": ["MouseLeft"]
    }))
    .unwrap() else {
        panic!("not input")
    };
    assert_eq!(input.pointer, Some(Pointer { x: 10.0, y: 20.0 }));
    assert_eq!(
        input.wheel,
        Some(Wheel {
            y: -1.0,
            ..Wheel::default()
        })
    );
    assert!(parse(json!({"cmd": "input", "pointer": {"x": 1, "y": 2, "z": 3}})).is_err());
    assert!(parse(json!({"cmd": "input", "wheel": {"unit": "invalid"}})).is_err());
    assert_eq!(
        parse(json!({"cmd": "test_cape", "enabled": false})).unwrap(),
        Command::TestCape { enabled: false }
    );
    assert_eq!(
        parse(json!({"cmd": "test_accounts", "enabled": true})).unwrap(),
        Command::TestAccounts { enabled: true }
    );
    assert_eq!(
        parse(json!({"cmd": "global_packs"})).unwrap(),
        Command::GlobalPacks { action: None }
    );
    assert_eq!(
        parse(json!({"cmd": "global_packs", "action": {"activate": {"index": 1}}})).unwrap(),
        Command::GlobalPacks {
            action: Some(GlobalPackAction::Activate { index: 1 })
        }
    );
    assert_eq!(
        parse(json!({"cmd": "global_packs", "action": "apply"})).unwrap(),
        Command::GlobalPacks {
            action: Some(GlobalPackAction::Apply)
        }
    );
}

#[test]
fn unknown_commands_and_fields_are_rejected() {
    assert!(parse(json!({ "cmd": "fly_to_moon" })).is_err());
    assert!(parse(json!({ "cmd": "input", "jumpp": true })).is_err());
    assert!(parse(json!({ "cmd": "connect" })).is_err());
}

#[test]
fn log_filter_commands_parse_from_their_wire_form() {
    assert_eq!(
        parse(json!({ "cmd": "log_filter_set", "spec": "net=debug,wgpu=warn" })).unwrap(),
        Command::LogFilterSet {
            spec: "net=debug,wgpu=warn".into()
        }
    );
    assert_eq!(
        parse(json!({ "cmd": "log_filter_set", "spec": "" })).unwrap(),
        Command::LogFilterSet { spec: "".into() }
    );
    assert_eq!(
        parse(json!({ "cmd": "log_filter_get" })).unwrap(),
        Command::LogFilterGet
    );
    assert!(parse(json!({ "cmd": "log_filter_set" })).is_err());
    assert!(parse(json!({ "cmd": "log_filter_set", "spec": "net=debug", "level": 1 })).is_err());
    let line = request_line(
        4,
        "t",
        &Command::LogFilterSet {
            spec: "ui=trace".into(),
        },
    );
    assert_eq!(
        Request::parse(&line).unwrap().command().unwrap(),
        Command::LogFilterSet {
            spec: "ui=trace".into()
        }
    );
}

#[test]
fn envelopes_without_tokens_are_unauthenticated() {
    let missing = Request::parse(r#"{"id":3,"cmd":"state"}"#).unwrap_err();
    assert_eq!(missing.id, json!(3));
    assert!(missing.unauthenticated);
    assert!(Request::parse("not json").unwrap_err().unauthenticated);
    assert!(Request::parse("[1]").unwrap_err().unauthenticated);
}

#[test]
fn request_and_reply_lines_round_trip() {
    let line = request_line(9, "secret", &Command::State);
    let request = Request::parse(&line).unwrap();
    assert_eq!(
        (request.id.clone(), request.token.clone()),
        (json!(9), "secret".into())
    );
    assert_eq!(request.command().unwrap(), Command::State);
    assert_eq!(
        parse_reply(r#"{"id":9,"ok":true,"result":{"x":1}}"#).unwrap(),
        (json!(9), Ok(json!({ "x": 1 })))
    );
    assert_eq!(
        parse_reply(r#"{"id":9,"ok":false,"error":"nope"}"#).unwrap(),
        (json!(9), Err("nope".into()))
    );
}

#[test]
fn inventory_commands_parse_from_their_wire_form() {
    assert_eq!(
        parse(json!({ "cmd": "inventory_open" })).unwrap(),
        Command::InventoryOpen
    );
    assert_eq!(
        parse(json!({ "cmd": "inventory_close" })).unwrap(),
        Command::InventoryClose
    );
    assert_eq!(
        parse(json!({ "cmd": "inventory" })).unwrap(),
        Command::Inventory
    );
    assert_eq!(
        parse(json!({
            "cmd": "inventory_click", "container": "crafting_input", "slot": 8, "button": "right"
        }))
        .unwrap(),
        Command::InventoryClick(InventoryClick {
            container: InventoryContainer::CraftingInput,
            slot: 8,
            button: ClickButton::Right,
            shift: false,
        })
    );
    assert_eq!(
        parse(json!({ "cmd": "inventory_click", "container": "crafting_output", "shift": true }))
            .unwrap(),
        Command::InventoryClick(InventoryClick {
            container: InventoryContainer::CraftingOutput,
            slot: 0,
            button: ClickButton::Left,
            shift: true,
        })
    );
    for condition in ["inventory_ready", "inventory_settled"] {
        assert!(parse(json!({ "cmd": "wait_for", "condition": condition })).is_ok());
    }
    assert!(parse(json!({ "cmd": "inventory_click", "slot": 1 })).is_err());
    assert!(parse(json!({ "cmd": "inventory_click", "container": "cursor" })).is_err());
    assert!(
        parse(json!({ "cmd": "inventory_click", "container": "inventory", "slot": -1 })).is_err()
    );
    assert!(
        parse(json!({ "cmd": "inventory_click", "container": "inventory", "button": "middle" }))
            .is_err()
    );
    assert!(
        parse(json!({ "cmd": "inventory_click", "container": "inventory", "count": 1 })).is_err()
    );
}

#[test]
fn inventory_clicks_round_trip_through_the_request_line() {
    let command = Command::InventoryClick(InventoryClick {
        container: InventoryContainer::Inventory,
        slot: 35,
        button: ClickButton::Right,
        shift: false,
    });
    let line = request_line(7, "t", &command);
    let request = Request::parse(&line).unwrap();
    assert_eq!(request.id, json!(7));
    assert_eq!(request.command().unwrap(), command);
}

#[test]
fn look_at_parses_from_wire_by_unique_id_and_coordinates() {
    let by_id = serde_json::to_value(
        parse(json!({ "cmd": "look_at", "unique_id": -42, "frames": 10 })).unwrap(),
    )
    .unwrap();
    assert_eq!(by_id["cmd"], "look_at");
    assert_eq!(by_id["unique_id"], -42);
    assert_eq!(by_id["frames"], 10);
    assert!(by_id.get("yaw").is_none() && by_id.get("pitch").is_none());
    let by_position = serde_json::to_value(
        parse(json!({ "cmd": "look_at", "position": [1.5, 64.0, -8.0] })).unwrap(),
    )
    .unwrap();
    assert_eq!(by_position["position"], json!([1.5, 64.0, -8.0]));
    assert!(parse(json!({ "cmd": "look_at" })).is_err());
    assert!(parse(json!({ "cmd": "look_at", "unique_id": 1, "position": [0, 0, 0] })).is_err());
    assert!(parse(json!({ "cmd": "look_at", "position": [0, 0] })).is_err());
    assert!(parse(json!({ "cmd": "look_at", "unique_id": 1, "yaw": 30, "pitch": -10 })).is_err());
}

#[test]
fn raw_look_wire_form_keeps_bedrock_pitch_sign() {
    let Command::Input(input) = parse(json!({
        "cmd": "input", "look": { "yaw": 90, "pitch": 60, "frames": 0 }
    }))
    .unwrap() else {
        panic!("not input");
    };
    let look = input.look.unwrap();
    assert_eq!(look.yaw, 90.0);
    assert_eq!(look.pitch, 60.0);
    assert!(!look.relative);
    // An independent convention check: Bedrock pitch+ points the forward vector down.
    assert!(-(look.pitch.to_radians().sin()) < 0.0);
}

/// Every answer keeps its shape on the wire, and one without a form to check is refused.
#[test]
fn form_answers_round_trip_and_name_their_form() {
    for (answer, wire) in [
        (
            FormAnswer::Button { index: 1 },
            json!({ "button": { "index": 1 } }),
        ),
        (
            FormAnswer::Confirm { accept: false },
            json!({ "confirm": { "accept": false } }),
        ),
        (
            FormAnswer::Submit {
                values: vec![Value::Null, json!(true), json!([0, 2])],
            },
            json!({ "submit": { "values": [null, true, [0, 2]] } }),
        ),
        (FormAnswer::Close, json!("close")),
    ] {
        let command = Command::FormRespond { form_id: 7, answer };
        let sent = json!({ "cmd": "form_respond", "form_id": 7, "answer": wire });
        assert_eq!(parse(sent).unwrap(), command);
        let line = request_line(7, "t", &command);
        assert_eq!(Request::parse(&line).unwrap().command().unwrap(), command);
    }
    assert!(parse(json!({ "cmd": "form_respond", "answer": "close" })).is_err());
    assert!(parse(json!({ "cmd": "form_respond", "form_id": 7 })).is_err());
}

#[test]
fn local_world_actions_round_trip_and_reject_ambiguous_mutations() {
    let command = |action| parse(json!({"cmd": "local_worlds", "action": action}));
    assert_eq!(
        parse(json!({"cmd": "local_worlds"})).unwrap(),
        Command::LocalWorlds(LocalWorlds::default())
    );
    for action in [
        json!("list"),
        json!({"create":{"name":"Trial","gamemode":"creative","seed":i64::MIN,"flat":true,"cheats":false,"experiments":["gametest"]}}),
        json!({"create":{"name":"Trial","seed":"a seed"}}),
        json!({"import":{"id":"save","kind":"behavior","path":"example.mcaddon"}}),
        json!({"inspect":{"id":"save"}}),
        json!({"open":{"id":"save"}}),
        json!("accept_eula"),
        json!("close"),
        json!({"delete":{"id":"save"}}),
    ] {
        let parsed = command(action).unwrap();
        assert_eq!(
            parse(serde_json::to_value(&parsed).unwrap()).unwrap(),
            parsed
        );
    }
    for action in [
        json!({"create":{"name":"Trial","gamemode":"invalid"}}),
        json!({"create":{"name":"Trial","experiments":[true]}}),
        json!({"create":{"name":"Trial","cheat":true}}),
        json!({"import":{"id":"save","kind":"other","path":"example.zip"}}),
        json!({"delete":{}}),
        json!({"delete":{"id":"save","name":"Trial"}}),
        json!({"open":{"id":"save"},"delete":{"id":"save"}}),
    ] {
        assert!(command(action).is_err());
    }
}

fn record(fields: Value) -> RecordSettings {
    let mut settings = json!({ "path": "clip.mp4" });
    for (key, value) in fields.as_object().unwrap() {
        settings[key] = value.clone();
    }
    serde_json::from_value(settings).unwrap()
}

/// Clients reject fields they do not know, so a default request must not send the newer ones.
#[test]
fn a_default_recording_sends_only_fields_older_clients_know() {
    let line = request_line(7, "token", &Command::RecordStart(record(json!({}))));
    let sent: Value = serde_json::from_str(&line).unwrap();
    let mut fields: Vec<_> = sent.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(
        fields,
        [
            "audio",
            "cmd",
            "codec",
            "fixed_clock",
            "fps",
            "id",
            "path",
            "token"
        ]
    );
    let hardware = record(json!({ "encoder": "auto", "size": [1080, 1920] }));
    let line = request_line(7, "token", &Command::RecordStart(hardware.clone()));
    let sent = Request::parse(&line).unwrap().command().unwrap();
    assert_eq!(sent, Command::RecordStart(hardware));
}

#[test]
fn recordings_accept_only_encodable_rates_and_sizes() {
    for fields in [
        json!({}),
        json!({ "fps": 1 }),
        json!({ "fps": MAX_FPS, "size": [1080, 1920] }),
        json!({ "size": MAX_SIZE }),
        json!({ "size": [MAX_SIZE[1], MAX_SIZE[0]] }),
    ] {
        assert_eq!(record(fields.clone()).validate(), Ok(()), "{fields}");
    }
    for fields in [
        json!({ "fps": 0 }),
        json!({ "fps": MAX_FPS + 1 }),
        json!({ "fps": u32::MAX }),
        json!({ "size": [1081, 1920] }),
        json!({ "size": [0, 1920] }),
        json!({ "size": [16_384, 16_384] }),
        json!({ "size": [MAX_SIZE[0], MAX_SIZE[1] + 2] }),
    ] {
        assert!(record(fields.clone()).validate().is_err(), "{fields}");
    }
}

#[test]
fn recordings_accept_only_paths_to_an_mp4_file() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("folder.mp4");
    std::fs::create_dir(&folder).unwrap();
    for path in [
        directory.path().join("clip.mp4"),
        directory.path().join("CLIP.MP4"),
        "clips/my..clip.mp4".into(),
    ] {
        record(json!({ "path": path })).validate().unwrap();
    }
    for path in [
        folder,
        directory.path().to_owned(),
        directory.path().join("clip"),
        directory.path().join("clip.sh"),
        directory.path().join("clip.capture.json"),
        directory.path().join("nested/../clip.mp4"),
        "../clip.mp4".into(),
    ] {
        let settings = record(json!({ "path": path }));
        assert!(settings.validate().is_err(), "{}", settings.path.display());
    }
}

/// Every file a recording writes is checked, since clearing one and failing on the next would
/// destroy an earlier recording.
#[test]
fn recordings_are_refused_when_any_output_is_a_directory() {
    for output in ["capture.json", "events.json", "wav"] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("clip.mp4");
        std::fs::create_dir(path.with_extension(output)).unwrap();
        let error = record(json!({ "path": path })).validate().unwrap_err();
        assert!(error.contains(output), "{error}");
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("clip.mp4");
    std::fs::create_dir(path.with_extension("wav")).unwrap();
    let silent = record(json!({ "path": path, "audio": false }));
    assert_eq!(silent.validate(), Ok(()), "a silent recording has no WAV");
}
