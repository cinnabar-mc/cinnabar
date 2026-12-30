use std::{path::Path, time::Duration};

use developer_control::{
    endpoint::Endpoint,
    protocol::{Command, Condition},
    server::ControlServer,
};
use mcp_stdio::{ToolServer, handle};
use serde_json::{Value, json};

use crate::{commands, tools::Server};

fn scratch(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("cinnabar-mcp-{label}-{}", std::process::id()))
}

fn result_json(reply: &Value) -> Value {
    serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn tools_list_names_every_tool() {
    let mut server = Server::new(scratch("list"));
    let reply = handle(
        &mut server,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .unwrap();
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "launch_client",
            "connect",
            "input",
            "import_skin",
            "import_cape",
            "chat",
            "clear_messages",
            "camera_path",
            "test_cape",
            "sign_in_fixture",
            "test_accounts",
            "global_packs",
            "local_worlds",
            "log_filter_set",
            "log_filter_get",
            "crash",
            "state",
            "benchmark_state",
            "wait_for",
            "screenshot",
            "record_start",
            "record_stop",
            "quit",
            "look_at"
        ]
    );
    let info = handle(&mut server, &json!({ "id": 2, "method": "initialize" })).unwrap();
    assert_eq!(info["result"]["serverInfo"]["name"], "cinnabar-mcp");
}

#[test]
fn tools_without_a_client_fail_with_guidance() {
    let mut server = Server::new(scratch("idle"));
    let reply = server.call("state", &json!({}));
    assert_eq!(reply["isError"], true);
    assert!(
        result_json(&reply)["error"]
            .as_str()
            .unwrap()
            .contains("launch_client")
    );
}

#[test]
fn sign_in_fixture_rejects_account_material() {
    let repo = Path::new("/repo");
    let control = repo.join(".local/developer-control");
    let (command, _) = commands::command(
        "sign_in_fixture",
        &json!({ "state": "opened" }),
        repo,
        &control,
    )
    .unwrap();
    assert_eq!(
        command,
        Command::SignInFixture {
            state: developer_control::protocol::SignInFixtureState::Opened,
        }
    );
    assert!(
        commands::command(
            "sign_in_fixture",
            &json!({ "state": "opened", "code": "secret" }),
            repo,
            &control,
        )
        .is_err()
    );
}

#[test]
fn sign_in_fixture_launch_rejects_visible_clients_and_unknown_states() {
    let mut server = Server::new(scratch("fixture-launch"));
    let reply = server.call(
        "launch_client",
        &json!({
        "env": { (developer_control::SIGN_IN_FIXTURE_ENV): "opened" }
        }),
    );
    assert_eq!(reply["isError"], true);
    assert_eq!(
        result_json(&reply)["error"],
        "sign-in fixtures require headless: true"
    );
    let reply = server.call(
        "launch_client",
        &json!({
            "headless": true,
        "env": { (developer_control::SIGN_IN_FIXTURE_ENV): "real_account" }
        }),
    );
    assert_eq!(reply["isError"], true);
    assert_eq!(
        result_json(&reply)["error"],
        "invalid sign-in fixture state"
    );
}

#[test]
fn remote_addresses_need_an_explicit_opt_in() {
    let mut server = Server::new(scratch("remote"));
    let reply = server.call("connect", &json!({ "address": "play.example.net:19132" }));
    assert_eq!(reply["isError"], true);
    assert!(
        result_json(&reply)["error"]
            .as_str()
            .unwrap()
            .contains("allow_remote")
    );
}

#[test]
fn tool_arguments_become_commands_with_resolved_paths() {
    let repo = Path::new("/repo");
    let control = repo.join(".local/developer-control");
    let (command, _) = commands::command("benchmark_state", &json!({}), repo, &control).unwrap();
    assert_eq!(command, Command::BenchmarkState);
    let (command, timeout) = commands::command(
        "wait_for",
        &json!({ "condition": "in_world", "timeout_ms": 1000 }),
        repo,
        &control,
    )
    .unwrap();
    assert_eq!(
        command,
        Command::WaitFor {
            condition: Condition::InWorld,
            timeout_ms: Some(1000),
            max_ticks: None
        }
    );
    assert!(timeout > Duration::from_millis(1000));
    let (command, _) = commands::command(
        "screenshot",
        &json!({ "path": "shots/a.png" }),
        repo,
        &control,
    )
    .unwrap();
    assert_eq!(
        command,
        Command::Screenshot {
            path: repo.join("shots/a.png")
        }
    );
    let (command, _) = commands::command("screenshot", &json!({}), repo, &control).unwrap();
    let Command::Screenshot { path } = command else {
        panic!("not a screenshot")
    };
    assert!(path.starts_with(control.join("screenshots")));
    let (command, _) =
        commands::command("record_start", &json!({ "fps": 30 }), repo, &control).unwrap();
    let Command::RecordStart(settings) = command else {
        panic!("not record_start")
    };
    assert_eq!(settings.fps, 30);
    assert!(settings.path.starts_with(control.join("recordings")));
    let portrait = json!({ "size": [1080, 1920], "fps": 60, "encoder": "auto" });
    let (command, _) = commands::command("record_start", &portrait, repo, &control).unwrap();
    let Command::RecordStart(settings) = command else {
        panic!("not record_start")
    };
    assert_eq!((settings.size, settings.fps), (Some([1080, 1920]), 60));
    for invalid in [
        json!({ "fps": 0 }),
        json!({ "size": [1081, 1920] }),
        json!({ "encoder": "quicksync" }),
        json!({ "path": "../clip.mp4" }),
    ] {
        assert!(commands::command("record_start", &invalid, repo, &control).is_err());
    }
    let (command, _) =
        commands::command("camera_path", &json!({ "release": true }), repo, &control).unwrap();
    assert_eq!(command, Command::CameraRelease);
    let (command, _) = commands::command("clear_messages", &json!({}), repo, &control).unwrap();
    assert_eq!(command, Command::ClearMessages);
    assert!(commands::command("camera_path", &json!({ "keyframes": [] }), repo, &control).is_err());
    assert!(commands::command("input", &json!({ "jumpp": true }), repo, &control).is_err());
}

/// Killing the client at the usual deadline would truncate a recording it is still writing.
#[test]
fn quitting_waits_for_an_unfinished_recording() {
    let finishing = json!({ "quitting": true, "finishing_recording": true });
    assert_eq!(
        crate::tools::exit_grace(&Ok(finishing)),
        commands::RECORD_STOP_TIMEOUT
    );
    for reply in [
        Ok(json!({ "quitting": true, "finishing_recording": false })),
        Ok(json!({ "quitting": true })),
        Err("the client has exited".to_owned()),
    ] {
        assert_eq!(
            crate::tools::exit_grace(&reply),
            crate::processes::EXIT_GRACE
        );
    }
}

#[test]
fn pointer_wheel_and_cape_tools_preserve_arguments() {
    let repo = Path::new("/repo");
    let arguments = json!({ "pointer": { "x": 24.5, "y": 100 }, "press": ["MouseLeft"], "wheel": { "y": -2, "unit": "pixel" } });
    let (command, _) = commands::command("input", &arguments, repo, repo).unwrap();
    let Command::Input(input) = command else {
        panic!("not input")
    };
    assert_eq!(input.pointer.unwrap().x, 24.5);
    assert_eq!(input.press, ["MouseLeft"]);
    assert_eq!(
        input.wheel.unwrap().unit,
        developer_control::protocol::WheelUnit::Pixel
    );
    let (command, _) =
        commands::command("test_cape", &json!({"enabled": true}), repo, repo).unwrap();
    assert_eq!(command, Command::TestCape { enabled: true });
    let (command, _) =
        commands::command("test_accounts", &json!({"enabled": false}), repo, repo).unwrap();
    assert_eq!(command, Command::TestAccounts { enabled: false });
    let (command, _) = commands::command(
        "global_packs",
        &json!({"action": {"deactivate": {"index": 0}}}),
        repo,
        repo,
    )
    .unwrap();
    assert_eq!(
        command,
        Command::GlobalPacks {
            action: Some(developer_control::protocol::GlobalPackAction::Deactivate { index: 0 })
        }
    );
    assert!(
        commands::command(
            "test_cape",
            &json!({"enabled": true, "typo": 1}),
            repo,
            repo
        )
        .is_err()
    );
}

#[test]
fn log_filter_tools_become_commands() {
    let repo = Path::new("/repo");
    let (command, _) = commands::command(
        "log_filter_set",
        &json!({ "spec": "net=debug,wgpu=warn" }),
        repo,
        repo,
    )
    .unwrap();
    assert_eq!(
        command,
        Command::LogFilterSet {
            spec: "net=debug,wgpu=warn".into()
        }
    );
    let (command, _) = commands::command("log_filter_get", &json!({}), repo, repo).unwrap();
    assert_eq!(command, Command::LogFilterGet);
    assert!(commands::command("log_filter_set", &json!({}), repo, repo).is_err());
    assert!(
        commands::command(
            "log_filter_set",
            &json!({ "spec": "net=debug", "level": "trace" }),
            repo,
            repo
        )
        .is_err()
    );
}

#[test]
fn log_filter_set_documents_every_log_category() {
    let definitions = crate::definitions::definitions();
    let description = definitions
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "log_filter_set")
        .unwrap()["description"]
        .as_str()
        .unwrap();
    for category in diagnostics::logging::Category::ALL {
        let name = category.name();
        assert!(
            description
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|word| word == name),
            "log_filter_set does not document the `{name}` category"
        );
    }
}

#[test]
fn attached_servers_relay_commands_and_replies() {
    let endpoint_path = scratch("attach").join("endpoint.json");
    let control = ControlServer::start(&endpoint_path).unwrap();
    let game_loop = std::thread::spawn(move || {
        for _ in 0..2_000 {
            let pending = control.drain().next();
            if let Some(pending) = pending {
                let outcome = match pending.command {
                    Command::Chat { text } => Ok(json!({ "sent": text })),
                    other => Err(format!("unexpected {other:?}")),
                };
                pending.reply.send(outcome);
                return;
            }
            test_time::idle();
        }
        panic!("no command arrived");
    });
    let mut server = Server::new(scratch("attach-repo"));
    server
        .attach(&Endpoint::read(&endpoint_path).unwrap())
        .unwrap();
    let reply = server.call("chat", &json!({ "text": "/showcase souls" }));
    assert_eq!(reply["isError"], false, "{reply}");
    assert_eq!(result_json(&reply)["sent"], "/showcase souls");
    game_loop.join().unwrap();
}

#[test]
fn a_timed_out_reply_does_not_desynchronise_later_calls() {
    let endpoint_path = scratch("timeout").join("endpoint.json");
    let control = ControlServer::start(&endpoint_path).unwrap();
    let game_loop = std::thread::spawn(move || {
        let mut answered = 0;
        for _ in 0..2_000 {
            let pending = control.drain().next();
            if let Some(pending) = pending {
                if matches!(pending.command, Command::State) {
                    std::thread::sleep(Duration::from_millis(300));
                }
                pending
                    .reply
                    .send(Ok(json!({ "for": format!("{:?}", pending.command) })));
                answered += 1;
                if answered == 2 {
                    return;
                }
            }
            test_time::idle();
        }
        panic!("commands did not arrive");
    });
    let mut server = Server::new(scratch("timeout-repo"));
    server
        .attach(&Endpoint::read(&endpoint_path).unwrap())
        .unwrap();
    assert!(
        server
            .send(&Command::State, Duration::from_millis(50))
            .is_err()
    );
    std::thread::sleep(Duration::from_millis(400));
    let reply = server
        .send(
            &Command::Chat {
                text: "after".into(),
            },
            Duration::from_secs(5),
        )
        .unwrap();
    assert!(reply["for"].as_str().unwrap().contains("after"), "{reply}");
    game_loop.join().unwrap();
}

#[test]
fn default_binaries_carry_the_platform_executable_suffix() {
    let repo = Path::new("/repo");
    assert_eq!(
        crate::tools::executable(repo, "target/debug/cinnabar", ".exe"),
        repo.join("target/debug/cinnabar.exe")
    );
    assert_eq!(
        crate::tools::executable(repo, "target/debug/cinnabar", ""),
        repo.join("target/debug/cinnabar")
    );
}

#[test]
fn cape_import_resolves_paths() {
    let repo = Path::new("/fixture/repo");
    let control = repo.join(".local/control");
    let (command, _) =
        commands::command("import_cape", &json!({"path":"cape.png"}), repo, &control).unwrap();
    assert_eq!(
        command,
        Command::ImportCape {
            path: repo.join("cape.png")
        }
    );
}

#[test]
fn skin_import_resolves_paths_and_rejects_unknown_arguments() {
    let repo = Path::new("/fixture/repo");
    let control = repo.join(".local/control");
    let (command, _) = commands::command(
        "import_skin",
        &json!({"path":"fixture.mcpack"}),
        repo,
        &control,
    )
    .unwrap();
    assert_eq!(
        command,
        Command::ImportSkin {
            path: repo.join("fixture.mcpack")
        }
    );
    assert!(
        commands::command(
            "import_skin",
            &json!({"path":"fixture.mcpack","extract":true}),
            repo,
            &control
        )
        .is_err()
    );
}

/// Evaluate the selector clause of the published `look_at` input schema the way a
/// JSON Schema client evaluates `oneOf` / `anyOf` on `required` clauses.
fn look_at_schema_accepts(arguments: &Value) -> bool {
    let definitions = crate::definitions::definitions();
    let schema = definitions
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "look_at")
        .unwrap()["inputSchema"]
        .clone();
    let (keyword, clauses) = if let Some(clauses) = schema.get("oneOf") {
        ("oneOf", clauses)
    } else {
        (
            "anyOf",
            schema
                .get("anyOf")
                .expect("look_at schema has no selector constraint"),
        )
    };
    let matches = clauses
        .as_array()
        .unwrap()
        .iter()
        .filter(|clause| {
            clause["required"]
                .as_array()
                .unwrap()
                .iter()
                .all(|field| arguments.get(field.as_str().unwrap()).is_some())
        })
        .count();
    match keyword {
        "oneOf" => matches == 1,
        _ => matches >= 1,
    }
}

#[test]
fn look_at_schema_accepts_each_selector_alone() {
    for arguments in [json!({ "unique_id": 42 }), json!({ "position": [1, 2, 3] })] {
        assert!(
            look_at_schema_accepts(&arguments),
            "schema rejects a valid single selector: {arguments}"
        );
    }
}

#[test]
fn look_at_schema_rejects_missing_selector() {
    assert!(!look_at_schema_accepts(&json!({ "frames": 12 })));
}

#[test]
fn look_at_schema_rejects_both_selectors() {
    assert!(
        !look_at_schema_accepts(&json!({ "unique_id": 42, "position": [1, 2, 3] })),
        "schema must not advertise a request the handler rejects"
    );
}

#[test]
fn look_at_arguments_become_a_command_without_angles() {
    let repo = Path::new("/repo");
    let control = repo.join(".local/developer-control");
    let target = json!({ "unique_id": 42, "frames": 12 });
    let (command, _) = commands::command("look_at", &target, repo, &control).unwrap();
    let wire = serde_json::to_value(&command).unwrap();
    assert_eq!(wire["cmd"], "look_at");
    assert!(
        wire.get("yaw").is_none() && wire.get("pitch").is_none(),
        "{wire}"
    );
    assert_eq!(wire["unique_id"], 42);
    assert_eq!(wire["frames"], 12);
    let (command, _) =
        commands::command("look_at", &json!({ "position": [1, 2, 3] }), repo, &control).unwrap();
    assert_eq!(
        serde_json::to_value(&command).unwrap()["position"],
        json!([1.0, 2.0, 3.0])
    );
    for invalid in [
        json!({}),
        json!({ "unique_id": 1, "position": [1, 2, 3] }),
        json!({ "position": [1, 2] }),
        json!({ "position": [1, 2, 3], "pitch": 30 }),
    ] {
        assert!(
            commands::command("look_at", &invalid, repo, &control).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn look_at_relays_target_and_returns_resolved_angles() {
    let endpoint_path = scratch("look-at-relay").join("endpoint.json");
    let control = ControlServer::start(&endpoint_path).unwrap();
    let game_loop = std::thread::spawn(move || {
        for _ in 0..2_000 {
            let pending = control.drain().next();
            if let Some(pending) = pending {
                let wire = serde_json::to_value(&pending.command).unwrap();
                assert_eq!(wire["cmd"], "look_at");
                assert_eq!(wire["unique_id"], 77);
                pending.reply.send(Ok(json!({
                    "yaw": 215.0,
                    "pitch": -30.0,
                    "target": [1.0, 2.0, 3.0]
                })));
                return;
            }
            test_time::idle();
        }
        panic!("no look_at command arrived");
    });
    let mut server = Server::new(scratch("look-at-repo"));
    server
        .attach(&Endpoint::read(&endpoint_path).unwrap())
        .unwrap();
    let reply = server.call("look_at", &json!({ "unique_id": 77 }));
    assert_eq!(reply["isError"], false, "{reply}");
    let result = result_json(&reply);
    assert_eq!(result["yaw"], 215.0);
    assert_eq!(result["pitch"], -30.0);
    assert_eq!(result["target"], json!([1.0, 2.0, 3.0]));
    game_loop.join().unwrap();
}

#[test]
fn local_world_schema_and_commands_use_one_action_and_resolve_pack_paths() {
    use developer_control::protocol::{LocalWorldAction, LocalWorlds, WorldPackKind};
    let definitions = crate::definitions::definitions();
    let schema = &definitions
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "local_worlds")
        .unwrap()["inputSchema"];
    let actions = schema["properties"]["action"]["oneOf"].as_array().unwrap();
    let repo = Path::new("/checkout");
    let call =
        |args| commands::command("local_worlds", &args, repo, repo).map(|(command, _)| command);
    assert_eq!(
        call(json!({})).unwrap(),
        Command::LocalWorlds(LocalWorlds::default())
    );
    for action in &actions[0]["enum"].as_array().unwrap()[..] {
        call(json!({"action": action})).unwrap();
    }
    for (name, fields) in [
        ("create", json!({"name": "Test", "flat": true})),
        ("inspect", json!({"id":"a"})),
        ("open", json!({"id":"a"})),
        ("delete", json!({"id":"a"})),
    ] {
        assert!(actions.iter().any(|schema| schema["required"][0] == name));
        call(json!({"action": {(name): fields}})).unwrap();
    }
    let import = actions
        .iter()
        .find(|schema| schema["required"][0] == "import")
        .unwrap();
    assert_eq!(
        import["properties"]["import"]["required"],
        json!(["id", "kind", "path"])
    );
    for path in ["fixtures/test.mcaddon", "/absolute/test.mcpack", "test.zip"] {
        assert_eq!(
            call(json!({"action":{"import":{"id":"a","kind":"resource","path":path}}})).unwrap(),
            Command::LocalWorlds(LocalWorlds {
                action: LocalWorldAction::Import {
                    id: "a".into(),
                    kind: WorldPackKind::Resource,
                    path: repo.join(path)
                }
            })
        );
    }
    assert!(call(json!({"action":"delete","id":"a"})).is_err());
}
