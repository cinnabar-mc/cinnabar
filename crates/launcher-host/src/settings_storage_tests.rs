//! Disk inventory and deletion boundary regressions.

use super::*;
use std::path::PathBuf;

/// Gives each test a private, canonical data directory.
fn fixture() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "cinnabar-storage-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    fs::canonicalize(path).unwrap()
}

#[test]
fn inventory_measures_nested_contents_and_cache_clear_preserves_other_data() {
    let root = fixture();
    let cache = root.join("objects");
    let pack = cache.join("pack");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("manifest"), [0; 13]).unwrap();
    fs::write(pack.join("texture"), [0; 29]).unwrap();
    fs::write(root.join("account"), b"keep").unwrap();
    let items = entries(&cache).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].bytes, 42);
    remove_entry(&cache, &items[0].path).unwrap();
    assert!(entries(&cache).unwrap().is_empty());
    assert_eq!(fs::read(root.join("account")).unwrap(), b"keep");
    assert!(remove_entry(&cache, &root.join("account")).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inventory_orders_files_and_deep_worlds_by_size_then_name() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    assert!(entries(root).unwrap().is_empty());
    assert!(entries(&root.join("missing")).unwrap().is_empty());
    let mut db = root.join("alpha");
    for _ in 0..32 {
        db.push("sub");
    }
    fs::create_dir_all(&db).unwrap();
    fs::write(db.join("chunk"), [0; 7]).unwrap();
    fs::write(root.join("alpha/level.dat"), [0; 6]).unwrap();
    fs::write(root.join("beta"), [0; 13]).unwrap();
    fs::write(root.join("large"), [0; 14]).unwrap();
    fs::create_dir(root.join("empty")).unwrap();

    let items = entries(root).unwrap();
    let rows: Vec<_> = items.iter().map(|i| (i.name.as_str(), i.bytes)).collect();
    assert_eq!(
        rows,
        [("large", 14), ("alpha", 13), ("beta", 13), ("empty", 0)]
    );
    assert!(entries(&root.join("beta")).is_err());
}

#[cfg(windows)]
#[test]
fn inventory_uses_current_size_after_a_write_through_another_hard_link() {
    let root = tempfile::tempdir().unwrap();
    let worlds = root.path().join("worlds");
    let db = worlds.join("world/db");
    fs::create_dir_all(&db).unwrap();
    let source = root.path().join("source");
    fs::write(&source, [0; 2]).unwrap();
    fs::hard_link(&source, db.join("Chunk-λ.ldb")).unwrap();
    fs::write(&source, [0; 5]).unwrap();
    assert_eq!(entries(&worlds).unwrap()[0].bytes, 5);
}

#[cfg(windows)]
#[test]
fn a_stale_file_entry_defers_to_the_path_walk() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("chunk");
    fs::write(&path, [0; 7]).unwrap();
    let entry = fs::read_dir(root.path()).unwrap().next().unwrap().unwrap();
    let mut sizes = windows::file_sizes(root.path());
    assert_eq!(sizes(&entry), Some(7));
    fs::remove_file(&path).unwrap();
    assert_eq!(sizes(&entry), None);
    assert_eq!(
        tree_bytes(&path).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    fs::create_dir(&path).unwrap();
    fs::write(path.join("child"), [0; 13]).unwrap();
    assert_eq!(sizes(&entry), None);
    assert_eq!(tree_bytes(&path).unwrap(), 13);
}

#[cfg(windows)]
#[test]
fn inventory_skips_top_level_and_nested_junctions() {
    let root = tempfile::tempdir().unwrap();
    let worlds = root.path().join("worlds");
    let world = worlds.join("world");
    fs::create_dir_all(&world).unwrap();
    fs::write(world.join("level.dat"), [0; 5]).unwrap();
    let outside = root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("private"), [0; 100]).unwrap();
    for link in [r"worlds\linked", r"worlds\world\linked"] {
        let result = std::process::Command::new("cmd")
            .current_dir(root.path())
            .args(["/d", "/c", "mklink", "/J", link, "outside"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    let items = entries(&worlds).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].path, world);
    assert_eq!(items[0].bytes, 5);
}

#[cfg(unix)]
#[test]
fn linked_roots_and_entries_are_never_deleted_or_counted() {
    let root = fixture();
    let cache = root.join("objects");
    fs::create_dir_all(&cache).unwrap();
    let outside = root.join("keep");
    fs::write(&outside, b"private").unwrap();
    std::os::unix::fs::symlink(&outside, cache.join("escape")).unwrap();
    assert!(entries(&cache).unwrap().is_empty());
    assert!(remove_entry(&cache, &cache.join("escape")).is_err());
    fs::write(cache.join("pack"), [0; 5]).unwrap();
    let linked = root.join("linked");
    std::os::unix::fs::symlink(&cache, &linked).unwrap();
    assert!(remove_entry(&linked, &linked.join("pack")).is_err());
    assert_eq!(fs::read(outside).unwrap(), b"private");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn downloaded_pack_inventory_excludes_housekeeping_and_reads_display_identity() {
    use std::io::Write;
    let root = fixture();
    let path = root.join("opaque.mcpack");
    let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    archive
        .start_file("manifest.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(br#"{"format_version":2,"header":{"name":"pack.name","uuid":"aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee","version":[1,2,3]},"modules":[{"type":"resources","uuid":"bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee","version":[1,2,3]}]}"#).unwrap();
    archive
        .start_file("texts/en_US.lang", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(b"pack.name=Cloud Islands\n").unwrap();
    archive
        .start_file("pack_icon.png", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(b"encoded icon").unwrap();
    archive.finish().unwrap();
    fs::write(root.join(".packcache.lock"), b"lease").unwrap();
    fs::write(root.join(".packcache-partial"), b"partial").unwrap();
    fs::write(root.join("broken.mcpack"), b"broken").unwrap();
    let items = cached_packs(&root).unwrap();
    assert_eq!(items.len(), 2);
    let pack = items.iter().find(|item| item.path == path).unwrap();
    assert_eq!(pack.name, "Cloud Islands");
    assert_eq!(pack.version, "1.2.3");
    assert_eq!(pack.icon.as_deref(), Some(b"encoded icon".as_slice()));
    assert_eq!(pack.pack_id, "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee");
    assert!(pack.matches_query("CLOUD"));
    assert!(pack.matches_query("1.2.3"));
    assert!(pack.matches_query("aaaaaaaa"));
    assert!(pack.matches_query("opaque"));
    assert!(!pack.matches_query("another pack"));
    assert!(items.iter().any(|item| item.name == "broken.mcpack"));
    fs::remove_dir_all(root).unwrap();
}
