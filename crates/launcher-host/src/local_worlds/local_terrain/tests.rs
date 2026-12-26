use launcher::local_worlds::packs::PackKind;
use mod_api::local_terrain::{Error, Query, Region, UNKNOWN};
use serde_json::{Value, json};

use super::{bridge::PREFIX, *};
use crate::local_worlds::{packs, test_support::scratch};

const WORLD: &str = "0123456789abcdef";

fn query() -> Query {
    Query {
        dimension: 0,
        min: [0, 64, 0],
        size: [1; 3],
        load: false,
    }
}

/// Access the player allowed, with the bridge of an opened world.
fn opened(level: &Path) -> (LocalTerrain, Arc<Bridge>) {
    let terrain = LocalTerrain::default();
    terrain.set_allowed(true);
    let bridge = terrain.prepare(WORLD, level).unwrap().expect("a bridge");
    (terrain, bridge)
}

/// A one-part reply to the first query, as the companion's log line.
fn line(nonce: &str, sequence: u64, reply: &Value) -> String {
    let frame = json!({ "nonce": nonce, "id": 1, "sequence": sequence, "part": 0, "total": 1,
        "data": reply.to_string() });
    format!("[2026-01-01 00:00:00:000 WARN] [Scripting] {PREFIX}{frame}")
}

fn scan(palette: &Value, cells: &[u16]) -> Value {
    json!({ "scanned": { "palette": palette, "cells": cells } })
}

fn companion_installed(level: &Path) -> bool {
    let packs = packs::read(level).expect("pack lists");
    let listed = packs
        .behaviour
        .iter()
        .any(|pack| pack.id == companion::PACK_ID);
    let held = packs::held_dir(level, PackKind::Behaviour, companion::PACK_ID).exists();
    assert_eq!(listed, held);
    listed
}

/// Withdrawal must reach a world that is about to start, not only the next one opened.
#[test]
fn a_world_gets_the_companion_only_while_access_is_allowed() {
    let level = scratch();
    let level = level.path();
    let terrain = LocalTerrain::default();
    assert!(terrain.prepare(WORLD, level).unwrap().is_none());
    assert!(!companion_installed(level));

    let starting = terrain.clone();
    terrain.set_allowed(true);
    assert!(starting.prepare(WORLD, level).unwrap().is_some());
    assert!(companion_installed(level));

    terrain.set_allowed(false);
    assert!(starting.prepare(WORLD, level).unwrap().is_none());
    assert!(!companion_installed(level));
}

/// A mod can hold a source across frames, so withdrawal has to end the source itself.
#[test]
fn withdrawing_access_ends_sources_already_handed_out() {
    let level = scratch();
    let (terrain, bridge) = opened(level.path());
    let source = terrain.source(WORLD).expect("a source");
    assert_eq!(source.read(&query()), Ok(None));
    assert!(bridge.observe(&line(bridge.nonce(), 1, &scan(&json!([]), &[UNKNOWN]))));
    assert!(source.read(&query()).unwrap().is_some());

    terrain.set_allowed(false);
    assert_eq!(source.read(&query()), Err(Error::Unavailable));
    assert!(terrain.source(WORLD).is_none());
}

#[test]
fn only_the_world_opened_last_has_a_source_while_its_server_lives() {
    let level = scratch();
    let (terrain, first) = opened(level.path());
    assert!(terrain.source("another").is_none());
    let second = terrain.prepare("another", level.path()).unwrap();
    assert!(terrain.source(WORLD).is_none());
    assert!(terrain.source("another").is_some());
    drop((first, second));
    assert!(terrain.source("another").is_none());
}

#[test]
fn replies_become_regions_with_canonical_states() {
    let level = scratch();
    let (terrain, bridge) = opened(level.path());
    let source = terrain.source(WORLD).unwrap();
    source.read(&query()).unwrap();
    let stairs = json!([{ "name": "minecraft:oak_stairs", "states": {
        "weirdo_direction": { "type": "int", "value": 2 },
        "upside_down_bit": { "type": "byte", "value": 1 },
    } }]);
    bridge.observe(&line(bridge.nonce(), 1, &scan(&stairs, &[0])));
    let region = source.read(&query()).unwrap().expect("a region");
    let states = r#"{"upside_down_bit":{"type":"byte","value":1},"weirdo_direction":{"type":"int","value":2}}"#;
    assert_eq!(
        *region,
        Region {
            session: 1,
            revision: 1,
            palette: vec![mod_api::local_terrain::BlockState {
                name: "minecraft:oak_stairs".into(),
                states: states.into(),
            }],
            cells: vec![0],
        }
    );
}

/// Other packs share the server's log, and nothing they print may pass for an answer.
#[test]
fn only_well_formed_replies_from_this_launch_count() {
    let level = scratch();
    let (terrain, bridge) = opened(level.path());
    let source = terrain.source(WORLD).unwrap();
    source.read(&query()).unwrap();
    assert!(!bridge.observe("[INFO] Server started."));
    assert!(bridge.observe("[INFO] Script event cinnabar_terrain:sync has been sent"));

    let nonce = bridge.nonce();
    let stone = json!([{ "name": "minecraft:stone", "states": {} }]);
    for refused in [
        line("wrong", 1, &scan(&stone, &[0])),
        line(nonce, 2, &scan(&stone, &[1])),
        line(nonce, 3, &scan(&stone, &[0, 0])),
        line(nonce, 4, &json!({ "scanned": {} })),
        format!("{PREFIX}{}", "x".repeat(1 << 16)),
        format!("{PREFIX}not json"),
    ] {
        assert!(bridge.observe(&refused), "consumed without an effect");
        assert_eq!(source.read(&query()), Ok(None), "{:.200}", refused);
    }
    bridge.observe(&line(nonce, 5, &scan(&stone, &[0])));
    assert!(source.read(&query()).unwrap().is_some());
}

/// Runs the companion inside the real server that `CINNABAR_BDS_TEST_BIN` names.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_dedicated_server_answers_through_the_companion() {
    use std::{fs, process::Command, time::Duration};

    use crate::local_worlds::{
        Cancel,
        ports::{bds_udp_mapping, free_bds_port, loopback},
        process::{Instance as _, Launch, SAVE_BUDGET, launch},
    };

    let Some(binary) = std::env::var_os("CINNABAR_BDS_TEST_BIN").map(std::path::PathBuf::from)
    else {
        eprintln!("SKIP dedicated server terrain: CINNABAR_BDS_TEST_BIN is not set");
        return;
    };
    let install = scratch();
    let install = install.path();
    copy_tree(binary.parent().expect("a server folder"), install);
    let level = install.join("worlds/probe");
    fs::create_dir_all(&level).unwrap();
    let port = free_bds_port(1, 0).unwrap();
    fs::write(
        install.join("server.properties"),
        format!(
            "level-name=probe\nlevel-type=FLAT\nlevel-seed=12345\ngamemode=creative\n\
             online-mode=false\nenable-lan-visibility=false\ntransport=nethernet\n\
             server-ip=127.0.0.1\nserver-port={port}\nmax-players=1\n\
             server-udp-ports={}\n\
             content-log-console-output-enabled=true\n",
            bds_udp_mapping(port, port, 1)
        ),
    )
    .unwrap();
    let (terrain, bridge) = opened(&level);
    let tap = Arc::clone(&bridge);
    let mut command = Command::new(install.join(binary.file_name().expect("a server file")));
    command.current_dir(install).env("LD_LIBRARY_PATH", ".");
    let process = launch(
        command,
        Launch {
            address: loopback(port),
            timeout: Duration::from_secs(90),
            save_budget: SAVE_BUDGET,
            ready: |line| line.contains("Server started."),
            label: "terrain fixture".into(),
            on_exit: None,
            tap: Some(Box::new(move |line| tap.observe(line))),
        },
        &Cancel::never(),
    )
    .unwrap();
    bridge.serve(Arc::clone(&process)).unwrap();

    let source = terrain.source(WORLD).unwrap();
    let mut query = Query {
        dimension: 1,
        min: [1024, 64, 1024],
        size: [mod_api::local_terrain::MAX_EXTENT; 3],
        load: false,
    };
    let known = |query: &Query, known: bool| {
        source
            .read(query)
            .ok()
            .flatten()
            .is_some_and(|region| region.cells.iter().all(|cell| (*cell != UNKNOWN) == known))
    };
    let limit = Duration::from_secs(30);
    test_time::eventually_within(limit, "unloaded chunks to read as unknown", || {
        known(&query, false)
    });
    query.load = true;
    test_time::eventually_within(limit, "loaded chunks to become known", || {
        known(&query, true)
    });
    process
        .send("execute in nether run setblock 1024 64 1024 oak_stairs [\"weirdo_direction\"=2]")
        .unwrap();
    test_time::eventually_within(limit, "a placed block to appear", || {
        source.read(&query).ok().flatten().is_some_and(|region| {
            let block = &region.palette[usize::from(region.cells[0])];
            block.name == "minecraft:oak_stairs"
                && block
                    .states
                    .contains(r#""weirdo_direction":{"type":"int","value":2}"#)
        })
    });
    process.stop(SAVE_BUDGET).expect("stop");
    test_time::eventually("the ended server to stop answering", || {
        source.read(&query) == Err(Error::Unavailable)
    });
}

/// Copies a server folder, which the fixture must not write its world into.
#[cfg(any(windows, target_os = "linux"))]
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            if entry.file_name() != "worlds" {
                copy_tree(&entry.path(), &target);
            }
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
