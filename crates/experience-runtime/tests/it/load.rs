use crate::common;
use experience_sdk::artifact::{ASSETS_DIR, INDEX_FILE, MANIFEST_FILE, SERVER_WASM};

use std::fs;
use std::path::Path;

use common::{
    current_api, edit_index, edit_manifest, hello_wasm, older_component_dir, probe_dir,
    probe_dir_with, probe_wasm, rehash,
};
use experience_runtime::limits::{
    MAX_ARTIFACT_ENTRIES, MAX_COMPONENT_BYTES, MAX_INDEX_BYTES, MAX_MANIFEST_BYTES,
    MAX_VERSION_BYTES,
};
use experience_runtime::load::{engine, load};
use experience_runtime::manifest::{CLIENT_TABLE, read_manifest};
use experience_runtime::protocol::{
    BlockDef, BlockDrops, BlockItem, ItemDef, Mining, PlacementState, StateDef, StateValues,
    Texture,
};
use tempfile::TempDir;

/// Loads `dir`, which must fail, and returns the error chain. Every load error names the
/// directory.
fn refusal(dir: &Path) -> String {
    let (engine, _ticker) = engine().unwrap();
    let error = match load(&engine, dir) {
        Ok(_) => panic!("{} loaded", dir.display()),
        Err(error) => format!("{error:#}"),
    };
    let shown = dir.display().to_string();
    assert!(
        error.contains(&shown),
        "error does not name {shown}: {error}"
    );
    error
}

/// A probe artifact whose `server.wasm` is `bytes`, with the index following.
fn with_server_wasm(bytes: Vec<u8>) -> TempDir {
    probe_dir_with(|dir| {
        fs::write(dir.join(SERVER_WASM), bytes).unwrap();
        rehash(dir);
    })
}

/// The probe's core module with a custom section appended so it is exactly `len` bytes.
fn padded_probe(len: usize) -> Vec<u8> {
    const NAME: &[u8] = b"padding";
    let mut module = probe_wasm().to_vec();
    // Section id 0, its size as a 5-byte LEB128, the name; zeros fill the rest.
    let size = u32::try_from(len - module.len() - 6).unwrap();
    module.push(0);
    for shift in [0, 7, 14, 21] {
        module.push(0x80 | ((size >> shift) & 0x7f) as u8);
    }
    module.push((size >> 28) as u8);
    module.push(NAME.len() as u8);
    module.extend_from_slice(NAME);
    module.resize(len, 0);
    module
}

/// Pads the TOML file at `path` with a trailing comment so it is exactly `len` bytes.
fn pad_toml(path: &Path, len: usize) {
    let mut text = fs::read_to_string(path).unwrap();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push('#');
    text.push_str(&"x".repeat(len - text.len()));
    fs::write(path, text).unwrap();
}

/// Files and directories below `dir`.
fn entries(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            1 + if entry.file_type().unwrap().is_dir() {
                entries(&entry.path())
            } else {
                0
            }
        })
        .sum()
}

#[test]
fn probe_registers_counter_block() {
    let dir = probe_dir();
    let (engine, _ticker) = engine().unwrap();
    let loaded = load(&engine, dir.path()).unwrap();
    assert_eq!(loaded.manifest.id, "probe");
    assert_eq!(loaded.manifest.version, "0.1.0");
    let texture = dir.path().join(ASSETS_DIR).join("counter.png");
    assert_eq!(
        loaded.blocks[..1],
        [BlockDef {
            id: "probe:counter".to_owned(),
            display_name: "Probe Counter".to_owned(),
            textures: vec![Texture {
                slot: "*".to_owned(),
                path: texture.to_str().unwrap().to_owned(),
            }],
            mining: Mining::Breakable { hardness: 1.0 },
            states: Vec::new(),
            placement: Vec::new(),
            visual: None,
            permutations: Vec::new(),
            network: false,
            drops: BlockDrops::Itself,
            item: BlockItem::Listed,
            redstone: false,
        }]
    );
}

/// The probe's content rules: its bus has no item and drops nothing by itself, its node's item
/// and its cell are unlisted, and its other blocks drop themselves with listed items.
#[test]
fn probe_content_rules_apply() {
    let dir = probe_dir();
    let (engine, _ticker) = engine().unwrap();
    let loaded = load(&engine, dir.path()).unwrap();
    let rules: Vec<_> = loaded
        .blocks
        .iter()
        .map(|block| (block.id.as_str(), block.drops, block.item))
        .collect();
    assert_eq!(
        rules,
        [
            ("probe:counter", BlockDrops::Itself, BlockItem::Listed),
            ("probe:lamp", BlockDrops::Itself, BlockItem::Listed),
            ("probe:node", BlockDrops::Itself, BlockItem::Unlisted),
            ("probe:bus", BlockDrops::Nothing, BlockItem::None),
        ]
    );
}

/// The probe declares its cell, one to a stack, with the counter's texture for an icon.
#[test]
fn probe_registers_its_item() {
    let dir = probe_dir();
    let (engine, _ticker) = engine().unwrap();
    let loaded = load(&engine, dir.path()).unwrap();
    let icon = dir.path().join(ASSETS_DIR).join("counter.png");
    assert_eq!(
        loaded.items,
        vec![ItemDef {
            id: "probe:cell".to_owned(),
            display_name: "Probe Cell".to_owned(),
            icon: icon.to_str().unwrap().to_owned(),
            max_stack: 1,
            listed: false,
        }]
    );
}

/// The probe's second block, a cube with the facing trait and one bool state.
#[test]
fn probe_registers_lamp_with_states() {
    let dir = probe_dir();
    let (engine, _ticker) = engine().unwrap();
    let loaded = load(&engine, dir.path()).unwrap();
    let lamp = &loaded.blocks[1];
    assert_eq!(lamp.id, "probe:lamp");
    assert_eq!(
        lamp.states,
        vec![StateDef {
            name: "probe:on".to_owned(),
            values: StateValues::Bool,
        }]
    );
    assert_eq!(lamp.placement, vec![PlacementState::FacingDirection]);
}

#[test]
fn foreign_namespace_is_refused() {
    let dir = probe_dir_with(|dir| {
        edit_manifest(dir, |manifest| {
            manifest.insert("id".to_owned(), "other".into());
        });
    });
    let error = refusal(dir.path());
    assert!(
        error.contains("probe:counter") && error.contains("namespace \"other:\""),
        "{error}"
    );
}

#[test]
fn hash_mismatch_is_refused() {
    let dir = probe_dir_with(|dir| {
        fs::write(dir.join(ASSETS_DIR).join("counter.png"), b"other bytes").unwrap();
    });
    let error = refusal(dir.path());
    let file = format!("{ASSETS_DIR}/counter.png");
    assert!(
        error.contains("hash mismatch") && error.contains(&file),
        "{error}"
    );
}

#[test]
fn unindexed_file_is_refused() {
    let dir = probe_dir_with(|dir| {
        fs::write(dir.join(ASSETS_DIR).join("unlisted.txt"), b"x").unwrap();
    });
    let error = refusal(dir.path());
    let unindexed = format!("unindexed file {ASSETS_DIR}/unlisted.txt");
    assert!(error.contains(&unindexed), "{error}");
}

#[test]
fn escaping_path_is_refused() {
    let escaping = [
        "../escape.txt",
        "assets/../../escape.txt",
        "/escape.txt",
        "C:/escape.txt",
        "..\\escape.txt",
    ];
    for key in escaping {
        let dir = probe_dir_with(|dir| {
            edit_index(dir, |index| {
                index.insert(key.to_owned(), "0".repeat(64).into());
            });
        });
        let error = refusal(dir.path());
        assert!(
            error.contains(&format!("invalid path \"{key}\"")),
            "{key}: {error}"
        );
    }
}

/// Neither the manifest nor the index is indexed: nothing could hash a file that holds its own
/// hash.
#[test]
fn index_names_neither_itself_nor_the_manifest() {
    for key in [MANIFEST_FILE, INDEX_FILE] {
        let dir = probe_dir_with(|dir| {
            edit_index(dir, |index| {
                index.insert(key.to_owned(), "0".repeat(64).into());
            });
        });
        let error = refusal(dir.path());
        assert!(
            error.contains(&format!("invalid path \"{key}\"")),
            "{key}: {error}"
        );
    }
}

/// The index lives in `files.toml`. A manifest that still holds a `[files]` table, as artifacts
/// built before the move do, is refused with where its entries go now.
#[test]
fn manifest_holding_the_index_is_refused() {
    let dir = probe_dir_with(|dir| {
        let index: toml::Table = fs::read_to_string(dir.join(INDEX_FILE))
            .unwrap()
            .parse()
            .unwrap();
        fs::remove_file(dir.join(INDEX_FILE)).unwrap();
        edit_manifest(dir, |manifest| {
            manifest.insert("files".to_owned(), index.into());
        });
    });
    let error = refusal(dir.path());
    assert!(
        error.contains(&format!("{MANIFEST_FILE} holds [files]")) && error.contains(INDEX_FILE),
        "{error}"
    );
}

#[test]
fn missing_index_is_refused() {
    let dir = probe_dir_with(|dir| fs::remove_file(dir.join(INDEX_FILE)).unwrap());
    let error = refusal(dir.path());
    assert!(error.contains(&format!("reading {INDEX_FILE}")), "{error}");
}

/// The limit is inclusive: an index padded to exactly `MAX_INDEX_BYTES` is read, and one byte
/// more is refused.
#[test]
fn oversized_index_is_refused() {
    let at_limit = probe_dir_with(|dir| pad_toml(&dir.join(INDEX_FILE), MAX_INDEX_BYTES));
    read_manifest(at_limit.path()).unwrap();

    let over = probe_dir_with(|dir| pad_toml(&dir.join(INDEX_FILE), MAX_INDEX_BYTES + 1));
    let error = refusal(over.path());
    let limit = format!("{INDEX_FILE} exceeds {MAX_INDEX_BYTES} bytes");
    assert!(error.contains(&limit), "{error}");
}

/// The limit is inclusive: an artifact of exactly `MAX_ARTIFACT_ENTRIES` files and directories,
/// all of them indexed, is read, and one more entry is refused as such rather than as an
/// unindexed file.
#[test]
fn artifact_entries_are_bounded() {
    let filled = |extra: usize| {
        probe_dir_with(|dir| {
            let fill = dir.join(ASSETS_DIR).join("fill");
            fs::create_dir(&fill).unwrap();
            for i in 0..MAX_ARTIFACT_ENTRIES - entries(dir) {
                fs::write(fill.join(format!("{i}.txt")), b"x").unwrap();
            }
            rehash(dir);
            for i in 0..extra {
                fs::write(fill.join(format!("extra{i}.txt")), b"x").unwrap();
            }
        })
    };
    let at_limit = filled(0);
    assert_eq!(entries(at_limit.path()), MAX_ARTIFACT_ENTRIES);
    read_manifest(at_limit.path()).unwrap();

    let over = filled(1);
    let error = refusal(over.path());
    let limit = format!("more than {MAX_ARTIFACT_ENTRIES} files and directories");
    assert!(error.contains(&limit), "{error}");
}

/// Only the current server API is hosted. An artifact for any other one is refused with both
/// versions named, before its component is read.
#[test]
fn other_apis_are_refused() {
    let current = current_api();
    for api in [
        "0.0", "0.1", "0.2", "0.3", "0.4", "0.5", "0.6", "0.8", "0.9", "0.10", "0.11", "99.0",
    ] {
        let dir = probe_dir_with(|dir| {
            edit_manifest(dir, |manifest| {
                manifest.insert("api".to_owned(), api.into());
            });
            fs::remove_file(dir.join(SERVER_WASM)).unwrap();
        });
        let error = refusal(dir.path());
        let expected =
            format!("unsupported api \"{api}\"; this runtime implements only \"{current}\"");
        assert!(error.contains(&expected), "{error}");
    }
}

/// The probe's manifest declares a client part, which the runtime ignores whatever it holds; an
/// unknown key outside it is still refused.
#[test]
fn only_the_client_table_is_ignored() {
    let anything = probe_dir_with(|dir| {
        edit_manifest(dir, |manifest| {
            let client = manifest[CLIENT_TABLE].as_table_mut().unwrap();
            client.insert("anything".to_owned(), 1.into());
        });
    });
    read_manifest(anything.path()).unwrap();

    let unknown = probe_dir_with(|dir| {
        edit_manifest(dir, |manifest| {
            manifest.insert("clients".to_owned(), toml::Table::new().into());
        });
    });
    let error = refusal(unknown.path());
    assert!(error.contains("clients"), "{error}");
}

/// The limit is inclusive: a manifest padded to exactly `MAX_MANIFEST_BYTES` is read, and one
/// byte more is refused.
#[test]
fn oversized_manifest_is_refused() {
    let at_limit = probe_dir_with(|dir| pad_toml(&dir.join(MANIFEST_FILE), MAX_MANIFEST_BYTES));
    read_manifest(at_limit.path()).unwrap();

    let over = probe_dir_with(|dir| pad_toml(&dir.join(MANIFEST_FILE), MAX_MANIFEST_BYTES + 1));
    let error = refusal(over.path());
    let limit = format!("{MANIFEST_FILE} exceeds {MAX_MANIFEST_BYTES} bytes");
    assert!(error.contains(&limit), "{error}");
}

/// A version has 1 to `MAX_VERSION_BYTES` bytes, counted as bytes rather than characters, and
/// no control characters.
#[test]
fn version_is_bounded() {
    let with_version = |version: &str| {
        probe_dir_with(|dir| {
            edit_manifest(dir, |manifest| {
                manifest.insert("version".to_owned(), version.into());
            });
        })
    };
    let valid = [
        "1".to_owned(),
        "9".repeat(MAX_VERSION_BYTES),
        "é".repeat(MAX_VERSION_BYTES / 2),
    ];
    for version in valid {
        let dir = with_version(&version);
        if let Err(error) = read_manifest(dir.path()) {
            panic!("{version:?} is refused: {error:#}");
        }
    }
    let invalid = [
        String::new(),
        "9".repeat(MAX_VERSION_BYTES + 1),
        "é".repeat(MAX_VERSION_BYTES / 2 + 1),
        "1.0\n".to_owned(),
        "1.0\u{7f}".to_owned(),
    ];
    for version in invalid {
        let dir = with_version(&version);
        let error = refusal(dir.path());
        assert!(error.contains("invalid version"), "{version:?}: {error}");
    }
}

/// Loads a probe artifact whose `server.wasm` is `module` and checks that it is refused as not
/// being a server component.
fn assert_role_refused(module: Vec<u8>) {
    let dir = with_server_wasm(module);
    let error = refusal(dir.path());
    assert!(
        error.contains("is not a") && error.contains("server component"),
        "{error}"
    );
}

#[test]
fn core_module_without_world_is_refused() {
    assert_role_refused(wat::parse_str("(module)").unwrap());
}

#[test]
fn client_component_is_refused() {
    assert_role_refused(hello_wasm().to_vec());
}

#[test]
fn wasi_import_is_refused() {
    let wasi = r#"(module (import "wasi_snapshot_preview1" "fd_write"
        (func (param i32 i32 i32 i32) (result i32))))"#;
    assert_role_refused(wat::parse_str(wasi).unwrap());
}

/// The limit is inclusive: the probe padded to exactly `MAX_COMPONENT_BYTES` loads, and one
/// byte more is refused.
#[test]
fn oversized_component_is_refused() {
    let at_limit = with_server_wasm(padded_probe(MAX_COMPONENT_BYTES));
    let (engine, _ticker) = engine().unwrap();
    load(&engine, at_limit.path()).unwrap();

    let over = with_server_wasm(padded_probe(MAX_COMPONENT_BYTES + 1));
    let error = refusal(over.path());
    let limit = format!("{SERVER_WASM} exceeds {MAX_COMPONENT_BYTES} bytes");
    assert!(error.contains(&limit), "{error}");
}

/// Declaring the current `api` does not admit a component built against an older world.
#[test]
fn component_of_an_older_world_is_refused() {
    let error = refusal(older_component_dir().path());
    assert!(
        error.contains("server component") && error.contains("world-access@0.11.0"),
        "{error}"
    );
}
