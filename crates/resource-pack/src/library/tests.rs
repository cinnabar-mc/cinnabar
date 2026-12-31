use super::*;
use crate::LayeredPackView;
use std::{
    io::{Cursor, Write},
    sync::atomic::{AtomicUsize, Ordering},
};
use zip::{ZipWriter, write::SimpleFileOptions};

static NEXT: AtomicUsize = AtomicUsize::new(0);

mod settings;

#[test]
fn numeric_array_versions_survive_import_and_restart() {
    for version in [[65535, 0, 0], [0, 65535, 0], [0, 0, 65535]] {
        let fixture = Fixture::new();
        let mut library = fixture.library();
        let mut manifest: serde_json::Value =
            serde_json::from_str(&manifest(1, "resources", "")).unwrap();
        manifest["header"]["version"] = serde_json::json!(version);
        let bytes = zip(&[
            ("manifest.json", &serde_json::to_vec(&manifest).unwrap()),
            ("marker.txt", b"numeric version"),
            ("pack_icon.png", b"icon"),
        ]);
        let report = library
            .import(&fixture.write("pack.mcpack", &bytes))
            .unwrap();
        assert!(report.rejected.is_empty(), "{:?}", report.rejected);
        assert_eq!(report.imported[0].version, version);
        library.activate(Uuid::from_u128(1)).unwrap();
        library.apply().unwrap();
        let mut restarted = fixture.library();
        assert_eq!(restarted.available()[0].version, version);
        let view = LayeredPackView::new(restarted.preview().unwrap());
        assert_eq!(
            view.read("marker.txt").unwrap().as_ref(),
            b"numeric version"
        );
        assert_eq!(
            restarted
                .pack_preview(&restarted.available()[0])
                .unwrap()
                .pack_icon()
                .unwrap()
                .unwrap()
                .as_ref(),
            b"icon"
        );
    }
}

/// Imports and activates one pack whose only resource is `marker.txt` holding `id`.
fn install_active(library: &mut GlobalPackLibrary, fixture: &Fixture, id: u128) {
    let bytes = zip(&[
        ("manifest.json", manifest(id, "resources", "").as_bytes()),
        ("marker.txt", id.to_string().as_bytes()),
    ]);
    let report = library
        .import(&fixture.write("pack.mcpack", &bytes))
        .unwrap();
    assert_eq!(report.imported.len(), 1, "{:?}", report.rejected);
    library.activate(Uuid::from_u128(id)).unwrap();
}

/// The installed archive of pack `id`, for a test to delete behind the library's back.
fn archive_of(library: &GlobalPackLibrary, id: u128) -> PathBuf {
    let pack = library
        .available()
        .iter()
        .find(|pack| pack.id == Uuid::from_u128(id))
        .unwrap();
    library.root.join(pack.filename())
}

#[test]
fn a_pack_whose_archive_is_gone_is_dropped_at_startup_and_the_rest_still_apply() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    install_active(&mut library, &fixture, 1);
    install_active(&mut library, &fixture, 2);
    library.apply().unwrap();
    fs::remove_file(archive_of(&library, 1)).unwrap();

    let mut restarted = fixture.library();
    assert_eq!(restarted.missing_packs(), ["Fixture"]);
    assert_eq!(
        restarted
            .active()
            .iter()
            .map(|active| active.id)
            .collect::<Vec<_>>(),
        [Uuid::from_u128(2)]
    );
    assert!(
        restarted
            .available()
            .iter()
            .all(|pack| pack.id != Uuid::from_u128(1))
    );
    let view = LayeredPackView::new(restarted.apply().unwrap());
    assert_eq!(view.read("marker.txt").unwrap().as_ref(), b"2");

    let again = fixture.library();
    assert!(
        again.missing_packs().is_empty(),
        "the player is told once, because the catalog forgets the pack"
    );
    assert_eq!(again.active().len(), 1);
}

#[test]
fn an_archive_lost_during_a_session_does_not_block_applying_the_others() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    install_active(&mut library, &fixture, 1);
    install_active(&mut library, &fixture, 2);
    fs::remove_file(archive_of(&library, 2)).unwrap();
    let view = LayeredPackView::new(library.preview().unwrap());
    assert_eq!(view.read("marker.txt").unwrap().as_ref(), b"1");
}

#[test]
fn authored_version_strings_still_reject_more_than_five_digits() {
    let fixture = Fixture::new();
    let manifest = manifest(1, "resources", "").replace("[1,0,0]", r#""100000.0.0""#);
    let bytes = zip(&[("manifest.json", manifest.as_bytes())]);
    let report = fixture
        .library()
        .import(&fixture.write("pack.mcpack", &bytes))
        .unwrap();
    assert!(report.imported.is_empty());
    assert_eq!(report.rejected.len(), 1);
}

#[test]
fn restore_revisions_survive_updates_and_restart_until_the_backup_is_replaced() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let id = Uuid::from_u128(123);
    let manifest = manifest(123, "resources", "");
    let source = fixture.write(
        "original.mcpack",
        &zip(&[("manifest.json", manifest.as_bytes())]),
    );
    library.import(&source).unwrap();
    library.activate(id).unwrap();
    library.apply().unwrap();
    let original = library.active().to_vec();
    library.retain_for_restore(&original).unwrap();
    library.import(&source).unwrap();
    library.apply().unwrap();
    assert_ne!(library.active(), original);
    let mut restarted = fixture.library();
    assert!(restarted.stage_selection(&original).is_ok());
    restarted.commit_selection(&original).unwrap();
    let latest = restarted.available()[0].revision;
    let mut replacement = original.clone();
    replacement[0].revision = latest;
    restarted.stage_selection(&replacement).unwrap();
    restarted.retain_for_restore(&replacement).unwrap();
    restarted.commit_selection(&replacement).unwrap();
    assert!(matches!(
        restarted.stage_selection(&original),
        Err(LibraryError::UnknownPack)
    ));
}

#[test]
fn directory_preview_reuses_validation_and_installs_the_previewed_bytes() {
    let fixture = Fixture::new();
    let directory = fixture.0.join("user-pack");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("manifest.json"),
        manifest(120, "resources", ""),
    )
    .unwrap();
    fs::write(directory.join("marker.txt"), b"previewed payload").unwrap();
    let prepared = crate::prepare_import(&directory).unwrap();
    assert_eq!(prepared.report.imported.len(), 1);
    let mut library = fixture.library();
    assert!(library.available().is_empty());
    fs::write(directory.join("marker.txt"), b"changed after preview").unwrap();
    let report = library.import_prepared(prepared).unwrap();
    library.activate(report.imported[0].id).unwrap();
    let view = LayeredPackView::new(library.apply().unwrap());
    assert_eq!(
        view.read("marker.txt").unwrap().as_ref(),
        b"previewed payload"
    );
    assert_eq!(
        fs::read(directory.join("marker.txt")).unwrap(),
        b"changed after preview"
    );
}

/// A 16x16 PNG filled with `color`.
fn png(color: [u8; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba(color))
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

#[test]
fn java_edition_packs_import_as_translated_bedrock_packs() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let planks = png([0, 255, 0, 255]);
    let bytes = zip(&[
        (
            "Faithful/pack.mcmeta",
            br#"{"pack":{"pack_format":15,"description":"Java textures"}}"#,
        ),
        ("Faithful/pack.png", &png([0, 0, 255, 255])),
        (
            "Faithful/assets/minecraft/textures/block/oak_planks.png",
            &planks,
        ),
        (
            "Faithful/assets/minecraft/sounds/ignored.ogg",
            b"not a texture",
        ),
    ]);
    let report = library
        .import(&fixture.write("faithful.zip", &bytes))
        .unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    let imported = &report.imported[0];
    assert_eq!(imported.name, "Faithful");
    assert_eq!(imported.description, "Java textures");
    library.activate(imported.id).unwrap();
    let view = LayeredPackView::new(library.apply().unwrap());
    assert_eq!(
        view.read("textures/blocks/planks_oak.png")
            .unwrap()
            .as_ref(),
        planks.as_slice()
    );
    assert!(view.read("assets/minecraft/sounds/ignored.ogg").is_none());

    let directory = fixture.0.join("java-pack");
    fs::create_dir_all(directory.join("assets/minecraft/textures/item")).unwrap();
    fs::write(
        directory.join("pack.mcmeta"),
        br#"{"pack":{"pack_format":15}}"#,
    )
    .unwrap();
    fs::write(
        directory.join("assets/minecraft/textures/item/golden_apple.png"),
        png([255, 255, 0, 255]),
    )
    .unwrap();
    let report = library.import(&directory).unwrap();
    assert_eq!(
        report.imported[0].name, "java-pack",
        "{:?}",
        report.rejected
    );
}

#[test]
fn java_edition_packs_without_usable_textures_are_rejected() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let bytes = zip(&[
        ("pack.mcmeta", br#"{"pack":{"pack_format":15}}"#),
        ("assets/minecraft/sounds.json", b"{}"),
    ]);
    let report = library
        .import(&fixture.write("sounds.zip", &bytes))
        .unwrap();
    assert!(report.imported.is_empty());
    assert_eq!(report.rejected.len(), 1, "{:?}", report.rejected);
    assert!(
        report.rejected[0].contains("no textures"),
        "{:?}",
        report.rejected
    );
    assert!(library.available().is_empty());
}

#[test]
fn java_metadata_over_the_manifest_allowance_is_not_read() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let mut meta = br#"{"pack":{"pack_format":15,"description":"Padded"},"pad":""#.to_vec();
    meta.resize(crate::MAX_MANIFEST_BYTES + 16, b' ');
    meta.extend_from_slice(b"\"}");
    let bytes = zip(&[
        ("pack.mcmeta", &meta),
        (
            "assets/minecraft/textures/block/stone.png",
            &png([1, 2, 3, 255]),
        ),
    ]);
    let report = library
        .import(&fixture.write("padded.zip", &bytes))
        .unwrap();
    assert_eq!(report.imported[0].description, "Java Edition resource pack");
}

#[test]
fn compressible_java_translations_fit_the_compressed_archive_limit() {
    // Each checkerboard TGA is about 4 MB uncompressed but deflates to almost nothing.
    let checkerboard = {
        let mut bytes = Vec::new();
        image::RgbaImage::from_fn(1000, 1000, |x, y| {
            image::Rgba(if (x + y) % 2 == 0 {
                [0, 128, 0, 255]
            } else {
                [0; 4]
            })
        })
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
        bytes
    };
    let names = [
        "acacia_leaves",
        "birch_leaves",
        "dark_oak_leaves",
        "flowering_azalea_leaves",
        "jungle_leaves",
        "large_fern_bottom",
        "large_fern_top",
        "lilac_bottom",
        "lilac_top",
        "oak_leaves",
        "short_grass",
        "spruce_leaves",
        "sugar_cane",
        "tall_grass_bottom",
        "tall_grass_top",
        "tall_seagrass_bottom",
        "tall_seagrass_top",
    ];
    let paths: Vec<String> = names
        .iter()
        .map(|name| format!("assets/minecraft/textures/block/{name}.png"))
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![("pack.mcmeta", br#"{"pack":{"pack_format":15}}"#)];
    files.extend(
        paths
            .iter()
            .map(|path| (path.as_str(), checkerboard.as_slice())),
    );
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let report = library
        .import(&fixture.write("leaves.zip", &zip(&files)))
        .unwrap();
    assert_eq!(report.imported.len(), 1, "{:?}", report.rejected);
}

#[test]
fn java_packs_in_bundles_keep_their_nested_siblings() {
    let nested = zip(&[
        ("manifest.json", manifest(140, "resources", "").as_bytes()),
        ("marker.txt", b"nested"),
    ]);
    let texture = png([0, 255, 0, 255]);
    for (usable, imported, rejected) in [(true, 2, 0), (false, 1, 1)] {
        let fixture = Fixture::new();
        let mut library = fixture.library();
        let java: (&str, &[u8]) = if usable {
            ("java/assets/minecraft/textures/block/stone.png", &texture)
        } else {
            ("java/assets/minecraft/sounds.json", b"{}")
        };
        let bytes = zip(&[
            ("java/pack.mcmeta", br#"{"pack":{"pack_format":15}}"#),
            java,
            ("java/assets/minecraft/extra.zip", b"not a pack"),
            ("resource.mcpack", &nested),
        ]);
        let report = library
            .import(&fixture.write("bundle.zip", &bytes))
            .unwrap();
        assert_eq!(report.imported.len(), imported, "{:?}", report.rejected);
        assert_eq!(report.rejected.len(), rejected, "{:?}", report.rejected);
        assert!(
            report
                .imported
                .iter()
                .any(|pack| pack.id == Uuid::from_u128(140))
        );
    }
}

#[test]
fn directory_preview_rejects_encrypted_or_malformed_manifests() {
    let fixture = Fixture::new();
    let directory = fixture.0.join("user-pack");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("manifest.json"), b"broken").unwrap();
    let malformed = crate::prepare_import(&directory).unwrap();
    assert!(malformed.report.imported.is_empty());
    assert_eq!(malformed.report.rejected.len(), 1);
    fs::write(
        directory.join("manifest.json"),
        manifest(121, "resources", ""),
    )
    .unwrap();
    fs::write(
        directory.join("contents.json"),
        br#"{"content":[{"path":"textures/test.png","key":"encrypted"}]}"#,
    )
    .unwrap();
    let encrypted = crate::prepare_import(&directory).unwrap();
    assert!(encrypted.report.imported.is_empty());
    assert_eq!(encrypted.report.rejected.len(), 1);
}

#[cfg(unix)]
#[test]
fn directory_import_rejects_links_without_opening_the_target() {
    let fixture = Fixture::new();
    let directory = fixture.0.join("user-pack");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("manifest.json"),
        manifest(122, "resources", ""),
    )
    .unwrap();
    std::os::unix::fs::symlink(fixture.0.join("private-file"), directory.join("link")).unwrap();
    assert!(crate::prepare_import(&directory).is_err());
}

#[test]
fn imports_legacy_manifest_names_with_formatting_codes() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let mut source = manifest(91, "resources", "").into_bytes();
    let name = b"Fixture";
    let start = source
        .windows(name.len())
        .position(|window| window == name)
        .unwrap();
    source.splice(
        start..start + name.len(),
        b"\xa7r\xa74Fixture".iter().copied(),
    );
    let bytes = zip(&[("pack/manifest.json", &source)]);
    let report = library
        .import(&fixture.write("legacy.mcpack", &bytes))
        .unwrap();
    assert!(report.rejected.is_empty());
    assert_eq!(report.imported[0].name, "§r§4Fixture");
    library.activate(Uuid::from_u128(91)).unwrap();
    assert_eq!(library.apply().unwrap().packs().len(), 1);
}

#[test]
fn multiline_manifest_descriptions_survive_import_and_restart() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(92, "resources", "").replace(
        "\"name\":\"Fixture\"",
        "\"name\":\"§bFixture\",\"description\":\"First line\r\n§eSecond\tline\"",
    );
    let bytes = zip(&[
        ("manifest.json", manifest.as_bytes()),
        ("marker.txt", b"pack content"),
    ]);
    let report = library
        .import(&fixture.write("multiline.mcpack", &bytes))
        .unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    assert_eq!(report.imported.len(), 1);
    assert_eq!(report.imported[0].name, "§bFixture");
    assert_eq!(
        report.imported[0].description,
        "First line\r\n§eSecond\tline"
    );
    library.activate(Uuid::from_u128(92)).unwrap();
    library.apply().unwrap();

    let mut restarted = fixture.library();
    assert_eq!(
        restarted.available()[0].description,
        report.imported[0].description
    );
    let view = LayeredPackView::new(restarted.preview().unwrap());
    assert_eq!(view.read("marker.txt").unwrap().as_ref(), b"pack content");
}

#[test]
fn malformed_manifest_reports_archive_and_member_path() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let bytes = zip(&[("nested/manifest.json", b"{\"header\":}")]);
    let report = library
        .import(&fixture.write("broken.mcpack", &bytes))
        .unwrap();
    assert!(report.imported.is_empty());
    assert_eq!(report.rejected.len(), 1);
    assert!(report.rejected[0].contains("broken.mcpack"));
    assert!(report.rejected[0].contains("nested/manifest.json"));
    assert!(report.rejected[0].contains("line 1"));
}

#[test]
fn nested_bundle_errors_report_the_inner_archive_and_manifest() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let pack = zip(&[("manifest.json", b"{")]);
    let bundle = zip(&[("resource.mcpack", &pack)]);
    let report = library
        .import(&fixture.write("bundle.mcaddon", &bundle))
        .unwrap();
    let reason = &report.rejected[0];
    assert!(reason.contains("bundle.mcaddon/resource.mcpack"));
    assert!(reason.contains("manifest.json"));
}

#[test]
fn legacy_manifest_subpack_memory_is_converted_before_automatic_selection() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    library.set_device_memory(24 << 30);
    let manifest = manifest(
        90,
        "resources",
        r#", "subpacks": [
            {"folder_name":"lite", "name":"Lite", "memory_tier":0},
            {"folder_name":"full", "name":"Full", "memory_tier":12}
        ]"#,
    );
    let archive = zip(&[
        ("manifest.json", manifest.as_bytes()),
        ("font/glyph_e1.png", b"root glyph"),
        ("subpacks/lite/font/glyph_e1.png", b"lite glyph"),
        ("subpacks/full/font/glyph_e1.png", b"full glyph"),
    ]);
    library
        .import(&fixture.write("tiers.mcpack", &archive))
        .unwrap();
    library.activate(Uuid::from_u128(90)).unwrap();
    assert_eq!(library.active()[0].subpack, "full");
    let view = LayeredPackView::new(library.apply().unwrap());
    assert_eq!(
        view.read("font/glyph_e1.png").unwrap().as_ref(),
        b"full glyph"
    );
}

struct Fixture(PathBuf);
impl Fixture {
    /// Gives each test isolated install storage.
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cinnabar-pack-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    /// Writes an import fixture outside the library storage directory.
    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
    /// Opens the test library with a deliberately unrelated fixture engine version.
    fn library(&self) -> GlobalPackLibrary {
        GlobalPackLibrary::open(self.0.join("installed"), [9, 0, 0]).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Builds original fixture data without any shipped game content.
fn manifest(id: u128, kind: &str, extra: &str) -> String {
    let id = Uuid::from_u128(id);
    format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","name":"Fixture", "version":[1,0,0]}},"modules":[{{"type":"{kind}"}}]{extra}}}"#
    )
}

/// Compresses small synthetic files into a ZIP fixture.
fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        writer
            .start_file(
                *name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn imports_mcpack_and_zip_and_skips_unsafe_paths() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    for (id, extension) in [(1, "mcpack"), (2, "zip")] {
        let manifest = manifest(id, "resources", "");
        let bytes = zip(&[
            ("folder/manifest.json", manifest.as_bytes()),
            ("folder/textures/test.txt", b"texture"),
            ("../escape", b"unsafe"),
        ]);
        let report = library
            .import(&fixture.write(&format!("pack.{extension}"), &bytes))
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        assert!(report.rejected.is_empty());
        library.activate(Uuid::from_u128(id)).unwrap();
    }
    let view = LayeredPackView::new(library.apply().unwrap());
    assert_eq!(view.read("textures/test.txt").unwrap().as_ref(), b"texture");
    assert!(!fixture.0.join("escape").exists());
    assert_eq!(fixture.library().available().len(), 2);
}

#[test]
fn imports_both_addon_encodings_and_reports_bad_resource_half() {
    for nested in [false, true] {
        let fixture = Fixture::new();
        let mut library = fixture.library();
        let resource = manifest(1, "resources", "");
        let behavior = manifest(2, "data", "");
        let bytes = if nested {
            zip(&[
                (
                    "resource.mcpack",
                    &zip(&[("manifest.json", resource.as_bytes())]),
                ),
                (
                    "behavior.mcpack",
                    &zip(&[("manifest.json", behavior.as_bytes())]),
                ),
                ("broken.mcpack", b"broken"),
            ])
        } else {
            zip(&[
                ("resource/manifest.json", resource.as_bytes()),
                ("behavior/manifest.json", behavior.as_bytes()),
                ("broken/manifest.json", b"broken"),
            ])
        };
        let report = library
            .import(&fixture.write("bundle.mcaddon", &bytes))
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.skipped_behavior, 1);
        assert_eq!(report.rejected.len(), 1);
    }
}

#[test]
fn rejects_encrypted_malformed_and_unsupported_imports() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(1, "resources", "");
    for extension in ["mcpack", "mcaddon", "zip"] {
        assert!(
            library
                .import(&fixture.write(&format!("bad.{extension}"), b"not ZIP"))
                .is_err()
        );
        for contents in [
            b"encrypted index".as_slice(),
            br#"{"content":[{"path":"texture","key":"secret"}]}"#,
        ] {
            let bytes = zip(&[
                ("manifest.json", manifest.as_bytes()),
                ("contents.json", contents),
            ]);
            let report = library
                .import(&fixture.write(&format!("locked.{extension}"), &bytes))
                .unwrap();
            assert!(report.imported.is_empty());
            assert!(report.rejected[0].contains("encrypted"));
        }
    }
    assert!(matches!(
        library.import(&fixture.write("pack.txt", b"")),
        Err(LibraryError::UnsupportedExtension)
    ));
    assert!(library.available().is_empty());
}

#[test]
fn staged_priority_persists_only_after_apply_and_removal_reveals_lower_layer() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    for (id, contents) in [(1, "lower"), (2, "higher")] {
        let manifest = manifest(id, "resources", "");
        let bytes = zip(&[
            ("manifest.json", manifest.as_bytes()),
            ("textures/test.txt", contents.as_bytes()),
            ("ui/test.json", contents.as_bytes()),
        ]);
        library
            .import(&fixture.write(&format!("{id}.zip"), &bytes))
            .unwrap();
        library.activate(Uuid::from_u128(id)).unwrap();
    }
    assert!(fixture.library().active().is_empty());
    let first = LayeredPackView::new(library.apply().unwrap());
    assert_eq!(first.read("textures/test.txt").unwrap().as_ref(), b"higher");
    assert_eq!(fixture.library().active(), library.active());
    library.move_pack(Uuid::from_u128(1), 0).unwrap();
    let reordered = LayeredPackView::new(library.apply().unwrap());
    assert_eq!(reordered.read("ui/test.json").unwrap().as_ref(), b"lower");
    library.deactivate(Uuid::from_u128(1));
    let removed = LayeredPackView::new(library.apply().unwrap());
    assert_eq!(
        removed.read("textures/test.txt").unwrap().as_ref(),
        b"higher"
    );
    assert_eq!(first.read("textures/test.txt").unwrap().as_ref(), b"higher");
}

#[test]
fn selects_subpack_and_rejects_newer_engine_on_activation() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(
        1,
        "resources",
        r#", "subpacks":[{"folder_name":"high","name":"High","memory_performance_tier":4}]"#,
    );
    let bytes = zip(&[
        ("manifest.json", manifest.as_bytes()),
        ("textures/test.txt", b"root"),
        ("subpacks/high/textures/test.txt", b"high"),
    ]);
    library.import(&fixture.write("pack.zip", &bytes)).unwrap();
    assert_eq!(library.available()[0].subpacks[0].memory_tier, 4);
    library.activate(Uuid::from_u128(1)).unwrap();
    library.select_subpack(Uuid::from_u128(1), "high").unwrap();
    assert_eq!(
        LayeredPackView::new(library.apply().unwrap())
            .read("textures/test.txt")
            .unwrap()
            .as_ref(),
        b"high"
    );
    assert_eq!(fixture.library().active()[0].subpack, "high");
    let future = manifest.replace(
        "\"version\":[1,0,0]",
        "\"version\":[1,0,0],\"min_engine_version\":[99,0,0]",
    );
    library.deactivate(Uuid::from_u128(1));
    library.apply().unwrap();
    library
        .import(&fixture.write("future.zip", &zip(&[("manifest.json", future.as_bytes())])))
        .unwrap();
    assert!(matches!(
        library.activate(Uuid::from_u128(1)),
        Err(LibraryError::NewerEngine)
    ));
}

#[test]
fn failed_apply_leaves_persisted_selection_and_composition_gives_higher_layer_precedence() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(1, "resources", "");
    library
        .import(&fixture.write("pack.zip", &zip(&[("manifest.json", manifest.as_bytes())])))
        .unwrap();
    library.activate(Uuid::from_u128(1)).unwrap();
    let initial = library.apply().unwrap();
    library
        .select_subpack(Uuid::from_u128(1), "missing")
        .unwrap_err();
    fs::write(
        library.root.join(library.available()[0].filename()),
        b"not an archive",
    )
    .unwrap();
    assert!(library.apply().is_err());
    assert_eq!(fixture.library().active(), library.active());
    let empty = ValidatedPackStack {
        packs: Box::default(),
        rejections: Box::default(),
        fingerprint: Default::default(),
    };
    let composed = ValidatedPackStack::compose(&empty, &initial).unwrap();
    assert_eq!(composed.packs().len(), 1);
}

#[test]
fn imported_pack_names_use_language_comments_and_escapes() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(1, "resources", "").replace("Fixture", "pack.name");
    let lang = "PACK.NAME=§bSky #1\\nIslands\ttranslator note\npack.name=## ignored";
    let report = library
        .import(&fixture.write(
            "language.mcpack",
            &zip(&[
                ("manifest.json", manifest.as_bytes()),
                ("texts/en_US.lang", lang.as_bytes()),
            ]),
        ))
        .unwrap();
    assert_eq!(report.imported[0].name, "§bSky #1\nIslands");
}

#[test]
fn localizes_known_manifest_keys_and_retains_literal_descriptions() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(1, "resources", "").replace("Fixture", "pack.name");
    let report = library
        .import(&fixture.write(
            "localized.mcpack",
            &zip(&[
                ("manifest.json", manifest.as_bytes()),
                (
                    "texts/en_US.lang",
                    b"pack.name=Readable pack name\npack.description=Description",
                ),
            ]),
        ))
        .unwrap();
    assert_eq!(report.imported[0].name, "Readable pack name");
    assert_eq!(report.imported[0].description, "");
}

#[test]
fn preview_does_not_persist_and_acknowledgement_preserves_newer_edits() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(1, "resources", "");
    library
        .import(&fixture.write("pack.zip", &zip(&[("manifest.json", manifest.as_bytes())])))
        .unwrap();
    library.activate(Uuid::from_u128(1)).unwrap();
    let selection = library.active().to_vec();
    assert_eq!(library.preview().unwrap().packs().len(), 1);
    assert!(fixture.library().active().is_empty());
    library.deactivate(Uuid::from_u128(1));
    library.commit_selection(&selection).unwrap();
    assert!(
        library.active().is_empty(),
        "newer staged edit is preserved"
    );
    assert_eq!(fixture.library().active(), selection);
}

#[test]
fn active_replacement_preserves_old_snapshots_and_updates_on_apply() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let id = Uuid::from_u128(1);
    let original = manifest(1, "resources", "");
    let source = fixture.write(
        "original.zip",
        &zip(&[
            ("manifest.json", original.as_bytes()),
            ("textures/test.txt", b"original"),
        ]),
    );
    library.import(&source).unwrap();
    library.activate(id).unwrap();
    let old = LayeredPackView::new(library.apply().unwrap());
    library.preview().unwrap();
    for manifest in [original.clone(), original.replace("[1,0,0]", "[2,0,0]")] {
        let pending = library.active().to_vec();
        let replacement = fixture.write(
            "replacement.zip",
            &zip(&[
                ("manifest.json", manifest.as_bytes()),
                ("textures/test.txt", b"changed"),
            ]),
        );
        assert_eq!(library.import(&replacement).unwrap().imported.len(), 1);
        let restarted = LayeredPackView::new(fixture.library().preview().unwrap());
        assert_eq!(fixture.library().active(), pending);
        assert!(restarted.read("textures/test.txt").is_some());
        library.commit_selection(&pending).unwrap();
        let new = LayeredPackView::new(library.apply().unwrap());
        assert_eq!(new.read("textures/test.txt").unwrap().as_ref(), b"changed");
        assert_eq!(old.read("textures/test.txt").unwrap().as_ref(), b"original");
        assert_eq!(fixture.library().active(), library.active());
    }
}

#[test]
fn pack_icons_are_read_from_their_own_archive_without_activation() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    for id in [1, 2] {
        let manifest = manifest(id, "resources", "");
        let icon = [id as u8];
        let source = fixture.write(
            "pack.zip",
            &zip(&[
                ("manifest.json", manifest.as_bytes()),
                ("pack_icon.png", &icon),
            ]),
        );
        library.import(&source).unwrap();
    }
    assert!(library.active().is_empty());
    assert_eq!(
        library
            .pack_preview(&library.available()[0])
            .unwrap()
            .pack_icon()
            .unwrap()
            .unwrap()
            .as_ref(),
        &[1]
    );
    assert_eq!(
        library
            .pack_preview(&library.available()[1])
            .unwrap()
            .pack_icon()
            .unwrap()
            .unwrap()
            .as_ref(),
        &[2]
    );
}

#[test]
fn catalog_larger_than_one_manifest_reopens_after_multiple_valid_imports() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    for id in [1, 2] {
        let mut manifest: serde_json::Value =
            serde_json::from_str(&manifest(id, "resources", "")).unwrap();
        manifest["header"]["description"] =
            serde_json::Value::String("x".repeat(crate::MAX_MANIFEST_BYTES / 2));
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let report = library
            .import(&fixture.write("pack.zip", &zip(&[("manifest.json", &bytes)])))
            .unwrap();
        assert_eq!(report.imported.len(), 1);
    }
    assert!(
        fs::metadata(library.root.join(CATALOG_FILE)).unwrap().len()
            > crate::MAX_MANIFEST_BYTES as u64
    );
    assert_eq!(fixture.library().available().len(), 2);
}

#[test]
fn catalog_limit_rejection_does_not_publish_metadata_or_archive() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let manifest = manifest(1, "resources", "");
    let source = fixture.write("pack.zip", &zip(&[("manifest.json", manifest.as_bytes())]));
    library.catalog.available.push(InstalledPack {
        id: Uuid::from_u128(2),
        version: [1, 0, 0],
        name: "existing".into(),
        revision: 0,
        description: "x".repeat(MAX_CATALOG_BYTES),
        min_engine_version: None,
        subpacks: Vec::new(),
    });
    assert!(matches!(
        library.import(&source),
        Err(LibraryError::CatalogTooLarge)
    ));
    assert_eq!(library.available().len(), 1);
    assert_eq!(library.available()[0].id, Uuid::from_u128(2));
    assert!(!library.root.exists());
}

#[test]
fn review_subpack_selection_uses_the_active_revision() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let id = Uuid::from_u128(1);
    for folder in ["old", "new"] {
        let text = manifest(
            1,
            "resources",
            &format!(
                r#", "subpacks":[{{"folder_name":"{folder}","name":"Fixture","memory_tier":1}}]"#
            ),
        );
        library
            .import(&fixture.write("revision.zip", &zip(&[("manifest.json", text.as_bytes())])))
            .unwrap();
        if folder == "old" {
            library.activate(id).unwrap();
            library.apply().unwrap();
        }
    }
    let mut reopened = fixture.library();
    reopened.select_subpack(id, "old").unwrap();
    assert!(reopened.select_subpack(id, "new").is_err());
    reopened.preview().unwrap();
}

#[test]
fn review_failed_archive_deletion_remains_retryable() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    let text = manifest(1, "resources", "");
    library
        .import(&fixture.write("first.zip", &zip(&[("manifest.json", text.as_bytes())])))
        .unwrap();
    library
        .import(&fixture.write("second.zip", &zip(&[("manifest.json", text.as_bytes())])))
        .unwrap();
    let obsolete = library.root.join(library.catalog.retained[0].filename());
    let bytes = fs::read(&obsolete).unwrap();
    fs::remove_file(&obsolete).unwrap();
    fs::create_dir(&obsolete).unwrap();
    assert!(storage::prune(&library.root, &mut library.catalog).is_err());
    assert_eq!(library.catalog.retained.len(), 1);
    fs::remove_dir(&obsolete).unwrap();
    fs::write(&obsolete, bytes).unwrap();
    storage::prune(&library.root, &mut library.catalog).unwrap();
    assert!(!obsolete.exists());
    assert!(library.catalog.retained.is_empty());
}

#[test]
fn review_corrupt_nested_archive_keeps_valid_siblings() {
    let fixture = Fixture::new();
    let text = manifest(1, "resources", "");
    let good = zip(&[("manifest.json", text.as_bytes())]);
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("bad.mcpack", &b"corrupt-me"[..]),
        ("good.mcpack", good.as_slice()),
    ] {
        writer
            .start_file(
                name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    let mut bundle = writer.finish().unwrap().into_inner();
    let payload = bundle
        .windows(10)
        .position(|bytes| bytes == b"corrupt-me")
        .unwrap();
    bundle[payload] ^= 1;
    let report = fixture
        .library()
        .import(&fixture.write("bundle.mcaddon", &bundle))
        .unwrap();
    assert_eq!(report.imported.len(), 1);
    assert_eq!(report.rejected.len(), 1);
}

#[test]
fn preview_admits_each_selection_in_low_to_high_order() {
    let fixture = Fixture::new();
    let mut library = fixture.library();
    for id in 1..=8 {
        install_active(&mut library, &fixture, id);
    }
    library.move_pack(Uuid::from_u128(2), 0).unwrap();
    let stack = library.preview().unwrap();
    let ids: Vec<_> = stack
        .packs()
        .iter()
        .map(|pack| pack.pack_id().as_u128())
        .collect();
    assert_eq!(ids, [1, 3, 4, 5, 6, 7, 8, 2]);
    assert_eq!(
        LayeredPackView::new(stack)
            .read("marker.txt")
            .unwrap()
            .as_ref(),
        b"2"
    );
}

#[test]
fn addon_import_separates_header_identities_and_world_scope() {
    let resource = |id, scope: &str| {
        let mut value: serde_json::Value =
            serde_json::from_str(&manifest(id, "resources", "")).unwrap();
        value["header"]["pack_scope"] = scope.into();
        value["modules"][0]["uuid"] = Uuid::from_u128(99).to_string().into();
        format!("// resource module shared by sibling packs\n{value}")
    };
    for extension in ["zip", "mcpack", "mcaddon"] {
        let fixture = Fixture::new();
        let mut library = fixture.library();
        let bytes = zip(&[
            (
                "outer/inner/BP/manifest.json",
                manifest(1, "data", "").as_bytes(),
            ),
            (
                "outer/inner/RP/manifest.json",
                resource(2, "any").as_bytes(),
            ),
            (
                "outer/inner/GUI/manifest.json",
                resource(3, "global").as_bytes(),
            ),
            ("outer/inner/GUI/gui.txt", b"gui"),
            ("outer/inner/RP/rp.txt", b"rp"),
        ]);
        let report = library
            .import(&fixture.write(&format!("bundle.{extension}"), &bytes))
            .unwrap();
        assert!(report.rejected.is_empty(), "{report:?}");
        assert_eq!(report.skipped_behavior, 1);
        assert_eq!(report.imported.len(), 2);
        for id in [2, 3] {
            library.activate(Uuid::from_u128(id)).unwrap();
        }
        let view = LayeredPackView::new(library.apply().unwrap());
        assert_eq!(view.read("rp.txt").unwrap().as_ref(), b"rp");
        assert_eq!(view.read("gui.txt").unwrap().as_ref(), b"gui");

        let update = zip(&[
            (
                "outer/inner/RP/manifest.json",
                resource(2, "world").as_bytes(),
            ),
            (
                "outer/inner/GUI/manifest.json",
                resource(3, "global").as_bytes(),
            ),
        ]);
        let (_, session) =
            crate::import::read_import(update.clone(), Path::new("session.mcaddon")).unwrap();
        assert_eq!(session.len(), 2);
        let report = library
            .import(&fixture.write("update.mcaddon", &update))
            .unwrap();
        assert_eq!(report.imported.len(), 1, "{report:?}");
        assert_eq!(report.imported[0].id, Uuid::from_u128(3));
        assert_eq!(report.world_packs, ["Fixture"]);
        assert!(
            report
                .world_pack_guidance()
                .contains("Edit World → Resource packs")
        );
        let view = LayeredPackView::new(library.apply().unwrap());
        assert_eq!(view.read("rp.txt").unwrap().as_ref(), b"rp");
    }
}

#[test]
fn addon_import_finds_pack_archives_inside_a_wrapped_addon() {
    let fixture = Fixture::new();
    let inner = zip(&[("manifest.json", manifest(1, "resources", "").as_bytes())]);
    let addon = zip(&[("packs/rp.mcpack", &inner)]);
    let bytes = zip(&[("download/release.mcaddon", &addon)]);
    let report = fixture
        .library()
        .import(&fixture.write("download.zip", &bytes))
        .unwrap();
    assert_eq!(report.imported.len(), 1, "{report:?}");
    assert!(report.rejected.is_empty(), "{report:?}");
}

#[test]
fn addon_import_excludes_system_packs_and_allows_unknown_scope() {
    let fixture = Fixture::new();
    let system = manifest(1, "resources", "")
        .replace("\"header\":{", "\"header\":{\"pack_scope\":\"system\",");
    let unknown = manifest(2, "resources", "")
        .replace("\"header\":{", "\"header\":{\"pack_scope\":\"future\",");
    let archive = zip(&[
        ("one/manifest.json", system.as_bytes()),
        ("two/manifest.json", unknown.as_bytes()),
    ]);
    let report = fixture
        .library()
        .import(&fixture.write("scopes.mcaddon", &archive))
        .unwrap();
    assert_eq!(report.imported.len(), 1);
    assert_eq!(report.imported[0].id, Uuid::from_u128(2));
    assert_eq!(report.rejected.len(), 1);
    assert!(report.rejected[0].contains("system"));
}
