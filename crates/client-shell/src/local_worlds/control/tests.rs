use std::{io::Write, path::Path, time::Duration};

use super::*;
use crate::local_worlds::WorldsClient;

/// Send through the same queue as the endpoint, without driving a core or a renderer.
fn call(worlds: &mut LocalWorlds, action: Value) -> Result<Value, String> {
    let (reply, result) = Reply::channel();
    worlds.control(serde_json::from_value(action).unwrap(), reply);
    result.recv_timeout(Duration::from_secs(5)).unwrap()
}

/// Builds a one-manifest pack so the real archive and dependency checks run.
fn archive(path: &Path, id: &str, kind: &str, dependencies: Value) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    zip.start_file("manifest.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    let manifest = json!({
        "format_version": 2,
        "header": {"uuid": id, "version": [1,0,0], "name": kind, "description": "test"},
        "modules": [{"type": kind, "uuid": "33333333-3333-4333-8333-333333333333", "version": [1,0,0]}],
        "dependencies": dependencies,
    });
    zip.write_all(manifest.to_string().as_bytes()).unwrap();
    zip.finish().unwrap();
}

#[test]
fn local_world_control_persists_settings_and_reports_linked_packs_before_open() {
    let dir = tempfile::tempdir().unwrap();
    let manager = launcher_host::local_worlds::open_store(dir.path().join("worlds")).unwrap();
    let mut worlds = LocalWorlds::default();
    assert!(call(&mut worlds, json!("list")).is_err());
    worlds.client = Some(WorldsClient::spawn(manager.clone(), dir.path().join("no-core")).unwrap());
    assert!(call(&mut worlds, json!("accept_eula")).is_err());
    assert!(
        call(
            &mut worlds,
            json!({"create":{"name":"Bad","experiments":["multiplayer"]}})
        )
        .is_err()
    );
    assert!(manager.list().unwrap().is_empty());

    let created = call(
        &mut worlds,
        json!({"create":{
            "name":" Test ", "gamemode":"creative", "seed":-73, "flat":true,
            "cheats":false, "experiments":["beta_apis"]
        }}),
    )
    .unwrap();
    let id = created["id"].as_str().unwrap();
    assert_eq!(created["name"], "Test");
    assert_eq!(created["backend"], "bds");
    assert_eq!(created["gamemode"], "creative");
    assert_eq!(created["seed"], -73);
    assert_eq!(created["flat"], true);
    assert_eq!(created["cheats"], false);
    assert_eq!(created["experiments"], json!(["gametest"]));
    assert!(
        !manager
            .get(id)
            .unwrap()
            .options
            .enabled(WorldOption::Multiplayer)
    );
    let listed = call(&mut worlds, json!("list")).unwrap();
    assert_eq!(listed["worlds"][0], created);
    assert_eq!(listed["state"], "idle");
    assert!(
        listed["available_experiments"]
            .as_array()
            .unwrap()
            .contains(&json!("gametest"))
    );

    let behaviour = "11111111-1111-4111-8111-111111111111";
    let resource = "22222222-2222-4222-8222-222222222222";
    let bp = dir.path().join("logic.mcaddon");
    let rp = dir.path().join("art.mcpack");
    archive(
        &bp,
        behaviour,
        "script",
        json!([
            {"uuid":resource,"version":[1,0,0]},
            {"module_name":"@minecraft/server","version":"2.0.0-beta"}
        ]),
    );
    archive(&rp, resource, "resources", json!([]));
    let import = |kind: &str, path: &Path| json!({"import":{"id":id,"kind":kind,"path":path}});
    let report = call(&mut worlds, import("behaviour", &bp)).unwrap();
    assert_eq!(report["needs_beta_apis"], true);
    assert!(
        report["behaviour"][0]["description"]
            .as_str()
            .unwrap()
            .contains(resource)
    );
    let linked = call(&mut worlds, import("resource", &rp)).unwrap();
    assert_eq!(linked["resource"][0]["id"], resource);
    assert_eq!(linked["behaviour"][0]["id"], behaviour);
    assert!(
        !linked["behaviour"][0]["description"]
            .as_str()
            .unwrap()
            .contains(resource)
    );
    assert_eq!(
        call(&mut worlds, json!({"inspect":{"id":id}})).unwrap(),
        linked
    );
    assert!(call(&mut worlds, json!({"open":{"id":"unknown"}})).is_err());
    assert_eq!(worlds.menu().screen(), Screen::List);
    assert_eq!(
        call(&mut worlds, json!({"delete":{"id":id}})).unwrap()["deleted"],
        id
    );
    worlds.pump();
    assert!(worlds.menu().worlds().is_empty());
    assert!(manager.list().unwrap().is_empty());
}

#[test]
fn local_world_control_opens_by_id_and_cancels_through_the_menu() {
    let dir = tempfile::tempdir().unwrap();
    let manager = launcher_host::local_worlds::open_store(dir.path().join("worlds")).unwrap();
    let mut worlds = LocalWorlds::default();
    worlds.client = Some(WorldsClient::spawn(manager, dir.path().join("no-core")).unwrap());
    let create = json!({"create":{"name":"Same"}});
    let first = call(&mut worlds, create.clone()).unwrap();
    call(&mut worlds, create).unwrap();
    let id = &first["id"];
    assert_eq!(
        call(&mut worlds, json!({"open":{"id":id}})).unwrap()["opening"],
        *id
    );
    assert_eq!(worlds.menu().screen(), Screen::Opening);
    assert_eq!(worlds.menu().selected().unwrap().id, id.as_str().unwrap());
    assert!(call(&mut worlds, json!({"delete":{"id":id}})).is_err());
    call(&mut worlds, json!("close")).unwrap();
    assert_eq!(worlds.menu().screen(), Screen::List);
    assert!(worlds.take_ready().is_none());
}
