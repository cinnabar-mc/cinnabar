use std::{fs, path::Path};

use launcher::local_worlds::packs::PackKind;
use serde_json::{Value, json};

use super::*;
use crate::local_worlds::{
    store::Store,
    test_support::{build_zip, scratch},
};

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const C: &str = "33333333-3333-4333-8333-333333333333";
const D: &str = "44444444-4444-4444-8444-444444444444";

fn manifest(id: &str, version: [u32; 3], module: &str, name: &str) -> String {
    json!({
        "format_version": 2,
        "header": { "name": name, "description": "d", "uuid": id, "version": version },
        "modules": [{ "type": module, "uuid": B, "version": [1, 0, 0] }],
    })
    .to_string()
}

/// [`manifest`] that also depends on the packs `needs`.
fn dependent(id: &str, module: &str, needs: &[&str]) -> String {
    let mut manifest: Value =
        serde_json::from_str(&manifest(id, [1, 0, 0], module, "Dependent")).unwrap();
    manifest["dependencies"] = needs
        .iter()
        .map(|id| json!({ "uuid": id, "version": [1, 0, 0] }))
        .collect();
    manifest.to_string()
}

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
}

impl Fixture {
    fn new() -> Self {
        let dir = scratch();
        let store = Store::open(dir.path().join("worlds")).expect("store");
        Self { dir, store }
    }

    fn level(&self) -> std::path::PathBuf {
        let level = self.dir.path().join("level");
        fs::create_dir_all(&level).unwrap();
        level
    }

    /// Adds the archive made of `files` to the level folder's list of `kind`.
    fn add(&self, kind: PackKind, files: &[(&str, &[u8])]) -> Result<(), WorldError> {
        let source = self.dir.path().join("pick.mcpack");
        fs::write(&source, build_zip(files)).unwrap();
        let staging = self.store.staging().expect("staging");
        add(&self.level(), kind, &source, &staging, &|| false)
    }

    /// Adds an archive of one folder per manifest, named so that they are found in this order.
    fn add_folders(&self, kind: PackKind, manifests: &[&str]) -> Result<(), WorldError> {
        let paths: Vec<_> = (0..manifests.len())
            .map(|n| format!("{n}/manifest.json"))
            .collect();
        let files: Vec<(&str, &[u8])> = paths
            .iter()
            .zip(manifests)
            .map(|(path, manifest)| (path.as_str(), manifest.as_bytes()))
            .collect();
        self.add(kind, &files)
    }

    fn preview(&self, kind: PackKind, files: &[(&str, &[u8])]) -> Result<WorldPack, WorldError> {
        let source = self.dir.path().join("preview.mcpack");
        fs::write(&source, build_zip(files)).unwrap();
        let staging = self.store.staging().expect("staging");
        preview(kind, &source, &staging, &|| false)
    }

    fn ids(&self, kind: PackKind) -> Vec<String> {
        list(&self.level(), kind)
            .unwrap()
            .into_iter()
            .map(|pack| pack.id)
            .collect()
    }
}

fn entries(level: &Path, file: &str) -> Vec<Value> {
    serde_json::from_slice(&fs::read(level.join(file)).unwrap()).unwrap()
}

#[test]
fn a_resource_pack_installs_into_the_world_and_leads_its_list() {
    let fixture = Fixture::new();
    let first = manifest(A, [1, 0, 2], "resources", "First");
    fixture
        .add(PackKind::Resource, &[("manifest.json", first.as_bytes())])
        .unwrap();
    let second = manifest(B, [0, 1, 0], "resources", "Second");
    fixture
        .add(
            PackKind::Resource,
            &[("Wrapped/manifest.json", second.as_bytes())],
        )
        .unwrap();

    let level = fixture.level();
    assert!(
        level
            .join("resource_packs")
            .join(A)
            .join("manifest.json")
            .is_file()
    );
    assert!(
        level
            .join("resource_packs")
            .join(B)
            .join("manifest.json")
            .is_file()
    );
    assert_eq!(
        entries(&level, "world_resource_packs.json"),
        vec![
            json!({ "pack_id": B, "version": [0, 1, 0] }),
            json!({ "pack_id": A, "version": [1, 0, 2] }),
        ]
    );
    let listed = list(&level, PackKind::Resource).unwrap();
    assert_eq!(listed[0].name, "Second");
    assert_eq!(listed[1].version_text(), "1.0.2");
    assert!(listed.iter().all(|pack| !pack.external));
    assert!(fixture.ids(PackKind::Behaviour).is_empty());
}

#[test]
fn a_bundle_adds_only_the_requested_kind_and_names_the_other_tab() {
    let fixture = Fixture::new();
    let resources = manifest(A, [1, 0, 0], "resources", "Art");
    let behaviour = manifest(B, [1, 0, 0], "data", "Rules");
    let bundle: &[(&str, &[u8])] = &[
        ("art/manifest.json", resources.as_bytes()),
        ("rules/manifest.json", behaviour.as_bytes()),
    ];
    fixture.add(PackKind::Behaviour, bundle).unwrap();
    assert_eq!(fixture.ids(PackKind::Behaviour), [B]);
    assert!(fixture.ids(PackKind::Resource).is_empty());
    assert!(!fixture.level().join("resource_packs").exists());

    let only_resources: &[(&str, &[u8])] = &[("manifest.json", resources.as_bytes())];
    let Err(WorldError::Rejected(message)) = fixture.add(PackKind::Behaviour, only_resources)
    else {
        panic!("a resource pack is not a behaviour pack");
    };
    assert!(message.contains("resource pack"), "{message}");
    assert_eq!(fixture.ids(PackKind::Behaviour), [B]);
}

#[test]
fn adding_a_newer_version_replaces_the_old_copy() {
    let fixture = Fixture::new();
    for version in [[1, 0, 0], [2, 0, 0]] {
        let text = manifest(A, version, "data", "Rules");
        fixture
            .add(PackKind::Behaviour, &[("manifest.json", text.as_bytes())])
            .unwrap();
    }
    let level = fixture.level();
    assert_eq!(
        entries(&level, "world_behavior_packs.json"),
        vec![json!({ "pack_id": A, "version": [2, 0, 0] })]
    );
    let held = fs::read_dir(level.join("behavior_packs")).unwrap().count();
    assert_eq!(held, 1);
    assert_eq!(
        list(&level, PackKind::Behaviour).unwrap()[0].version,
        [2, 0, 0]
    );
}

#[test]
fn moving_and_removing_keep_every_other_entry_intact() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let a = manifest(A, [1, 0, 0], "resources", "A");
    fixture
        .add(PackKind::Resource, &[("manifest.json", a.as_bytes())])
        .unwrap();
    // A hand-written entry the launcher does not own keeps its extra fields.
    let mut written = entries(&level, "world_resource_packs.json");
    written.push(json!({ "pack_id": B, "version": [3, 0, 0], "subpack": "high" }));
    fs::write(
        level.join("world_resource_packs.json"),
        serde_json::to_vec(&written).unwrap(),
    )
    .unwrap();

    move_to(&level, PackKind::Resource, A, 1).unwrap();
    assert_eq!(fixture.ids(PackKind::Resource), [B, A]);
    move_to(&level, PackKind::Resource, A, 99).unwrap();
    assert_eq!(fixture.ids(PackKind::Resource), [B, A]);
    move_to(&level, PackKind::Resource, A, 0).unwrap();
    assert_eq!(fixture.ids(PackKind::Resource), [A, B]);
    assert!(matches!(
        move_to(&level, PackKind::Resource, "missing", 0),
        Err(WorldError::NotFound)
    ));

    remove(&level, PackKind::Resource, A).unwrap();
    assert!(!level.join("resource_packs").join(A).exists());
    assert_eq!(
        entries(&level, "world_resource_packs.json"),
        vec![json!({ "pack_id": B, "version": [3, 0, 0], "subpack": "high" })]
    );
    let left = list(&level, PackKind::Resource).unwrap();
    assert!(
        left[0].external,
        "a pack without a copy is listed as external"
    );
    assert_eq!(left[0].name, B);
}

#[test]
fn a_refused_file_changes_nothing() {
    let fixture = Fixture::new();
    let level = fixture.level();
    fs::write(level.join("world_behavior_packs.json"), b"not json").unwrap();
    let text = manifest(A, [1, 0, 0], "data", "Rules");
    let good: &[(&str, &[u8])] = &[("manifest.json", text.as_bytes())];
    assert!(matches!(
        fixture.add(PackKind::Behaviour, good),
        Err(WorldError::Rejected(_))
    ));
    assert_eq!(
        fs::read(level.join("world_behavior_packs.json")).unwrap(),
        b"not json"
    );
    assert!(!level.join("behavior_packs").join(A).exists());

    fs::remove_file(level.join("world_behavior_packs.json")).unwrap();
    let readme: &[(&str, &[u8])] = &[("readme.txt", b"hello")];
    let broken: &[(&str, &[u8])] = &[("manifest.json", b"{")];
    let escaping: &[(&str, &[u8])] = &[("../manifest.json", text.as_bytes())];
    for files in [readme, broken, escaping] {
        assert!(
            matches!(
                fixture.add(PackKind::Behaviour, files),
                Err(WorldError::Rejected(_))
            ),
            "{files:?}"
        );
    }
    assert!(fixture.ids(PackKind::Behaviour).is_empty());

    let source = fixture.dir.path().join("pick.txt");
    fs::write(&source, build_zip(good)).unwrap();
    let staging = fixture.store.staging().unwrap();
    assert!(matches!(
        add(&level, PackKind::Behaviour, &source, &staging, &|| false),
        Err(WorldError::Rejected(_))
    ));
}

/// A Bedrock game folder holding `manifest` as the development pack `name` of `folder`.
fn game_pack(root: &Path, folder: &str, name: &str, manifest: &str) {
    let dir = root.join(folder).join(name);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("manifest.json"), manifest).unwrap();
    fs::write(dir.join("scripts/main.js"), name).unwrap();
}

#[test]
fn a_listed_pack_is_found_in_the_game_folders_and_copied_into_the_world() {
    let fixture = Fixture::new();
    let level = fixture.level();
    // The world lists the pack at an older version, plus another entry that must stay as it is.
    fs::write(
        level.join("world_behavior_packs.json"),
        json!([
            { "pack_id": B, "version": [3, 0, 0], "subpack": "high" },
            { "pack_id": A, "version": [1, 0, 2] },
        ])
        .to_string(),
    )
    .unwrap();
    let game = fixture.dir.path().join("game");
    let older = manifest(A, [1, 0, 1], "script", "Older");
    let newest = manifest(A, [1, 0, 3], "script", "Newest");
    game_pack(&game, "behavior_packs", "Older", &older);
    game_pack(&game, "development_behavior_packs", "Newest", &newest);
    assert!(list(&level, PackKind::Behaviour).unwrap()[1].external);

    let staging = fixture.store.staging().unwrap();
    find(
        &level,
        PackKind::Behaviour,
        A,
        std::slice::from_ref(&game),
        &staging,
    )
    .unwrap();

    assert_eq!(
        entries(&level, "world_behavior_packs.json"),
        vec![
            json!({ "pack_id": B, "version": [3, 0, 0], "subpack": "high" }),
            json!({ "pack_id": A, "version": [1, 0, 3] }),
        ],
        "the entry keeps its place and follows the copy's version"
    );
    assert_eq!(
        fs::read_to_string(level.join("behavior_packs").join(A).join("scripts/main.js")).unwrap(),
        "Newest",
        "with no exact version the newest copy wins"
    );
    let listed = list(&level, PackKind::Behaviour).unwrap();
    assert_eq!(
        (listed[1].name.as_str(), listed[1].external),
        ("Newest", false)
    );
    assert!(listed[0].external, "other entries are left alone");
}

#[test]
fn the_copy_matching_the_listed_version_wins_and_a_missing_one_changes_nothing() {
    let fixture = Fixture::new();
    let level = fixture.level();
    fs::write(
        level.join("world_resource_packs.json"),
        json!([{ "pack_id": A, "version": [1, 0, 1] }]).to_string(),
    )
    .unwrap();
    let game = fixture.dir.path().join("game");
    game_pack(
        &game,
        "resource_packs",
        "Exact",
        &manifest(A, [1, 0, 1], "resources", "Exact"),
    );
    game_pack(
        &game,
        "resource_packs",
        "Newer",
        &manifest(A, [2, 0, 0], "resources", "Newer"),
    );
    let staging = fixture.store.staging().unwrap();
    find(&level, PackKind::Resource, A, &[game], &staging).unwrap();
    assert_eq!(list(&level, PackKind::Resource).unwrap()[0].name, "Exact");

    // A listed pack no game folder holds is refused and the world is left as it was.
    let lists = json!([{ "pack_id": B, "version": [9, 9, 9] }]).to_string();
    fs::write(level.join("world_resource_packs.json"), &lists).unwrap();
    let Err(WorldError::Rejected(message)) = find(
        &level,
        PackKind::Resource,
        B,
        &[fixture.dir.path().join("none")],
        &staging,
    ) else {
        panic!("no folder holds the pack");
    };
    assert!(message.contains("Minecraft"), "{message}");
    assert_eq!(
        fs::read_to_string(level.join("world_resource_packs.json")).unwrap(),
        lists
    );
    assert!(!level.join("resource_packs").join(B).exists());
    // An entry the world does not list is not looked for.
    assert!(matches!(
        find(&level, PackKind::Resource, A, &[], &staging),
        Err(WorldError::NotFound)
    ));
}

#[test]
fn replacing_a_pack_keeps_the_other_fields_of_its_entry() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let list = json!([{ "pack_id": A, "version": [1, 0, 0], "subpack": "high" }]);
    fs::write(level.join("world_resource_packs.json"), list.to_string()).unwrap();
    let newer = manifest(A, [1, 0, 1], "resources", "Newer");
    fixture
        .add(PackKind::Resource, &[("manifest.json", newer.as_bytes())])
        .unwrap();
    assert_eq!(
        entries(&level, "world_resource_packs.json"),
        vec![json!({ "pack_id": A, "version": [1, 0, 1], "subpack": "high" })]
    );
}

#[test]
fn a_list_too_long_to_read_back_is_never_written() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let path = level.join("world_resource_packs.json");
    let original = json!([{ "pack_id": A, "version": [1, 0, 0] }]).to_string();
    fs::write(&path, &original).unwrap();
    let bloated = [json!({ "pack_id": "x".repeat(MAX_MANIFEST_BYTES) })];
    assert!(matches!(
        write_entries(&level, PackKind::Resource, &bloated),
        Err(WorldError::Rejected(_))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(read_entries(&level, PackKind::Resource).is_ok());
}

#[test]
fn a_removal_that_cannot_delete_the_pack_leaves_it_listed_and_retryable() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let first = manifest(A, [1, 0, 0], "resources", "First");
    fixture
        .add(PackKind::Resource, &[("manifest.json", first.as_bytes())])
        .unwrap();
    let denied = |_: &Path| Err(failed("access denied".to_owned()));
    assert!(remove_with(&level, PackKind::Resource, A, &denied).is_err());
    assert_eq!(fixture.ids(PackKind::Resource), [A]);
    assert!(level.join("resource_packs").join(A).is_dir());

    remove(&level, PackKind::Resource, A).unwrap();
    assert!(fixture.ids(PackKind::Resource).is_empty());
    assert!(!level.join("resource_packs").join(A).exists());
}

/// One pack of a bundle that cannot be installed takes back the ones installed before it.
#[test]
fn a_bundle_that_fails_midway_leaves_the_world_as_it_was() {
    let fixture = Fixture::new();
    let level = fixture.level();
    // A folder that is not empty and not a pack where the second pack must go makes only that
    // install fail, on every platform.
    let in_the_way = level.join("resource_packs").join(B).join("in the way");
    fs::create_dir_all(&in_the_way).unwrap();
    let (first, second) = (
        manifest(A, [1, 0, 0], "resources", "First"),
        manifest(B, [1, 0, 0], "resources", "Second"),
    );
    assert!(
        fixture
            .add_folders(PackKind::Resource, &[&first, &second])
            .is_err()
    );
    assert!(installed(&level, PackKind::Resource).unwrap().is_empty());
    assert!(!level.join("world_resource_packs.json").exists());
    assert!(in_the_way.is_dir());
}

/// The old copy is the world's only one, so it goes only once the new one is in place.
#[test]
fn a_replacement_that_cannot_land_keeps_the_old_copy() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let old = manifest(A, [1, 0, 0], "resources", "Old");
    game_pack(&level, "resource_packs", "Friendly", &old);
    let list_file = level.join("world_resource_packs.json");
    let listed = json!([{ "pack_id": A, "version": [1, 0, 0] }]).to_string();
    fs::write(&list_file, &listed).unwrap();
    let folder = level.join("resource_packs");
    fs::create_dir_all(folder.join(A).join("in the way")).unwrap();

    let newer = manifest(A, [2, 0, 0], "resources", "Newer");
    assert!(fixture.add_folders(PackKind::Resource, &[&newer]).is_err());
    assert_eq!(
        fs::read_to_string(folder.join("Friendly/scripts/main.js")).unwrap(),
        "Friendly"
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    assert!(folder.join(A).join("in the way").is_dir());
    assert_eq!(fs::read_to_string(&list_file).unwrap(), listed);
}

#[test]
fn a_list_that_cannot_be_saved_puts_folders_and_the_other_list_back() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let old = manifest(B, [1, 0, 0], "resources", "Old");
    fixture.add_folders(PackKind::Resource, &[&old]).unwrap();
    // The chosen kind's list is saved last, through this file.
    fs::create_dir(level.join("world_behavior_packs.json.cinnabar")).unwrap();

    let rules = dependent(A, "data", &[B]);
    let newer = manifest(B, [2, 0, 0], "resources", "Newer");
    assert!(
        fixture
            .add_folders(PackKind::Behaviour, &[&rules, &newer])
            .is_err()
    );
    let resources = list(&level, PackKind::Resource).unwrap();
    assert_eq!(resources.len(), 1);
    assert_eq!(
        (resources[0].name.as_str(), resources[0].version),
        ("Old", [1, 0, 0])
    );
    let folder = level.join("resource_packs");
    assert_eq!(pack_dirs(&folder).unwrap(), [folder.join(B)]);
    assert!(installed(&level, PackKind::Behaviour).unwrap().is_empty());
    assert!(!level.join("world_behavior_packs.json").exists());
}

/// The launcher can die after moving the old copy aside and before the new one lands.
#[test]
fn a_copy_left_aside_still_counts_and_goes_with_the_next_change() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let old = manifest(A, [1, 0, 0], "resources", "Old");
    fixture.add_folders(PackKind::Resource, &[&old]).unwrap();
    let folder = level.join("resource_packs");
    fs::rename(folder.join(A), folder.join(format!("{A}.old0"))).unwrap();
    assert!(!list(&level, PackKind::Resource).unwrap()[0].external);

    let newer = manifest(A, [2, 0, 0], "resources", "Newer");
    fixture.add_folders(PackKind::Resource, &[&newer]).unwrap();
    assert_eq!(pack_dirs(&folder).unwrap(), [folder.join(A)]);
    assert_eq!(
        list(&level, PackKind::Resource).unwrap()[0].version,
        [2, 0, 0]
    );
}

#[test]
fn a_pack_the_list_has_no_room_for_is_not_installed() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let path = level.join("world_resource_packs.json");
    // Short enough to read, but not to save again with another entry.
    let subpack = "x".repeat(MAX_MANIFEST_BYTES - 160);
    let full = json!([{ "pack_id": A, "version": [1, 0, 0], "subpack": subpack }]).to_string();
    fs::write(&path, &full).unwrap();
    let pack = manifest(B, [1, 0, 0], "resources", "Pack");
    assert!(matches!(
        fixture.add_folders(PackKind::Resource, &[&pack]),
        Err(WorldError::Rejected(_))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), full);
    assert!(!level.join("resource_packs").exists());
}

#[test]
fn adding_a_pack_a_hand_edited_list_repeats_leaves_one_entry() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let listed = json!([
        { "pack_id": B, "version": [1, 0, 0] },
        { "pack_id": A, "version": [1, 0, 0], "subpack": "high" },
        { "pack_id": A, "version": [1, 0, 1] },
    ]);
    fs::write(level.join("world_resource_packs.json"), listed.to_string()).unwrap();
    let newer = manifest(A, [2, 0, 0], "resources", "Newer");
    fixture.add_folders(PackKind::Resource, &[&newer]).unwrap();
    assert_eq!(
        entries(&level, "world_resource_packs.json"),
        vec![
            json!({ "pack_id": A, "version": [2, 0, 0], "subpack": "high" }),
            json!({ "pack_id": B, "version": [1, 0, 0] }),
        ]
    );
}

#[test]
fn an_unreadable_pack_folder_is_an_error_and_not_an_empty_inventory() {
    let fixture = Fixture::new();
    let level = fixture.level();
    let list_file = json!([{ "pack_id": A, "version": [1, 0, 0] }]);
    fs::write(
        level.join("world_resource_packs.json"),
        list_file.to_string(),
    )
    .unwrap();
    fs::write(level.join("resource_packs"), b"a file, not a folder").unwrap();
    assert!(list(&level, PackKind::Resource).is_err());
    assert!(remove(&level, PackKind::Resource, A).is_err());
    assert_eq!(entries(&level, "world_resource_packs.json").len(), 1);
}

#[test]
fn a_bundle_over_the_pack_limit_is_refused_whole() {
    let fixture = Fixture::new();
    let files: Vec<(String, String)> = (0..=MAX_PACKS)
        .map(|n| {
            let id = format!("{n:08x}-1111-4111-8111-111111111111");
            (
                format!("P{n}/manifest.json"),
                manifest(&id, [1, 0, 0], "resources", "Pack"),
            )
        })
        .collect();
    let archive: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, manifest)| (path.as_str(), manifest.as_bytes()))
        .collect();
    assert!(matches!(
        fixture.add(PackKind::Resource, &archive),
        Err(WorldError::Rejected(_))
    ));
    assert!(fixture.ids(PackKind::Resource).is_empty());
}

/// An add-on as published: each pack two folders deep, the packs naming each other, and an optional
/// interface pack that must win over the resources it changes.
#[test]
fn an_add_on_installs_its_linked_packs_from_nested_folders() {
    const EXTRA: &str = "33333333-3333-4333-8333-333333333333";
    let behaviour = dependent(A, "data", &[B]);
    let resources = dependent(B, "resources", &[A]);
    let interface = manifest(EXTRA, [1, 0, 0], "resources", "Interface");
    let add_on: &[(&str, &[u8])] = &[
        (
            "Armament-BP/Armament-BP-v3/manifest.json",
            behaviour.as_bytes(),
        ),
        (
            "Armament-GUI/Armament-GUI-v1/manifest.json",
            interface.as_bytes(),
        ),
        (
            "Armament-RP/Armament-RP-v3/manifest.json",
            resources.as_bytes(),
        ),
    ];

    let from_behaviour = Fixture::new();
    from_behaviour.add(PackKind::Behaviour, add_on).unwrap();
    assert_eq!(from_behaviour.ids(PackKind::Behaviour), [A]);
    assert_eq!(from_behaviour.ids(PackKind::Resource), [B]);

    let from_resources = Fixture::new();
    from_resources.add(PackKind::Resource, add_on).unwrap();
    assert_eq!(from_resources.ids(PackKind::Resource), [EXTRA, B]);
    assert_eq!(from_resources.ids(PackKind::Behaviour), [A]);

    let preview = from_resources.preview(PackKind::Resource, add_on).unwrap();
    assert_eq!(
        preview.description,
        "This file holds 2 resource packs and 1 behaviour pack"
    );
}

#[test]
fn an_mcaddon_of_mcpacks_installs_each_linked_pack() {
    let behaviour = build_zip(&[("manifest.json", dependent(A, "data", &[B]).as_bytes())]);
    let resources = manifest(B, [1, 0, 0], "resources", "Art");
    let resources = build_zip(&[("Art/manifest.json", resources.as_bytes())]);
    let fixture = Fixture::new();
    fixture
        .add(
            PackKind::Behaviour,
            &[("rules.mcpack", &behaviour), ("art.MCPACK", &resources)],
        )
        .unwrap();
    assert_eq!(fixture.ids(PackKind::Behaviour), [A]);
    assert_eq!(fixture.ids(PackKind::Resource), [B]);
}

/// Finder adds a `__MACOSX` folder whose `._` files are named like the real ones and are not
/// archives.
#[test]
fn a_finder_zipped_add_on_installs_despite_its_metadata() {
    const METADATA: &[u8] = b"\0\x05\x16\x07";
    let art = manifest(A, [1, 0, 0], "resources", "Art");
    let art = build_zip(&[
        ("__MACOSX/._manifest.json", METADATA),
        ("manifest.json", art.as_bytes()),
    ]);
    let fixture = Fixture::new();
    fixture
        .add(
            PackKind::Resource,
            &[
                ("Add-on/art.mcpack", &art),
                ("__MACOSX/._foo.mcpack", METADATA),
                ("__MACOSX/Add-on/._art.mcpack", METADATA),
            ],
        )
        .unwrap();
    assert_eq!(fixture.ids(PackKind::Resource), [A]);
}

/// A linked pack was not the user's pick: their order stays, and so does a newer copy.
#[test]
fn a_linked_pack_already_listed_keeps_its_place_and_is_never_downgraded() {
    for (held, kept) in [([1, 0, 0], [1, 5, 0]), ([2, 0, 0], [2, 0, 0])] {
        let fixture = Fixture::new();
        for (id, version) in [(B, held), (C, [1, 0, 0])] {
            let pack = manifest(id, version, "resources", "Held");
            fixture.add_folders(PackKind::Resource, &[&pack]).unwrap();
        }
        let rules = dependent(A, "data", &[B]);
        let art = manifest(B, [1, 5, 0], "resources", "Linked");
        fixture
            .add_folders(PackKind::Behaviour, &[&rules, &art])
            .unwrap();
        assert_eq!(fixture.ids(PackKind::Behaviour), [A]);
        let resources = list(&fixture.level(), PackKind::Resource).unwrap();
        let found: Vec<_> = resources
            .iter()
            .map(|pack| (pack.id.as_str(), pack.version, pack.external))
            .collect();
        assert_eq!(found, [(C, [1, 0, 0], false), (B, kept, false)]);
    }
}

/// An update can bring a pack the listed one did not need before.
#[test]
fn a_new_dependency_of_a_listed_linked_pack_goes_below_it() {
    let fixture = Fixture::new();
    for id in [C, A] {
        let pack = manifest(id, [1, 0, 0], "resources", "Held");
        fixture.add_folders(PackKind::Resource, &[&pack]).unwrap();
    }
    let rules = dependent(D, "data", &[A]);
    let addon = dependent(A, "resources", &[B]);
    let core = manifest(B, [1, 0, 0], "resources", "Core");
    fixture
        .add_folders(PackKind::Behaviour, &[&rules, &addon, &core])
        .unwrap();
    assert_eq!(fixture.ids(PackKind::Resource), [A, B, C]);
}

#[test]
fn each_pack_lists_above_the_packs_it_depends_on() {
    use PackKind::{Behaviour, Resource};
    let chain = [
        dependent(A, "resources", &[B]),
        dependent(B, "resources", &[C]),
        dependent(C, "resources", &[]),
    ];
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0], [2, 0, 1]] {
        let fixture = Fixture::new();
        fixture
            .add_folders(Resource, &order.map(|at| chain[at].as_str()))
            .unwrap();
        assert_eq!(fixture.ids(Resource), [A, B, C], "{order:?}");
    }

    // A behaviour pack needs both resource packs, one of which needs the other. The packs of an
    // add-on often name the behaviour pack in return, which says nothing about their own order.
    let core_needs: [&[&str]; 2] = [&[], &[D]];
    for needs in core_needs {
        let diamond = [
            dependent(A, "resources", &[B, D]),
            dependent(B, "resources", needs),
            dependent(D, "data", &[A, B]),
        ];
        for order in [[0, 1, 2], [2, 1, 0]] {
            for kind in [Resource, Behaviour] {
                let fixture = Fixture::new();
                fixture
                    .add_folders(kind, &order.map(|at| diamond[at].as_str()))
                    .unwrap();
                assert_eq!(
                    fixture.ids(Resource),
                    [A, B],
                    "{needs:?} {order:?} {kind:?}"
                );
                assert_eq!(fixture.ids(Behaviour), [D]);
            }
        }
    }
}

/// Packs that need each other keep the file's order, the last on top, below any pack that needs
/// them.
#[test]
fn packs_that_depend_on_each_other_list_in_a_fixed_order() {
    let ring = [
        dependent(C, "resources", &[A]),
        dependent(A, "resources", &[B]),
        dependent(B, "resources", &[A]),
    ];
    let fixture = Fixture::new();
    fixture
        .add_folders(PackKind::Resource, &ring.each_ref().map(String::as_str))
        .unwrap();
    assert_eq!(fixture.ids(PackKind::Resource), [C, B, A]);
}
