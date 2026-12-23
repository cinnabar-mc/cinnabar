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
