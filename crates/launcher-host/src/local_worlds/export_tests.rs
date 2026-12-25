use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use bridge::{Backend, GameMode};
use launcher::local_worlds::{
    options::{OptionChanges, WorldOption},
    world::{Difficulty, NewWorld, World, WorldUpdate},
};
use zip::ZipArchive;

use super::{
    export::export,
    import::{WORLD_LIMITS, import},
    level_dat,
    store::{LEVEL_DIR, META_FILE, Store, THUMBNAIL_FILE},
    test_support::{created_level_dat, padded_level_dat, scratch},
    world::WorldError,
};

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    exports: PathBuf,
}

fn fixture() -> Fixture {
    let dir = scratch();
    let worlds = dir.path().join("worlds");
    let exports = dir.path().join("exports");
    fs::create_dir_all(&exports).expect("exports");
    Fixture {
        store: Store::open(worlds).expect("store"),
        exports,
        _dir: dir,
    }
}

impl Fixture {
    /// A saved world a server has run once, holding `files` beside its level data.
    fn played_world(&self, name: &str, files: &[(&str, &[u8])]) -> World {
        let world = self
            .store
            .create(&NewWorld {
                name: name.to_owned(),
                ..NewWorld::default()
            })
            .expect("create");
        self.store
            .touch(&world.id, &OptionChanges::default())
            .expect("played");
        let level = level_dat::exported(&world, &created_level_dat(), true).expect("level data");
        self.populate_world(&world.id, &[("level.dat", &level)]);
        self.populate_world(&world.id, files);
        world
    }

    /// Marks `id` as a world saved by an earlier release; none can be created with this backend.
    fn make_legacy(&self, id: &str) {
        let metadata = self.store.dir(id).expect("world dir").join(META_FILE);
        let mut record: serde_json::Value =
            serde_json::from_slice(&fs::read(&metadata).expect("metadata")).expect("record");
        record["backend"] = "dragonfly".into();
        fs::write(&metadata, record.to_string()).expect("legacy metadata");
    }

    /// Everything in the export folder, so a leftover partial archive shows.
    fn exported_names(&self) -> Vec<String> {
        fs::read_dir(&self.exports)
            .expect("exports")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect()
    }

    fn populate_world(&self, id: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let dir = self.store.dir(id).expect("world dir");
        let level = dir.join(LEVEL_DIR);
        fs::create_dir_all(&level).expect("level dir");
        for (rel_path, content) in files {
            let full_path = level.join(rel_path);
            if let Some(parent) = full_path.parent() {
                fs::create_dir_all(parent).expect("parent dir");
            }
            fs::write(full_path, content).expect("write file");
        }
        dir
    }

    fn read_zip_entries(&self, zip_path: &Path) -> Vec<(String, Vec<u8>)> {
        let file = File::open(zip_path).expect("open zip");
        let mut archive = ZipArchive::new(file).expect("read zip");
        let mut entries = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).expect("zip entry");
            let name = entry.name().to_owned();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).expect("read data");
            entries.push((name, data));
        }
        entries
    }
}

#[test]
fn test_export_bds_world() {
    let fix = fixture();
    let world = fix
        .store
        .create(&NewWorld {
            name: "BDS Survival".to_owned(),
            backend: Some(Backend::Bds),
            ..NewWorld::default()
        })
        .expect("create");

    fix.populate_world(
        &world.id,
        &[
            ("level.dat", &created_level_dat()),
            ("levelname.txt", b"BDS Survival"),
            ("db/000001.ldb", b"chunk-data-1"),
            ("db/CURRENT", b"MANIFEST-000001\n"),
            ("LOCK", b""),
            ("world_behavior_packs.json", b"[]"),
            ("behavior_packs/a/manifest.json", b"{}"),
            ("behavior_packs/a/entities/world.json", b"{}"),
        ],
    );

    let dest = fix.exports.join("bds_world.mcworld");
    export(&fix.store, &world.id, &dest, &|| false).expect("export");

    assert!(dest.is_file(), "mcworld file must exist");
    let entries = fix.read_zip_entries(&dest);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

    assert!(names.contains(&"level.dat"));
    assert!(names.contains(&"levelname.txt"));
    assert!(names.contains(&"db/000001.ldb"));
    assert!(names.contains(&"db/CURRENT"));
    assert!(!names.contains(&"LOCK"), "LOCK file must be skipped");
    assert!(!names.contains(&"world.json"), "world.json must be skipped");
    assert!(names.contains(&"world_behavior_packs.json"));
    assert!(names.contains(&"behavior_packs/a/manifest.json"));
    assert!(
        names.contains(&"behavior_packs/a/entities/world.json"),
        "pack files keep names the world folder skips"
    );

    let level_name = entries.iter().find(|(n, _)| n == "levelname.txt").unwrap();
    assert_eq!(level_name.1, b"BDS Survival");
}

#[test]
fn test_export_dragonfly_world() {
    let fix = fixture();
    let world = fix
        .store
        .create(&NewWorld {
            name: "Dragonfly Flat".to_owned(),
            ..NewWorld::default()
        })
        .expect("create");

    let world_dir = fix.populate_world(
        &world.id,
        &[
            ("level.dat", &created_level_dat()),
            ("db/000002.ldb", b"chunk-data-2"),
        ],
    );

    fs::write(world_dir.join(THUMBNAIL_FILE), b"icon-jpeg-bytes").expect("thumbnail");
    fix.make_legacy(&world.id);
    fs::create_dir_all(world_dir.join("resources")).expect("resources");
    fs::write(world_dir.join("resources/pack.mcpack"), b"pack").expect("pack");

    let dest = fix.exports.join("dragonfly.mcworld");
    export(&fix.store, &world.id, &dest, &|| false).expect("export");

    let entries = fix.read_zip_entries(&dest);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

    assert!(names.contains(&"level.dat"));
    assert!(
        names.contains(&"levelname.txt"),
        "levelname.txt should be synthesized"
    );
    assert!(
        names.contains(&"world_icon.jpeg"),
        "thumbnail should be included at root"
    );
    assert!(names.contains(&"db/000002.ldb"));
    assert!(names.contains(&"resource_packs/pack.mcpack"));

    let level_name = entries.iter().find(|(n, _)| n == "levelname.txt").unwrap();
    assert_eq!(level_name.1, b"Dragonfly Flat");

    let icon = entries
        .iter()
        .find(|(n, _)| n == "world_icon.jpeg")
        .unwrap();
    assert_eq!(icon.1, b"icon-jpeg-bytes");
}

#[test]
fn test_export_ungenerated_world_fails() {
    let fix = fixture();
    let world = fix
        .store
        .create(&NewWorld {
            name: "Empty World".to_owned(),
            ..NewWorld::default()
        })
        .expect("create");

    let dest = fix.exports.join("empty.mcworld");
    let err = export(&fix.store, &world.id, &dest, &|| false).unwrap_err();
    assert!(matches!(err, WorldError::NoWorldData));
    assert!(!dest.exists());
}

/// Settings live in the world's metadata until its next start, so the files on disk are older.
#[test]
fn an_export_carries_the_saved_name_and_settings() {
    let fix = fixture();
    let world = fix.played_world("Old name", &[("levelname.txt", b"Old name")]);
    let live = fix.store.dir(&world.id).expect("dir").join(LEVEL_DIR);
    let before = fs::read(live.join("level.dat")).expect("level data");
    for (at, (game_mode, difficulty)) in [
        (GameMode::Survival, Difficulty::Peaceful),
        (GameMode::Creative, Difficulty::Easy),
        (GameMode::Adventure, Difficulty::Normal),
        (GameMode::Survival, Difficulty::Hard),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("New name {at}");
        let mut options = OptionChanges::default();
        options.insert(WorldOption::ShowCoordinates, 1);
        options.insert(WorldOption::KeepInventory, 1);
        let update = WorldUpdate {
            name: Some(name.clone()),
            game_mode: Some(game_mode),
            difficulty: Some(difficulty),
            options: Some(options),
        };
        fix.store.update(&world.id, &update).expect("update");
        let dest = fix.exports.join(format!("{at}.mcworld"));
        export(&fix.store, &world.id, &dest, &|| false).expect("export");

        let entries = fix.read_zip_entries(&dest);
        let named = |name: &str| {
            let mut found = entries.iter().filter(|(entry, _)| entry == name);
            let (_, bytes) = found.next().expect(name);
            assert!(found.next().is_none(), "{name} is written once");
            bytes
        };
        assert_eq!(named("levelname.txt"), name.as_bytes());
        let level = named("level.dat");
        let holds = |text: &str| {
            level
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        };
        assert!(holds(&name) && !holds("Old name"));

        let imported = import(&fix.store, &dest, Backend::Bds, &WORLD_LIMITS, &|| false)
            .expect("the export imports");
        assert_eq!(
            (imported.name, imported.game_mode, imported.difficulty),
            (name, game_mode, difficulty)
        );
        assert!(imported.options.enabled(WorldOption::ShowCoordinates));
        assert!(imported.options.enabled(WorldOption::KeepInventory));
    }
    assert_eq!(
        fs::read(live.join("level.dat")).expect("level data"),
        before,
        "the saved world is only read"
    );
}

/// Level data too large to parse is copied as it is, under the current name.
#[test]
fn an_oversized_level_dat_is_exported_unchanged() {
    let fix = fixture();
    let level = padded_level_dat(
        &created_level_dat(),
        level_dat::MAX_LEVEL_DAT_BYTES as usize,
    );
    let world = fix.played_world("Large", &[("level.dat", &level), ("levelname.txt", b"Old")]);
    let dest = fix.exports.join("large.mcworld");
    export(&fix.store, &world.id, &dest, &|| false).expect("export");
    let entries = fix.read_zip_entries(&dest);
    let named = |name: &str| &entries.iter().find(|(entry, _)| entry == name).unwrap().1;
    assert!(*named("level.dat") == level);
    assert_eq!(named("levelname.txt"), b"Large");
}

/// A cancel at any point keeps the file being replaced and leaves no partial archive.
#[test]
fn a_cancelled_export_keeps_the_file_it_would_replace() {
    let fix = fixture();
    let world = fix.played_world("Home", &[("db/000001.ldb", b"chunk")]);
    let dest = fix.exports.join("home.mcworld");
    let checks = AtomicUsize::new(0);
    export(&fix.store, &world.id, &dest, &|| {
        checks.fetch_add(1, Ordering::Relaxed);
        false
    })
    .expect("export");
    let checks = checks.into_inner();
    assert!(checks > 1, "a cancel is noticed during the copy");
    fs::write(&dest, b"old backup").expect("old backup");
    for allowed in 0..checks {
        let seen = AtomicUsize::new(0);
        let result = export(&fix.store, &world.id, &dest, &|| {
            seen.fetch_add(1, Ordering::Relaxed) >= allowed
        });
        assert!(matches!(result, Err(WorldError::Cancelled)), "{result:?}");
        assert_eq!(fs::read(&dest).expect("backup"), b"old backup");
        assert_eq!(fix.exported_names(), ["home.mcworld"]);
    }
    export(&fix.store, &world.id, &dest, &|| false).expect("export");
    assert!(!fix.read_zip_entries(&dest).is_empty(), "it is replaced");
    assert_eq!(fix.exported_names(), ["home.mcworld"]);
}

/// An archive missing a file it could not read must not look like a good backup.
#[cfg(unix)]
#[test]
fn an_unreadable_world_file_fails_the_export() {
    use std::os::unix::fs::PermissionsExt;

    for unreadable in [
        "db/db/000001.ldb",
        "db/db",
        "resources/pack.mcpack",
        "resources",
    ] {
        let fix = fixture();
        let world = fix.played_world("Home", &[("db/000001.ldb", b"chunk")]);
        fix.make_legacy(&world.id);
        let dir = fix.store.dir(&world.id).expect("dir");
        fs::create_dir_all(dir.join("resources")).expect("resources");
        fs::write(dir.join("resources/pack.mcpack"), b"pack").expect("pack");
        let path = dir.join(unreadable);
        let readable = fs::metadata(&path).expect("fixture").permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("lock");
        let result = export(
            &fix.store,
            &world.id,
            &fix.exports.join("home.mcworld"),
            &|| false,
        );
        fs::set_permissions(&path, readable).expect("unlock");
        assert!(
            matches!(result, Err(WorldError::Failed(_))),
            "{unreadable}: {result:?}"
        );
        assert!(fix.exported_names().is_empty(), "{unreadable}");
    }
}

/// A linked pack is refused by name, as an import refuses it, rather than left out.
#[cfg(unix)]
#[test]
fn a_link_in_the_world_fails_the_export() {
    let fix = fixture();
    let world = fix.played_world("Home", &[("behavior_packs/a/manifest.json", b"{}")]);
    let packs = fix
        .store
        .dir(&world.id)
        .expect("dir")
        .join(LEVEL_DIR)
        .join("behavior_packs");
    std::os::unix::fs::symlink(packs.join("a"), packs.join("b")).expect("link");
    let dest = fix.exports.join("home.mcworld");
    assert!(matches!(
        export(&fix.store, &world.id, &dest, &|| false),
        Err(WorldError::Rejected(_))
    ));
    assert!(fix.exported_names().is_empty());
}

/// An archive inside the world would be copied into itself.
#[test]
fn a_world_never_exports_into_its_own_folder() {
    let fix = fixture();
    let world = fix.played_world("Home", &[("behavior_packs/a/manifest.json", b"{}")]);
    let pack = fix
        .store
        .dir(&world.id)
        .expect("dir")
        .join(LEVEL_DIR)
        .join("behavior_packs/a");
    assert!(matches!(
        export(&fix.store, &world.id, &pack.join("home.mcworld"), &|| false),
        Err(WorldError::Rejected(_))
    ));
    assert_eq!(fs::read_dir(&pack).expect("pack").count(), 1);
}

/// Nothing may change or start a world while its files are being copied.
#[test]
fn an_export_holds_its_world_until_it_finishes() {
    let dir = scratch();
    let manager = super::open_store(dir.path().join("worlds")).expect("manager");
    let world = manager
        .create(&NewWorld {
            name: "Home".to_owned(),
            ..NewWorld::default()
        })
        .expect("create");
    let level = dir.path().join("worlds").join(&world.id).join(LEVEL_DIR);
    fs::create_dir_all(&level).expect("level dir");
    fs::write(level.join("level.dat"), created_level_dat()).expect("level data");
    let refused = AtomicUsize::new(0);
    let dest = dir.path().join("home.mcworld");
    manager
        .export(&world.id, &dest, &|| {
            assert!(matches!(manager.delete(&world.id), Err(WorldError::InUse)));
            refused.fetch_add(1, Ordering::Relaxed);
            false
        })
        .expect("export");
    assert!(refused.into_inner() > 0);
    manager.delete(&world.id).expect("free after the export");
}
