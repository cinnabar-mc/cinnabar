//! Admission and reads for packs the server advertises a content key for.

use super::*;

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
    let contents = crate::crypto::tests::encrypted_index(PACK_KEY, index.as_bytes());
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
    let contents = crate::crypto::tests::encrypted_index(PACK_KEY, index.as_bytes());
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
fn wrapped_plaintext_archive_ignores_index_outside_its_root() {
    let manifest = manifest("");
    let archive = zip_files(&[
        ("bundle/contents.json", b"not an index"),
        ("bundle/CONTENTS.JSON", b"also not an index"),
        ("bundle/docs/contents.json", b"first ZIP entry"),
        ("Bundle/docs/contents.json", b"duplicate ZIP entry"),
        ("Bundle/manifest.json", manifest.as_bytes()),
        ("Bundle/texts/en_US.lang", b"fixture.name=Plain resource"),
    ]);
    let (unkeyed, _) = validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 2, 3]),
        "",
        archive.clone(),
        None,
        None,
    )
    .unwrap();
    let (pack, _) = validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 2, 3]),
        "",
        archive,
        ContentKey::new(b"0123456789abcdefghijklmnopqrstuv"),
        None,
    )
    .unwrap();
    assert_eq!(pack.skipped_entries(), 2);
    assert_eq!(pack.compile_identity(), unkeyed.compile_identity());
    assert!(pack.read_file("contents.json").unwrap().is_none());
    assert!(pack.read_file("docs/contents.json").unwrap().is_none());
    assert_eq!(
        pack.read_file("texts/en_US.lang").unwrap().as_deref(),
        Some(b"fixture.name=Plain resource".as_slice()),
    );
}

#[test]
fn plaintext_index_trims_file_keys_without_truncating_them() {
    const FILE_KEY: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz012345";
    let manifest = manifest("");
    let index = br#"{"content":[
        {"path":"texts/en_US.lang","key":" abcdefghijklmnopqrstuvwxyz012345"},
        {"path":"plain.txt","key":"abcdefghijklmnopqrstuvwxyz012345extra"}
    ]}"#;
    let mut lang = b"fixture.name=Readable".to_vec();
    crate::crypto::tests::encrypt(FILE_KEY, &mut lang);
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("contents.json", index),
        ("texts/en_US.lang", &lang),
        ("plain.txt", b"read as stored"),
    ]);
    let (pack, _) = validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 2, 3]),
        "",
        archive,
        ContentKey::new(b"0123456789abcdefghijklmnopqrstuv"),
        None,
    )
    .unwrap();
    assert_eq!(
        pack.read_file("texts/en_US.lang").unwrap().as_deref(),
        Some(b"fixture.name=Readable".as_slice()),
    );
    assert_eq!(
        pack.read_file("plain.txt").unwrap().as_deref(),
        Some(b"read as stored".as_slice()),
    );
}

#[test]
fn unusable_contents_index_is_not_treated_as_plaintext() {
    let manifest = manifest("");
    let mut archive = zip_files(&[
        ("wrapped/manifest.json", manifest.as_bytes()),
        ("./wrapped\\contents.json", b"{}"),
    ]);
    mark_zip_member_unreadable(&mut archive, 1);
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

/// Sets the ZIP encryption flag, which makes a member unusable for content decryption.
fn mark_zip_member_unreadable(archive: &mut [u8], member: usize) {
    let central = archive
        .windows(4)
        .enumerate()
        .filter(|(_, window)| *window == b"PK\x01\x02")
        .nth(member)
        .unwrap()
        .0;
    archive[central + 8..central + 10].copy_from_slice(&1u16.to_le_bytes());
}

#[test]
fn wrapped_archive_finds_mixed_case_index_and_only_mounts_selected_keys() {
    use crate::crypto::tests::{encrypt, encrypted_index};

    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    const SUBPACK_KEY: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz012345";
    let manifest = manifest(
        r#", "subpacks": [
            {"folder_name":"low","name":"Low","memory_tier":1},
            {"folder_name":"high","name":"High","memory_tier":2}
        ]"#,
    );
    let index = encrypted_index(
        KEY,
        br#"{"content":[
            {"path":"root.txt","key":"0123456789abcdefghijklmnopqrstuv"},
            {"path":"subpacks/high/texts/entry.txt","key":"0123456789abcdefghijklmnopqrstuv"}
        ]}"#,
    );
    let high = encrypted_index(
        KEY,
        br#"{"content":null,"content":[
            null, 7, ["not a row"], {"path":false,"key":"abcdefghijklmnopqrstuvwxyz012345"},
            {"path":"stored.txt","key":"abcdefghijklmnopqrstuvwxyz012345","key":null},
            {"path":"stored.txt","key":42},
            {"path":"ignored.txt","path":"./texts\\entry.txt",
             "key":"0123456789abcdefghijklmnopqrstuv","key":"abcdefghijklmnopqrstuvwxyz012345"}
        ]}"#,
    );
    let mut root_data = b"root file".to_vec();
    encrypt(KEY, &mut root_data);
    let mut high_data = b"selected file".to_vec();
    encrypt(SUBPACK_KEY, &mut high_data);
    let archive = zip_files(&[
        ("WRAPPED/contents.json", b"malformed"),
        ("WRAPPED/subpacks/high/contents.json", b"malformed"),
        ("wrapped/manifest.json", manifest.as_bytes()),
        ("./wrapped\\Contents.JSON", &index),
        ("wrapped/root.txt", &root_data),
        ("wrapped/subpacks/high/CONTENTS.json", &high),
        ("wrapped/subpacks/high/texts/entry.txt", &high_data),
        ("wrapped/subpacks/high/stored.txt", b"stored file"),
        ("wrapped/subpacks/low/contents.json", b"malformed"),
        ("wrapped/subpacks/low/hidden.txt", b"unselected file"),
    ]);
    let (pack, _) = validate_archive_parts(
        PACK_ID,
        crate::manifest::Version([1, 2, 3]),
        "high",
        archive,
        ContentKey::new(KEY),
        None,
    )
    .unwrap();
    assert_eq!(pack.skipped_entries(), 2);
    for (path, expected) in [
        ("root.txt", b"root file".as_slice()),
        ("texts/entry.txt", b"selected file"),
        ("stored.txt", b"stored file"),
    ] {
        assert_eq!(pack.read_file(path).unwrap().as_deref(), Some(expected));
    }
    assert!(pack.read_file("hidden.txt").unwrap().is_none());
}

#[test]
fn case_only_subpack_sibling_cannot_shadow_selected_files_or_index() {
    use crate::crypto::tests::{encrypt, encrypted_index};

    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let manifest = manifest(
        r#", "subpacks": [
            {"folder_name":"high","name":"Selected","memory_tier":1},
            {"folder_name":"High","name":"Sibling","memory_tier":1}
        ]"#,
    );
    let index = encrypted_index(
        KEY,
        br#"{"content":[{"path":"shared.txt","key":"0123456789abcdefghijklmnopqrstuv"}]}"#,
    );
    let mut data = b"selected file".to_vec();
    encrypt(KEY, &mut data);
    for with_index in [false, true] {
        let mut files = vec![
            ("wrapper/manifest.json", manifest.as_bytes()),
            ("wrapper/subpacks/High/contents.json", b"malformed"),
            ("wrapper/subpacks/High/shared.txt", b"unselected file"),
        ];
        if with_index {
            files.push(("wrapper/subpacks/high/CONTENTS.JSON", &index));
            files.push(("wrapper/subpacks/high/shared.txt", &data));
        } else {
            files.push(("wrapper/subpacks/high/shared.txt", b"selected file"));
        }
        let (pack, _) = validate_archive_parts(
            PACK_ID,
            Version([1, 2, 3]),
            "high",
            zip_files(&files),
            ContentKey::new(KEY),
            None,
        )
        .unwrap();
        assert_eq!(
            pack.read_file("shared.txt").unwrap().as_deref(),
            Some(b"selected file".as_slice())
        );
        assert_eq!(
            pack.read_file("contents.json").unwrap().is_some(),
            with_index
        );
    }
}

#[test]
fn unkeyed_subpack_keeps_the_first_loose_file_across_folder_spellings() {
    let manifest =
        manifest(r#", "subpacks":[{"folder_name":"high","name":"High","memory_tier":1}]"#);
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("subpacks/High/data.txt", b"first"),
        ("subpacks/high/data.txt", b"second"),
        ("subpacks/High/only.txt", b"alias"),
    ]);
    let pack = validate_fixture(archive, "high").unwrap();
    assert_eq!(pack.skipped_entries(), 1);
    assert_eq!(
        pack.read_file("data.txt").unwrap().as_deref(),
        Some(b"first".as_slice())
    );
    assert_eq!(
        pack.read_file("only.txt").unwrap().as_deref(),
        Some(b"alias".as_slice())
    );
}

#[test]
fn selected_subpack_reads_index_across_folder_spellings() {
    use crate::crypto::tests::{encrypt, encrypted_index};

    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let manifest =
        manifest(r#", "subpacks":[{"folder_name":"high","name":"High","memory_tier":1}]"#);
    let index = encrypted_index(
        KEY,
        br#"{"content":[{"path":"data.txt","key":"0123456789abcdefghijklmnopqrstuv"}]}"#,
    );
    let mut data = b"selected file".to_vec();
    encrypt(KEY, &mut data);
    let container = optimizer_fixture(&[("CoNTENTS.JSON", &index)]);
    let container_path = brarchive_path("subpacks/High");
    for index_entry in [
        ("subpacks/High/CoNTENTS.JSON", index.as_slice()),
        (container_path.as_str(), container.as_slice()),
    ] {
        let archive = zip_files(&[
            ("manifest.json", manifest.as_bytes()),
            index_entry,
            ("subpacks/High/Data.txt", b"shadowed"),
            ("subpacks/high/data.txt", &data),
        ]);
        let (pack, _) = validate_archive_parts(
            PACK_ID,
            Version([1, 2, 3]),
            "high",
            archive,
            ContentKey::new(KEY),
            None,
        )
        .unwrap();
        assert_eq!(
            pack.read_file("data.txt").unwrap().as_deref(),
            Some(b"selected file".as_slice())
        );
        assert_eq!(
            pack.read_file("contents.json").unwrap().as_deref(),
            Some(index.as_slice())
        );
    }
}

#[test]
fn selected_subpack_rejects_bad_index_across_folder_spellings() {
    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let manifest =
        manifest(r#", "subpacks":[{"folder_name":"high","name":"High","memory_tier":1}]"#);
    let archive = zip_files(&[
        ("manifest.json", manifest.as_bytes()),
        ("subpacks/High/CoNTENTS.JSON", b"malformed"),
        ("subpacks/high/data.txt", b"data"),
    ]);
    let mut unreadable = archive.clone();
    mark_zip_member_unreadable(&mut unreadable, 1);
    for (archive, expected) in [
        (archive, AdmissionError::MalformedContentsIndex),
        (unreadable, AdmissionError::MissingContentsIndex),
    ] {
        assert_eq!(
            validate_archive_parts(
                PACK_ID,
                Version([1, 2, 3]),
                "high",
                archive,
                ContentKey::new(KEY),
                None,
            )
            .unwrap_err(),
            expected,
        );
    }
}

#[test]
fn optimized_selected_subpack_loads_its_mounted_index() {
    use crate::crypto::tests::{encrypt, encrypted_index};

    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let manifest = manifest(
        r#", "subpacks": [
            {"folder_name":"high","name":"Selected","memory_tier":1},
            {"folder_name":"High","name":"Sibling","memory_tier":1}
        ]"#,
    );
    let index = encrypted_index(
        KEY,
        b"{\"content\":[{\"path\":\"archived.txt\",\"key\":\"0123456789abcdefghijklmnopqrstuv\"}]}\0padding",
    );
    let mut data = b"archived file".to_vec();
    encrypt(KEY, &mut data);
    let container = optimizer_fixture(&[("CONTENTS.json", &index), ("archived.txt", &data)]);
    let sibling = optimizer_fixture(&[("contents.json", b"malformed")]);
    let sibling_path = brarchive_path("subpacks/High");
    let selected_path = brarchive_path("subpacks/high");
    for with_sibling in [false, true] {
        let mut files = vec![("manifest.json", manifest.as_bytes())];
        if with_sibling {
            files.push((&sibling_path, sibling.as_slice()));
            files.push(("subpacks/high/contents.json", b"replaced"));
        }
        files.push((&selected_path, container.as_slice()));
        let (pack, _) = validate_archive_parts(
            PACK_ID,
            Version([1, 2, 3]),
            "high",
            zip_files(&files),
            ContentKey::new(KEY),
            None,
        )
        .unwrap();
        assert_eq!(
            pack.read_file("archived.txt").unwrap().as_deref(),
            Some(b"archived file".as_slice())
        );
    }
}

#[test]
fn unreadable_archived_index_requires_a_readable_selected_index() {
    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let manifest =
        manifest(r#", "subpacks":[{"folder_name":"high","name":"High","memory_tier":1}]"#);
    let mut container = optimizer_fixture(&[("CoNTENTS.JSON", b"{}"), ("data.txt", b"data")]);
    let offset = BRARCHIVE_HEADER_BYTES + BRARCHIVE_OFFSET_FIELD.start;
    container[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let container_path = brarchive_path("subpacks/high");
    let mut files = vec![
        ("manifest.json", manifest.as_bytes()),
        (container_path.as_str(), container.as_slice()),
    ];
    let admit = |files: &[(&str, &[u8])], selected: &str| {
        validate_archive_parts(
            PACK_ID,
            Version([1, 2, 3]),
            selected,
            zip_files(files),
            ContentKey::new(KEY),
            None,
        )
    };
    assert_eq!(
        admit(files.as_slice(), "high").unwrap_err(),
        AdmissionError::MissingContentsIndex
    );
    let (unselected, _) = admit(files.as_slice(), "").unwrap();
    assert!(unselected.read_file("data.txt").unwrap().is_none());

    files.push(("subpacks/high/contents.json", b"{}"));
    let (selected, _) = admit(files.as_slice(), "high").unwrap();
    assert_eq!(
        selected.read_file("data.txt").unwrap().as_deref(),
        Some(b"data".as_slice())
    );
}

#[test]
fn selected_key_beats_root_key_across_both_archive_member_spellings() {
    use crate::crypto::tests::{encrypt, encrypted_index};

    const ROOT_KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    const SELECTED_KEY: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz012345";
    let manifest =
        manifest(r#", "subpacks":[{"folder_name":"high","name":"High","memory_tier":1}]"#);
    for (root, selected) in [("item.txt", "Item.txt"), ("Item.txt", "item.txt")] {
        let root_index = encrypted_index(
            ROOT_KEY,
            format!(
                r#"{{"content":[{{"path":"subpacks/high/texts/{root}","key":"0123456789abcdefghijklmnopqrstuv"}}]}}"#,
            )
            .as_bytes(),
        );
        let selected_index = encrypted_index(
            ROOT_KEY,
            format!(
                r#"{{"content":[{{"path":"texts/{selected}","key":"abcdefghijklmnopqrstuvwxyz012345"}}]}}"#,
            )
            .as_bytes(),
        );
        let mut data = b"selected key".to_vec();
        encrypt(SELECTED_KEY, &mut data);
        let archive = zip_files(&[
            ("manifest.json", manifest.as_bytes()),
            ("contents.json", &root_index),
            ("subpacks/high/contents.json", &selected_index),
            ("subpacks/high/texts/Item.txt", b"loose"),
            (
                &brarchive_path("subpacks/high/texts"),
                &optimizer_fixture(&[("item.txt", &data)]),
            ),
        ]);
        let (pack, _) = validate_archive_parts(
            PACK_ID,
            Version([1, 2, 3]),
            "high",
            archive,
            ContentKey::new(ROOT_KEY),
            None,
        )
        .unwrap();
        assert_eq!(
            pack.read_file("texts/Item.txt").unwrap().as_deref(),
            Some(b"selected key".as_slice())
        );
    }
}

#[test]
fn selected_subpack_index_can_be_encrypted_as_a_root_listed_file() {
    use crate::crypto::tests::{encrypt, encrypted_index};

    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    const INDEX_KEY: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz012345";
    let manifest =
        manifest(r#", "subpacks":[{"folder_name":"high","name":"High","memory_tier":1}]"#);
    let root_index = encrypted_index(
        KEY,
        br#"{"content":[{"path":"subpacks/high/CONTENTS.JSON","key":"abcdefghijklmnopqrstuvwxyz012345"}]}"#,
    );
    let mut data = b"selected file".to_vec();
    encrypt(KEY, &mut data);
    let container_path = brarchive_path("subpacks/high");
    for body in [
        br#"{"content":[{"path":"data.txt","key":"0123456789abcdefghijklmnopqrstuv"}]}"#.as_slice(),
        br#"{"content":[{"path":"data.txt","key":"abcdefghijklmnopqrstuvwxyz012345"},
            {"path":"data.txt","key":"0123456789abcdefghijklmnopqrstuv"}]}"#,
        b"{\"content\":[{\"path\":\"data.txt\",\"key\":\" 0123456789abcdefghijklmnopqrstuv\"}]}\0pad",
        br#"{"content":null,"content":[null,{},false,
            {"path":null,"key":5},
            {"path":"ignored.txt","path":"data.txt",
             "key":"abcdefghijklmnopqrstuvwxyz012345","key":"0123456789abcdefghijklmnopqrstuv"}]}"#,
    ] {
        let mut index = body.to_vec();
        encrypt(INDEX_KEY, &mut index);
        for optimized in [false, true] {
            let container = optimizer_fixture(&[("CONTENTS.JSON", &index), ("data.txt", &data)]);
            let mut files = vec![
                ("manifest.json", manifest.as_bytes()),
                ("contents.json", root_index.as_slice()),
            ];
            if optimized {
                files.push(("subpacks/high/contents.json", b"replaced"));
                files.push((&container_path, &container));
            } else {
                files.push(("subpacks/high/CONTENTS.JSON", &index));
                files.push(("subpacks/high/data.txt", &data));
            }
            let (pack, _) = validate_archive_parts(
                PACK_ID,
                Version([1, 2, 3]),
                "high",
                zip_files(&files),
                ContentKey::new(KEY),
                None,
            )
            .unwrap();
            assert_eq!(
                pack.read_file("contents.json").unwrap().as_deref(),
                Some(body)
            );
            assert_eq!(
                pack.read_file("data.txt").unwrap().as_deref(),
                Some(b"selected file".as_slice())
            );
        }
    }
}
