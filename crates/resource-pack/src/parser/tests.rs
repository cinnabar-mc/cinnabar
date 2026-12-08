use std::io::Write;

use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use zip_footer::EOCD_MIN_BYTES;

const PACK_ID: Uuid = Uuid::from_u128(0x11111111_2222_3333_4444_555555555555);
const MODULE_ID: Uuid = Uuid::from_u128(0xaaaaaaaa_bbbb_cccc_dddd_eeeeeeeeeeee);

mod content;

fn manifest(extra: &str) -> String {
    format!(
        r#"{{
            // numeric v2 manifests are admitted
            "format_version": 2,
            "header": {{
                "name": "test // literal",
                "description": "bounded",
                "uuid": "{PACK_ID}",
                "version": [1, 2, 3]
            }},
            "modules": [{{
                "type": "resources",
                "uuid": "{MODULE_ID}",
                "version": [1, 2, 3]
            }}]
            {extra}
        }}"#
    )
}

fn zip_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes) in files {
        writer
            .start_file(*path, SimpleFileOptions::default())
            .expect("start fixture file");
        writer.write_all(bytes).expect("write fixture file");
    }
    writer.finish().expect("finish fixture ZIP").into_inner()
}

fn deflated_zip_file(path: &str, bytes: &[u8]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            path,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .expect("start deflated fixture file");
    writer
        .write_all(bytes)
        .expect("write deflated fixture file");
    writer.finish().expect("finish fixture ZIP").into_inner()
}

/// Builds a version-1 container whose members are packed sequentially.
fn brarchive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&super::BRARCHIVE_MAGIC.to_le_bytes());
    bytes.extend_from_slice(&(files.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&super::BRARCHIVE_VERSION.to_le_bytes());
    let mut content = Vec::new();
    for (name, payload) in files {
        let mut descriptor = [0u8; super::BRARCHIVE_DESCRIPTOR_BYTES];
        descriptor[0] = name.len() as u8;
        descriptor[1..1 + name.len()].copy_from_slice(name.as_bytes());
        descriptor[super::BRARCHIVE_OFFSET_FIELD]
            .copy_from_slice(&(content.len() as u32).to_le_bytes());
        descriptor[super::BRARCHIVE_LENGTH_FIELD]
            .copy_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&descriptor);
        content.extend_from_slice(payload);
    }
    bytes.extend_from_slice(&content);
    bytes
}

fn validate_fixture(bytes: Vec<u8>, selected: &str) -> Result<ValidatedPack, AdmissionError> {
    validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 2, 3]),
        selected,
        bytes,
        None,
        None,
    )
    .map(|(pack, _)| pack)
}
#[test]
fn admits_jsonc_manifest_and_exposes_only_selected_logical_namespace() {
    let manifest = manifest(
        r#", "subpacks": [
            {"folder_name":"low", "name":"Low", "memory_tier":1},
            {"folder_name":"high", "name":"High", "memory_tier":2}
        ] /* a block comment */"#,
    );
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("textures/root.txt", b"root"),
        ("subpacks/low/textures/root.txt", b"low"),
        ("subpacks/high/textures/root.txt", b"high"),
        ("subpacks/high/textures/only.txt", b"only"),
    ]);
    let pack = validate_fixture(archive, "high").expect("valid selected subpack");

    assert_eq!(
        pack.read_file("textures/root.txt")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"high"
    );
    assert_eq!(
        pack.read_file("textures/only.txt")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"only"
    );
    assert!(
        pack.read_file("subpacks/low/textures/root.txt")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        pack.files_under("textures/").as_ref(),
        ["textures/only.txt", "textures/root.txt"]
    );
}
#[test]
fn root_selection_excludes_all_physical_subpacks() {
    let manifest =
        manifest(r#", "subpacks": [{"folder_name":"high", "name":"High", "memory_tier":2}]"#);
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("base.txt", b"root"),
        ("subpacks/high/base.txt", b"high"),
    ]);
    let pack = validate_fixture(archive, "").expect("root selection");
    assert_eq!(
        pack.read_file("base.txt").unwrap().unwrap().as_ref(),
        b"root"
    );
    assert_eq!(pack.files_under("").as_ref(), ["base.txt", "manifest.json"]);
}

#[test]
fn undeclared_server_subpack_names_fall_back_to_root_resources() {
    for extra in [
        "",
        r#", "subpacks": [{"folder_name":"high", "name":"High", "memory_tier":2}]"#,
    ] {
        let manifest = manifest(extra);
        let archive = zip_files(&[
            ("manifest.json", manifest.as_bytes()),
            ("base.txt", b"root"),
            ("subpacks/high/base.txt", b"high"),
            ("subpacks/server label/base.txt", b"undeclared"),
        ]);
        let pack = validate_fixture(archive, "server label").expect("root fallback");
        assert_eq!(pack.sub_pack_name(), "server label");
        assert_eq!(
            pack.read_file("base.txt").unwrap().unwrap().as_ref(),
            b"root"
        );
        assert_eq!(pack.files_under("").as_ref(), ["base.txt", "manifest.json"]);
    }
}

#[test]
fn skips_unsafe_duplicate_and_nonfile_entries_without_dropping_the_pack() {
    let manifest = manifest("");
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_directory("directory/", SimpleFileOptions::default())
        .unwrap();
    writer
        .add_symlink("link", "target", SimpleFileOptions::default())
        .unwrap();
    for (path, bytes) in [
        ("manifest.json", manifest.as_bytes()),
        ("../x", b"x".as_slice()),
        ("Textures/x", b"a"),
        ("textures/X", b"b"),
        ("textures\\win.txt", b"w"),
    ] {
        writer
            .start_file(path, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    let pack = validate_fixture(writer.finish().unwrap().into_inner(), "").expect("lenient pack");
    assert_eq!(
        pack.skipped_entries(),
        3,
        "traversal, symlink, case duplicate"
    );
    assert_eq!(
        pack.read_file("textures/x").unwrap().unwrap().as_ref(),
        b"a"
    );
    assert_eq!(
        pack.read_file("textures/win.txt")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"w"
    );
}

#[test]
fn unwraps_a_single_top_level_folder_holding_the_manifest() {
    let manifest = manifest("");
    let archive = zip_files(&[
        ("pack/manifest.json", manifest.as_bytes()),
        ("pack/texts/en_US.lang", b"a=b"),
        ("stray.txt", b"outside"),
    ]);
    let pack = validate_fixture(archive, "").expect("wrapped pack");
    assert_eq!(
        pack.files_under("").as_ref(),
        ["manifest.json", "texts/en_US.lang"]
    );
}

#[test]
fn expands_pack_optimizer_archives_into_logical_files() {
    let manifest = manifest("");
    let item_texture = br#"{"texture_data":{"soulstudios_tat:guide_book":{"textures":"textures/soulstudios/tat/items/guide_book"}}}"#;
    let texture = b"\x89PNG\r\n\x1a\nfixture";
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        (
            "__brarchive/textures.brarchive",
            &brarchive(&[("item_texture.json", item_texture)]),
        ),
        (
            "__brarchive/textures/soulstudios/tat/items.brarchive",
            &brarchive(&[("guide_book.png", texture)]),
        ),
    ]);
    let pack = validate_fixture(archive, "").expect("optimized pack");
    assert_eq!(
        pack.read_file("textures/item_texture.json")
            .unwrap()
            .unwrap()
            .as_ref(),
        item_texture
    );
    assert_eq!(
        pack.read_file("textures/soulstudios/tat/items/guide_book.png")
            .unwrap()
            .unwrap()
            .as_ref(),
        texture
    );
    assert_eq!(
        pack.files_under("textures/").as_ref(),
        [
            "textures/item_texture.json",
            "textures/soulstudios/tat/items/guide_book.png"
        ]
    );
    assert!(!pack.contains("__brarchive/textures.brarchive"));
    assert_eq!(pack.entry_count(), 5, "three ZIP entries plus two members");
    assert!(matches!(
        pack.read_file_with_limit("textures/soulstudios/tat/items/guide_book.png", 4),
        Err(AdmissionError::FileTooLarge)
    ));
}

#[test]
fn pack_optimizer_archive_content_overrides_loose_files() {
    let manifest = manifest("");
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("textures/item_texture.json", b"loose"),
        (
            "__brarchive/textures.brarchive",
            &brarchive(&[("item_texture.json", b"archived")]),
        ),
    ]);
    let pack = validate_fixture(archive.clone(), "").expect("optimized pack");
    assert_eq!(
        pack.read_file("textures/item_texture.json")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"archived"
    );
    assert_eq!(
        pack.files_under("textures/").as_ref(),
        ["textures/item_texture.json"]
    );

    let mut corrupt = archive;
    let container_record = corrupt
        .windows(4)
        .rposition(|window| window == b"PK\x01\x02")
        .unwrap();
    corrupt[container_record + 16] ^= 1;
    let pack = validate_fixture(corrupt, "").expect("corrupt container");
    assert_eq!(
        pack.read_file("textures/item_texture.json")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"loose",
        "an unreadable container leaves the loose file in place"
    );
}

/// Names the root container expanding into `directory`.
fn brarchive_path(directory: &str) -> String {
    format!("__brarchive/{directory}{}", super::BRARCHIVE_EXTENSION)
}

/// Builds a container whose `members` descriptors share one payload. Names after the first get
/// their index appended.
fn repeated_members(name: &str, members: usize, payload: &[u8]) -> Vec<u8> {
    let mut bytes = super::BRARCHIVE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&(members as u32).to_le_bytes());
    bytes.extend_from_slice(&super::BRARCHIVE_VERSION.to_le_bytes());
    for index in 0..members {
        let name = match index {
            0 => name.to_owned(),
            _ => format!("{name}{index}"),
        };
        let mut descriptor = [0u8; super::BRARCHIVE_DESCRIPTOR_BYTES];
        descriptor[0] = name.len() as u8;
        descriptor[1..1 + name.len()].copy_from_slice(name.as_bytes());
        descriptor[super::BRARCHIVE_LENGTH_FIELD]
            .copy_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&descriptor);
    }
    bytes.extend_from_slice(payload);
    bytes
}

/// Admits a wrapped pack holding one container of [`repeated_members`].
fn admit_repeated_members(
    container: &str,
    name: &str,
    members: usize,
    payload: &[u8],
) -> Result<ValidatedPack, AdmissionError> {
    let path = format!("{container}{}", super::BRARCHIVE_EXTENSION);
    let archive = zip_files(&[
        ("wrapper/manifest.json", manifest("").as_bytes()),
        (&path, &repeated_members(name, members, payload)),
    ]);
    validate_fixture(archive, "")
}

#[test]
fn pack_optimizer_members_and_zip_entries_share_the_stack_entry_limit() {
    let admit = |members| {
        admit_repeated_members("wrapper/__brarchive/textures", "a", members, b"x")
            .map(|pack| pack.entry_count())
    };
    assert_eq!(admit(MAX_ENTRIES_PER_STACK - 2), Ok(MAX_ENTRIES_PER_STACK));
    assert_eq!(
        admit(MAX_ENTRIES_PER_STACK - 1),
        Err(AdmissionError::TooManyStackEntries)
    );
}

#[test]
fn pack_optimizer_deduplicated_members_meet_the_declared_byte_limit() {
    let payload = vec![0; 1024 * 1024];
    let limit = (MAX_DECLARED_BYTES_PER_PACK / payload.len() as u64) as usize;
    let admit = |members| {
        admit_repeated_members("wrapper/__brarchive/textures", "a", members, &payload).map(|_| ())
    };
    assert_eq!(admit(limit - 1), Ok(()));
    assert_eq!(admit(limit + 1), Err(AdmissionError::DeclaredSizeTooLarge));
}

#[test]
fn pack_optimizer_containers_follow_the_first_path_rule() {
    let first = brarchive_path("textures");
    let second = brarchive_path("Textures");
    let archive = zip_files(&[
        ("manifest.json", manifest("").as_bytes()),
        (&first, &repeated_members("a", 1, b"first")),
        (&second, &repeated_members("a", 1, b"second")),
    ]);
    let pack = validate_fixture(archive, "").unwrap();
    assert_eq!(
        pack.read_file("textures/a").unwrap().unwrap().as_ref(),
        b"first"
    );
    assert_eq!(pack.skipped_entries(), 1);
}

#[test]
fn pack_optimizer_colliding_members_keep_the_first() {
    let outer = brarchive_path("textures/ui");
    let nested = format!("textures/{}", brarchive_path("ui"));
    let archive = zip_files(&[
        ("manifest.json", manifest("").as_bytes()),
        (&outer, &repeated_members("a", 1, b"first")),
        (&nested, &repeated_members("A", 1, b"second")),
    ]);
    let pack = validate_fixture(archive, "").unwrap();
    assert_eq!(pack.files_under("textures/").as_ref(), ["textures/ui/a"]);
    assert_eq!(
        pack.read_file("textures/ui/a").unwrap().unwrap().as_ref(),
        b"first"
    );
    assert_eq!((pack.entry_count(), pack.skipped_entries()), (4, 1));
}

#[test]
fn pack_optimizer_members_are_files_of_their_container_directory() {
    let pack = admit_repeated_members("wrapper/__brarchive/textures", "ui/a", 1, b"x").unwrap();
    assert_eq!(pack.files_under("").as_ref(), ["manifest.json"]);
    assert_eq!(pack.skipped_entries(), 1);
}

#[test]
fn pack_optimizer_empty_descriptors_do_not_count_as_entries() {
    let members = MAX_ENTRIES_PER_STACK + 1;
    let mut container = repeated_members("a", members, b"x");
    let table = &mut container[super::BRARCHIVE_HEADER_BYTES..];
    for descriptor in table
        .as_chunks_mut::<{ super::BRARCHIVE_DESCRIPTOR_BYTES }>()
        .0
        .iter_mut()
        .take(members - 1)
    {
        descriptor[super::BRARCHIVE_LENGTH_FIELD].fill(0);
    }
    let path = brarchive_path("textures");
    let archive = zip_files(&[
        ("manifest.json", manifest("").as_bytes()),
        (&path, &container),
    ]);
    let pack = validate_fixture(archive, "").unwrap();
    assert_eq!((pack.entry_count(), pack.skipped_entries()), (3, 0));
    let last = format!("textures/a{}", members - 1);
    assert_eq!(pack.read_file(&last).unwrap().unwrap().as_ref(), b"x");
}

#[test]
fn import_size_limits_apply_to_files_rather_than_containers() {
    assert_eq!(import_file_limit("textures/a.png"), crate::MAX_FILE_BYTES);
    assert_eq!(
        import_file_limit(&brarchive_path("textures")),
        MAX_DECLARED_BYTES_PER_PACK
    );
}

#[test]
fn pack_optimizer_skips_archived_subpack_manifests() {
    let manifest =
        manifest(r#", "subpacks": [{"folder_name":"high", "name":"High", "memory_tier":2}]"#);
    let path = brarchive_path("subpacks/high");
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        (&path, &repeated_members("Manifest.json", 1, b"{}")),
    ]);
    let pack = validate_fixture(archive, "high").expect("loose manifest stays in place");
    assert_eq!(pack.files_under("").as_ref(), ["manifest.json"]);
    assert_eq!(pack.skipped_entries(), 1);
}

#[test]
fn pack_optimizer_stops_verifying_once_members_outgrow_the_stack() {
    let first = brarchive_path("a");
    let rest = brarchive_path("b");
    let padding = vec![0; super::BRARCHIVE_BATCH_BYTES as usize];
    let archive = zip_files(&[
        ("manifest.json", manifest("").as_bytes()),
        (&first, &repeated_members("x", 2, &padding)),
        (&rest, &repeated_members("x", 1, b"never verified")),
    ]);
    let caches = AdmissionCaches::default().after(MAX_ENTRIES_PER_STACK - 4, 0);
    let result = validate_archive_parts_cached(
        PACK_ID,
        "",
        archive,
        None,
        None,
        caches.clone(),
        IdentityPolicy::Manifest(Version([1, 2, 3])),
    );
    assert_eq!(result.map(|_| ()), Err(AdmissionError::TooManyStackEntries));
    let small_blocks = caches.containers.retained_bytes() % (1024 * 1024);
    let tail = repeated_members("x", 2, &padding).len() % (1024 * 1024);
    assert_eq!(small_blocks, tail, "only the first container was decoded");
}

#[test]
fn pack_optimizer_path_limit_applies_to_the_lookup_path() {
    let longest = "d".repeat(super::BRARCHIVE_MAX_PATH_BYTES - "/item.png".len());
    let manifest =
        manifest(r#", "subpacks": [{"folder_name":"high", "name":"High", "memory_tier":2}]"#);
    for (directory, skipped) in [(longest.clone(), 0), (format!("{longest}d"), 1)] {
        for path in [
            format!("wrapper/{}", brarchive_path(&directory)),
            format!("wrapper/subpacks/high/{}", brarchive_path(&directory)),
            format!(
                "wrapper/{}",
                brarchive_path(&format!("subpacks/high/{directory}"))
            ),
        ] {
            let archive = zip_files(&[
                ("wrapper/manifest.json", manifest.as_bytes()),
                (&path, &repeated_members("item.png", 1, b"png")),
            ]);
            let pack = validate_fixture(archive, "high").unwrap();
            assert_eq!(pack.skipped_entries(), skipped);
            assert_eq!(
                pack.contains(&format!("{directory}/item.png")),
                skipped == 0
            );
        }
    }
}

#[test]
fn pack_optimizer_never_decodes_unselected_subpacks() {
    let manifest = manifest(
        r#", "subpacks": [{"folder_name":"low", "name":"Low", "memory_tier":1},
            {"folder_name":"high", "name":"High", "memory_tier":2}]"#,
    );
    let members = repeated_members("a", 1, b"x");
    let nested = format!("subpacks/high/{}", brarchive_path("textures"));
    let rooted = brarchive_path("subpacks/high/ui");
    let folder = brarchive_path("subpacks/high");
    let hidden = brarchive_path("subpacks");
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        (&nested, &members),
        (&rooted, &members),
        (&folder, &members),
        (&hidden, &members),
    ]);
    for (selected, files, retained) in [("low", 1, 0), ("high", 4, 3 * members.len())] {
        let pack = validate_fixture(archive.clone(), selected).unwrap();
        assert_eq!(pack.files_under("").len(), files);
        assert_eq!(pack.containers.retained_bytes(), retained);
        assert_eq!(pack.skipped_entries(), 0);
    }
}

#[test]
fn rejected_packs_stop_before_inflating_containers() {
    let container = repeated_members("a", 1, b"x");
    let path = brarchive_path("textures");
    let archive = zip_files(&[
        ("manifest.json", manifest("").as_bytes()),
        (&path, &container),
    ]);
    let admit_as = |pack_id, entries, declared| {
        let caches = AdmissionCaches::default().after(entries, declared);
        let result = validate_archive_parts_cached(
            pack_id,
            "",
            archive.clone(),
            None,
            None,
            caches.clone(),
            IdentityPolicy::Manifest(Version([1, 2, 3])),
        );
        (result.map(|_| ()), caches.containers.retained_bytes())
    };
    let admit = |entries, declared| admit_as(PACK_ID, entries, declared);
    let (mismatched, retained) = admit_as(MODULE_ID, 0, 0);
    assert!(mismatched.is_err());
    assert_eq!(retained, 0);
    assert_eq!(
        admit(0, MAX_DECLARED_BYTES_PER_STACK - 1),
        (Err(AdmissionError::StackDeclaredSizeTooLarge), 0)
    );
    assert_eq!(
        admit(MAX_ENTRIES_PER_STACK - 1, 0),
        (Err(AdmissionError::TooManyStackEntries), 0)
    );
    assert_eq!(admit(0, 0), (Ok(()), container.len()));

    let subpack =
        manifest(r#", "subpacks": [{"folder_name":"high", "name":"High", "memory_tier":2}]"#);
    let archive = zip_files(&[
        ("manifest.json", subpack.as_bytes()),
        ("subpacks/high/manifest.json", b"{}"),
        (&path, &container),
    ]);
    let caches = AdmissionCaches::default();
    let result = validate_archive_parts_cached(
        PACK_ID,
        "high",
        archive,
        None,
        None,
        caches.clone(),
        IdentityPolicy::Manifest(Version([1, 2, 3])),
    );
    assert_eq!(result.map(|_| ()), Err(AdmissionError::InvalidSubpack));
    assert_eq!(caches.containers.retained_bytes(), 0);
}

#[test]
fn pack_optimizer_containers_outside_the_pack_root_never_replace_root_files() {
    for name in ["manifest.json", "MANIFEST.JSON", "contents.json"] {
        let pack = admit_repeated_members("__brarchive/wrapper", name, 1, b"replaced")
            .expect("loose manifest stays in place");
        assert_eq!(pack.files_under("").as_ref(), ["manifest.json"]);
        assert_eq!(pack.skipped_entries(), 1);
    }
}

#[test]
fn pack_optimizer_expands_wrapped_and_subpack_archives() {
    let manifest =
        manifest(r#", "subpacks": [{"folder_name":"high", "name":"High", "memory_tier":2}]"#);
    let archive = zip_files(&[
        ("wrapper/manifest.json", manifest.as_bytes()),
        (
            "wrapper/__brarchive/textures.brarchive",
            &brarchive(&[("root.txt", b"root")]),
        ),
        (
            "wrapper/subpacks/high/__brarchive/textures.brarchive",
            &brarchive(&[("root.txt", b"high")]),
        ),
    ]);
    let pack = validate_fixture(archive, "high").expect("wrapped optimized pack");
    assert_eq!(
        pack.read_file("textures/root.txt")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"high"
    );
    assert_eq!(
        pack.files_under("").as_ref(),
        ["manifest.json", "textures/root.txt"]
    );
}

#[test]
fn pack_optimizer_skips_unsafe_out_of_bounds_and_malformed_containers() {
    let manifest = manifest("");
    let unsafe_members = brarchive(&[("../escape.txt", b"x"), ("ok.txt", b"ok")]);
    let mut out_of_bounds = brarchive(&[("lost.txt", b"lost")]);
    out_of_bounds[super::BRARCHIVE_HEADER_BYTES..][super::BRARCHIVE_LENGTH_FIELD]
        .copy_from_slice(&u32::MAX.to_le_bytes());
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("__brarchive/textures.brarchive", &unsafe_members),
        ("__brarchive/models.brarchive", &out_of_bounds),
        ("__brarchive/sounds.brarchive", b"short"),
    ]);
    let pack = validate_fixture(archive, "").expect("pack survives odd containers");
    assert_eq!(pack.skipped_entries(), 3);
    assert!(pack.read_file("textures/escape.txt").unwrap().is_none());
    assert_eq!(
        pack.read_file("textures/ok.txt").unwrap().unwrap().as_ref(),
        b"ok"
    );
    assert_eq!(pack.files_under("textures/").as_ref(), ["textures/ok.txt"]);
}

#[test]
fn pack_optimizer_reads_deduplicated_member_ranges() {
    let manifest = manifest("");
    let mut container = Vec::new();
    container.extend_from_slice(&super::BRARCHIVE_MAGIC.to_le_bytes());
    container.extend_from_slice(&2u32.to_le_bytes());
    container.extend_from_slice(&super::BRARCHIVE_VERSION.to_le_bytes());
    for name in ["a.txt", "b.txt"] {
        let mut descriptor = [0u8; super::BRARCHIVE_DESCRIPTOR_BYTES];
        descriptor[0] = name.len() as u8;
        descriptor[1..1 + name.len()].copy_from_slice(name.as_bytes());
        descriptor[super::BRARCHIVE_OFFSET_FIELD].copy_from_slice(&0u32.to_le_bytes());
        descriptor[super::BRARCHIVE_LENGTH_FIELD].copy_from_slice(&6u32.to_le_bytes());
        container.extend_from_slice(&descriptor);
    }
    container.extend_from_slice(b"shared");
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("__brarchive/texts.brarchive", &container),
    ]);
    let pack = validate_fixture(archive, "").expect("deduplicated container");
    assert_eq!(
        pack.read_file("texts/a.txt").unwrap().unwrap().as_ref(),
        b"shared"
    );
    assert_eq!(
        pack.read_file("texts/b.txt").unwrap().unwrap().as_ref(),
        b"shared"
    );
}

#[test]
fn pack_optimizer_decrypts_archived_members_with_contents_keys() {
    const PACK_KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    const FILE_KEY: &str = "abcdefghijklmnopqrstuvwxyz012345";
    for listed in ["textures/item_texture.json", "textures/Item_Texture.json"] {
        let index = format!(r#"{{"content":[{{"path":"{listed}","key":"{FILE_KEY}"}}]}}"#);
        let mut contents = vec![0u8; 256];
        let mut body = index.into_bytes();
        crate::crypto::tests::encrypt(PACK_KEY, &mut body);
        contents.extend_from_slice(&body);
        let mut archived = b"{\"texture_data\":{}}".to_vec();
        crate::crypto::tests::encrypt(FILE_KEY.as_bytes(), &mut archived);
        let manifest = manifest("");
        let archive = zip_files(&[
            ("manifest.json", manifest.as_bytes()),
            ("contents.json", &contents),
            ("textures/Item_Texture.json", b"loose"),
            (
                &brarchive_path("textures"),
                &repeated_members("item_texture.json", 1, &archived),
            ),
        ]);
        let (pack, _) = validate_archive_parts(
            PACK_ID,
            crate::manifest::Version([1, 2, 3]),
            "",
            archive,
            ContentKey::new(PACK_KEY),
            None,
        )
        .unwrap();
        assert_eq!(
            pack.read_file("textures/item_texture.json")
                .unwrap()
                .unwrap()
                .as_ref(),
            b"{\"texture_data\":{}}"
        );
        assert_eq!(
            pack.files_under("textures/").as_ref(),
            ["textures/Item_Texture.json"],
            "an override keeps the listed path but uses the archived path's key"
        );
        assert_eq!(pack.entry_count(), 4, "an override adds no entry");
    }
}

#[test]
fn pack_optimizer_inflates_a_shared_container_once_for_all_members() {
    let container = brarchive(&[("a.png", b"aaaa"), ("b.png", b"bbbb")]);
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes, deflated) in [
        ("manifest.json", manifest("").into_bytes(), false),
        ("__brarchive/textures.brarchive", container, true),
    ] {
        let options = if deflated {
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)
        } else {
            SimpleFileOptions::default()
        };
        writer
            .start_file(path, options)
            .expect("start fixture file");
        writer.write_all(&bytes).expect("write fixture file");
    }
    let archive = writer.finish().expect("finish fixture ZIP").into_inner();
    let pack = validate_fixture(archive, "").unwrap();
    let shared = pack
        .entry("textures/a.png")
        .and_then(|entry| entry.member.as_ref())
        .map(|member| Arc::clone(&member.container.blocks[0]))
        .expect("archived member");
    let reads = || shared.reads.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(reads(), 1, "admission verifies the container");
    assert_eq!(
        pack.read_file("textures/a.png").unwrap().unwrap().as_ref(),
        b"aaaa"
    );
    assert_eq!(reads(), 1);
    assert_eq!(
        pack.read_file("textures/b.png").unwrap().unwrap().as_ref(),
        b"bbbb"
    );
    assert_eq!(reads(), 1);
    let containers = Arc::clone(&pack.containers);
    assert_ne!(containers.retained_bytes(), 0);
    let stack = crate::ValidatedPackStack {
        packs: Box::new([pack]),
        rejections: Box::default(),
        fingerprint: Default::default(),
    };
    drop(stack.take_cached_reads());
    assert_eq!(containers.retained_bytes(), 0);
}

#[test]
fn pack_optimizer_skips_non_ascii_archive_like_names_without_panicking() {
    let archive = zip_files(&[
        ("manifest.json", manifest("").as_bytes()),
        ("__brarchive/é123456789", b"loose"),
    ]);
    let pack = validate_fixture(archive, "").unwrap();
    assert_eq!(
        pack.read_file("__brarchive/é123456789")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"loose"
    );
}

#[test]
fn pack_optimizer_skips_members_with_invalid_or_oversized_paths() {
    let escape = brarchive(&[("item.png", b"png")]);
    let longest = "d".repeat(super::BRARCHIVE_MAX_PATH_BYTES - "/item.png".len());
    let archive = zip_files(&[
        ("manifest.json", manifest("").as_bytes()),
        (
            &format!("__brarchive/.{}", super::BRARCHIVE_EXTENSION),
            &escape,
        ),
        (
            &format!("__brarchive/{longest}{}", super::BRARCHIVE_EXTENSION),
            &escape,
        ),
        (
            &format!("__brarchive/{longest}d{}", super::BRARCHIVE_EXTENSION),
            &escape,
        ),
        ("__brarchive/...brarchive", &escape),
        ("__brarchive/foo/.brarchive", &escape),
    ]);
    let pack = validate_fixture(archive, "").unwrap();
    assert!(!pack.contains("../item.png"));
    assert!(!pack.contains("foo//item.png"));
    assert_eq!(
        pack.files_under("").as_ref(),
        [format!("{longest}/item.png").as_str(), "manifest.json"]
    );
    assert_eq!(pack.skipped_entries(), 4);
}

#[test]
fn rejects_zip64_sentinel_before_zip_parser_allocation() {
    let manifest = manifest("");
    let mut archive = zip_files(&[("manifest.json", manifest.as_bytes())]);
    let eocd = archive
        .windows(4)
        .rposition(|window| window == b"PK\x05\x06")
        .unwrap();
    archive[eocd + 10..eocd + 12].copy_from_slice(&u16::MAX.to_le_bytes());
    assert_eq!(
        preflight_eocd(&archive),
        Err(AdmissionError::UnsupportedZip64)
    );
}
#[test]
fn skips_zip_encrypted_and_unsupported_codec_entries() {
    let manifest = manifest("");
    let original = zip_files(&[("manifest.json", manifest.as_bytes()), ("a.txt", b"a")]);
    let second = |needle: &[u8]| {
        original
            .windows(4)
            .enumerate()
            .filter(|(_, window)| *window == needle)
            .nth(1)
            .unwrap()
            .0
    };
    let (local, central) = (second(b"PK\x03\x04"), second(b"PK\x01\x02"));

    let mut encrypted = original.clone();
    encrypted[local + 6..local + 8].copy_from_slice(&1u16.to_le_bytes());
    encrypted[central + 8..central + 10].copy_from_slice(&1u16.to_le_bytes());
    let mut unsupported = original.clone();
    unsupported[local + 8..local + 10].copy_from_slice(&12u16.to_le_bytes());
    unsupported[central + 10..central + 12].copy_from_slice(&12u16.to_le_bytes());
    for archive in [encrypted, unsupported] {
        let pack = validate_fixture(archive, "").expect("pack survives one bad entry");
        assert_eq!(pack.skipped_entries(), 1);
        assert!(pack.read_file("a.txt").unwrap().is_none());
    }
}

#[test]
fn plaintext_archives_with_advertised_keys_keep_root_and_wrapped_resources() {
    const PACK_KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    for format in [1, 2] {
        let manifest = manifest("").replace(
            "\"format_version\": 2",
            &format!("\"format_version\": {format}"),
        );
        for prefix in ["", "wrapped/", "./wrapped\\"] {
            let manifest_path = format!("{prefix}manifest.json");
            let asset_path = format!("{prefix}texts/en_US.lang");
            let archive = zip_files(&[
                (&manifest_path, manifest.as_bytes()),
                (&asset_path, b"fixture.name=Plain resource"),
                ("../outside.txt", b"outside"),
            ]);
            let (pack, _) = validate_archive_parts(
                PACK_ID,
                crate::manifest::Version([1, 2, 3]),
                "",
                archive,
                ContentKey::new(PACK_KEY),
                None,
            )
            .expect("plaintext resource pack with an advertised key");
            assert_eq!(
                pack.read_file("texts/en_US.lang").unwrap().as_deref(),
                Some(b"fixture.name=Plain resource".as_slice()),
            );
            assert!(pack.read_file("outside.txt").unwrap().is_none());
            assert_eq!(pack.skipped_entries(), 1);
        }
    }
}

#[test]
fn encrypted_pack_decrypts_listed_files_and_keeps_plaintext_despite_key() {
    const PACK_KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    const FILE_KEY: &str = "abcdefghijklmnopqrstuvwxyz012345";
    let index = format!(
        r#"{{"content":[{{"path":"texts/en_US.lang","key":"{FILE_KEY}"}},{{"path":"plain.json","key":"{FILE_KEY}"}}]}}"#
    );
    let mut contents = vec![0u8; 256];
    let mut body = index.into_bytes();
    crate::crypto::tests::encrypt(PACK_KEY, &mut body);
    contents.extend_from_slice(&body);
    let mut lang = b"a=secret".to_vec();
    crate::crypto::tests::encrypt(FILE_KEY.as_bytes(), &mut lang);
    let manifest = manifest("");
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("contents.json", &contents),
        ("texts/en_US.lang", &lang),
        ("plain.json", b"{\"a\": 1}"),
    ]);
    let key = ContentKey::new(PACK_KEY);
    let (pack, _) = validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 2, 3]),
        "",
        archive.clone(),
        key,
        None,
    )
    .unwrap();
    assert_eq!(
        pack.read_file("texts/en_US.lang")
            .unwrap()
            .unwrap()
            .as_ref(),
        b"a=secret"
    );
    assert_eq!(
        pack.read_file("plain.json").unwrap().unwrap().as_ref(),
        b"{\"a\": 1}"
    );
    assert!(!format!("{pack:?}").contains(FILE_KEY));

    let wrong = ContentKey::new(b"vutsrqponmlkjihgfedcba9876543210");
    assert_eq!(
        validate_archive_parts(
            PACK_ID,
            crate::manifest::Version([1, 2, 3]),
            "",
            archive,
            wrong,
            None
        )
        .unwrap_err(),
        AdmissionError::MalformedContentsIndex
    );
}

// A plaintext JSON listed with a key must stay readable even when its value tree is too large to
// build: the syntax probe that picks plaintext over decrypted bytes builds no tree.
#[test]
fn keyed_plaintext_json_too_large_for_a_value_tree_is_still_read_as_plaintext() {
    const PACK_KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    const FILE_KEY: &str = "abcdefghijklmnopqrstuvwxyz012345";
    let index = format!(r#"{{"content":[{{"path":"dense.json","key":"{FILE_KEY}"}}]}}"#);
    let mut contents = vec![0u8; 256];
    let mut body = index.into_bytes();
    crate::crypto::tests::encrypt(PACK_KEY, &mut body);
    contents.extend_from_slice(&body);
    let mut dense = b"[".to_vec();
    for _ in 0..1_200_000 {
        dense.extend_from_slice(br#"{"":0},"#);
    }
    dense.extend_from_slice(b"0]");
    assert!(pack_json::parse_jsonc::<serde_json::Value>(&dense).is_err());
    let manifest = manifest("");
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("contents.json", &contents),
        ("dense.json", &dense),
    ]);
    let (pack, _) = validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 2, 3]),
        "",
        archive,
        ContentKey::new(PACK_KEY),
        None,
    )
    .unwrap();
    assert_eq!(
        pack.read_file("dense.json").unwrap().unwrap().as_ref(),
        dense.as_slice()
    );
}

#[test]
fn local_plaintext_archive_with_advertised_key_reads_stored_resources() {
    let Some(path) = std::env::var_os("CINNABAR_PLAINTEXT_PACK_FIXTURE") else {
        eprintln!(
            "skipping local_plaintext_archive_with_advertised_key_reads_stored_resources: missing CINNABAR_PLAINTEXT_PACK_FIXTURE archive"
        );
        return;
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "skipping local_plaintext_archive_with_advertised_key_reads_stored_resources: missing CINNABAR_PLAINTEXT_PACK_FIXTURE archive"
            );
            return;
        }
        Err(error) => panic!("read plaintext archive fixture: {error}"),
    };
    let mut zip = ZipArchive::new(Cursor::new(&bytes)).expect("fixture ZIP");
    let manifest_index = (0..zip.len())
        .find(|index| {
            let file = zip.by_index(*index).unwrap();
            canonical_path(file.name_raw())
                .is_some_and(|path| MANIFEST_NAMES.contains(&path.rsplit('/').next().unwrap()))
        })
        .expect("fixture manifest");
    let manifest_path = canonical_path(zip.by_index(manifest_index).unwrap().name_raw()).unwrap();
    let root = manifest_path
        .rsplit_once('/')
        .map_or("", |(prefix, _)| &manifest_path[..prefix.len() + 1]);
    let manifest: serde_json::Value =
        serde_json::from_reader(zip.by_index(manifest_index).unwrap()).unwrap();
    let id = manifest["header"]["uuid"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let version = crate::manifest::Version::from_value(&manifest["header"]["version"]).unwrap();
    let (pack, _) = validate_archive_parts(
        id,
        version,
        "",
        bytes.clone(),
        ContentKey::new(b"0123456789abcdefghijklmnopqrstuv"),
        None,
    )
    .expect("keyed plaintext fixture admission");
    let mut compared = 0;
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        if file.is_dir() {
            continue;
        }
        let Some(path) = canonical_path(file.name_raw()) else {
            continue;
        };
        let Some(logical) = path.strip_prefix(root) else {
            continue;
        };
        assert_ne!(
            logical, "contents.json",
            "fixture must have no encryption index"
        );
        let Some(actual) = pack.read_file(logical).unwrap() else {
            continue;
        };
        let mut stored = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut stored).unwrap();
        assert!(
            actual.as_ref() == stored.as_slice(),
            "fixture resource differs from stored bytes"
        );
        compared += 1;
    }
    assert!(
        compared > 1,
        "fixture must contain resources beyond its manifest"
    );
}

#[test]
fn advertised_key_does_not_bypass_bad_indexes_or_manifests() {
    const PACK_KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let manifest = manifest("");
    for prefix in ["", "wrapped/"] {
        let manifest_path = format!("{prefix}manifest.json");
        let contents_path = format!("{prefix}contents.json");
        let archive = zip_files(&[
            (&manifest_path, manifest.as_bytes()),
            (&contents_path, b"not an index"),
        ]);
        assert_eq!(
            validate_archive_parts(
                PACK_ID,
                crate::manifest::Version([1, 2, 3]),
                "",
                archive,
                ContentKey::new(PACK_KEY),
                None
            )
            .unwrap_err(),
            AdmissionError::MalformedContentsIndex,
        );
        let archive = zip_files(&[(&manifest_path, b"not a manifest")]);
        assert_eq!(
            validate_archive_parts(
                PACK_ID,
                crate::manifest::Version([1, 2, 3]),
                "",
                archive,
                ContentKey::new(PACK_KEY),
                None
            )
            .unwrap_err(),
            AdmissionError::MalformedManifest,
        );
    }
}

#[test]
fn unusable_contents_index_is_not_treated_as_plaintext() {
    let manifest = manifest("");
    let mut archive = zip_files(&[
        ("wrapped/manifest.json", manifest.as_bytes()),
        ("./wrapped\\contents.json", b"{}"),
    ]);
    let central = archive
        .windows(4)
        .enumerate()
        .filter(|(_, window)| *window == b"PK\x01\x02")
        .nth(1)
        .unwrap()
        .0;
    archive[central + 8..central + 10].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        validate_archive_parts(
            PACK_ID,
            crate::manifest::Version([1, 2, 3]),
            "",
            archive,
            ContentKey::new(b"0123456789abcdefghijklmnopqrstuv"),
            None
        )
        .unwrap_err(),
        AdmissionError::MissingContentsIndex,
    );
}

#[test]
fn rejects_malformed_jsonc_and_multiple_json_values() {
    for body in [
        br#"{"format_version":2 /* unterminated"#.as_slice(),
        br#"{} {}"#.as_slice(),
    ] {
        let archive = zip_files(&[("manifest.json", body)]);
        assert_eq!(
            validate_fixture(archive, "").unwrap_err(),
            AdmissionError::MalformedManifest
        );
    }
}

#[test]
fn admits_legacy_encoded_manifest_comments() {
    for comment in [b"// \xff\n".as_slice(), b"/* \xff */".as_slice()] {
        let mut body = comment.to_vec();
        body.extend_from_slice(manifest("").as_bytes());
        let archive = zip_files(&[("manifest.json", &body)]);
        validate_fixture(archive, "").expect("valid manifest with a Latin-1 comment");
    }
}

#[test]
fn manifest_read_is_bounded_by_its_forged_declared_size() {
    let body = manifest("");
    let mut archive = deflated_zip_file("manifest.json", body.as_bytes());
    let local = archive
        .windows(4)
        .position(|window| window == b"PK\x03\x04")
        .unwrap();
    let central = archive
        .windows(4)
        .position(|window| window == b"PK\x01\x02")
        .unwrap();
    archive[local + 22..local + 26].copy_from_slice(&1u32.to_le_bytes());
    archive[central + 24..central + 28].copy_from_slice(&1u32.to_le_bytes());

    assert_eq!(
        validate_fixture(archive, "").unwrap_err(),
        AdmissionError::InvalidFileData
    );
}

#[test]
fn admits_public_reference_scale_entry_count() {
    const REFERENCE_ENTRY_COUNT: usize = 17_805;
    let manifest = manifest("");
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("manifest.json", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    for index in 1..REFERENCE_ENTRY_COUNT {
        writer
            .start_file(
                format!("textures/generated/{index:05}.txt"),
                SimpleFileOptions::default(),
            )
            .unwrap();
    }
    let archive = writer.finish().unwrap().into_inner();
    let pack = validate_fixture(archive, "").expect("reference-scale central directory");
    assert_eq!(pack.entry_count(), REFERENCE_ENTRY_COUNT);
}

#[test]
fn maximum_entry_subpack_overlay_uses_bounded_key_index() {
    let manifest =
        manifest(r#", "subpacks": [{"folder_name":"high", "name":"High", "memory_tier":2}]"#);
    let common = format!("assets/{}/", "a".repeat(420));
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("manifest.json", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    for index in 0..16_383 {
        writer
            .start_file(
                format!("{common}{index:05}.txt"),
                SimpleFileOptions::default(),
            )
            .unwrap();
    }
    for index in 0..16_384 {
        writer
            .start_file(
                format!("subpacks/high/{common}{index:05}.txt"),
                SimpleFileOptions::default(),
            )
            .unwrap();
    }
    let archive = writer.finish().unwrap().into_inner();
    let pack = validate_fixture(archive, "high").expect("maximum-entry selected subpack");
    assert_eq!(pack.entry_count(), MAX_ENTRIES_PER_PACK);
    assert_eq!(pack.files_under("assets/").len(), 16_384);
}

#[test]
fn errors_never_include_manifest_or_path_data() {
    let secret = "attacker-secret-marker";
    let archive = zip_files(&[("manifest.json", secret.as_bytes())]);
    let error = validate_fixture(archive, "").unwrap_err();
    assert!(!error.to_string().contains(secret));
    assert!(!format!("{error:?}").contains(secret));
}

#[test]
fn review_zip_comment_can_contain_an_eocd_signature() {
    let mut archive = zip_files(&[("manifest.json", manifest("").as_bytes())]);
    let footer = archive.len() - EOCD_MIN_BYTES;
    archive[footer + 20..footer + 22].copy_from_slice(&24_u16.to_le_bytes());
    archive.extend_from_slice(b"PK\x05\x06");
    archive.extend_from_slice(&[0; 20]);
    assert!(preflight_eocd(&archive).is_ok());
    assert!(validate_fixture(archive.clone(), "").is_ok());
    let fake = footer + EOCD_MIN_BYTES;
    archive[fake + 20..fake + 22].copy_from_slice(&2_u16.to_le_bytes());
    assert!(preflight_eocd(&archive).is_ok());
}

#[test]
fn review_wrapped_legacy_manifests_and_subpack_protection() {
    let text = manifest(r#", "subpacks":[{"folder_name":"high","name":"High","memory_tier":1}]"#);
    let wrapped = zip_files(&[
        ("wrapper/pack_manifest.json", text.as_bytes()),
        ("wrapper/test.txt", b"fixture"),
    ]);
    assert!(validate_fixture(wrapped, "").is_ok());
    let shadowed = zip_files(&[
        ("pack_manifest.json", text.as_bytes()),
        ("subpacks/high/pack_manifest.json", text.as_bytes()),
    ]);
    assert!(matches!(
        validate_fixture(shadowed, "high"),
        Err(AdmissionError::InvalidSubpack)
    ));
}
