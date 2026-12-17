use super::*;
use wasm_metadata::{AddMetadata, AddMetadataField};

/// Encodes an unsigned section length with standard LEB128 framing.
fn length(mut value: usize, bytes: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

/// Appends one top-level custom section with standard length framing.
fn section(bytes: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut payload = Vec::new();
    length(name.len(), &mut payload);
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data);
    bytes.push(0);
    length(payload.len(), bytes);
    bytes.extend(payload);
}

/// Encodes an opaque RGBA PNG of the given size.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![200; (width * height * 4) as usize])
        .unwrap();
    writer.finish().unwrap();
    bytes
}

/// Writes `bytes` as a component file and reads its declarations.
fn read(bytes: &[u8]) -> Declarations {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mod.wasm");
    std::fs::write(&path, bytes).unwrap();
    declarations(&path).unwrap()
}

/// The same component-name section `wasm-tools metadata add --name` writes.
fn named(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut add = AddMetadata::default();
    add.name = AddMetadataField::Set(name.into());
    add.to_wasm(bytes).unwrap()
}

#[test]
fn standard_sections_are_read_from_a_component_that_would_trap_if_run() {
    let trapping = wat::parse_str(
        "(component
            (core module $m (func $trap unreachable) (start $trap))
            (core instance (instantiate $m)))",
    )
    .unwrap();
    let engine = wasmtime::Engine::default();
    let component = wasmtime::component::Component::new(&engine, &trapping).unwrap();
    let mut store = wasmtime::Store::new(&engine, ());
    assert!(
        wasmtime::component::Linker::<()>::new(&engine)
            .instantiate(&mut store, &component)
            .is_err()
    );
    let mut bytes = named(&trapping, "Zoom Plus");
    section(&mut bytes, "description", b"Smooth zoom\nfor any key.");
    section(&mut bytes, "version", b"1.2.0");
    section(&mut bytes, "authors", b"Alex <alex@example.com>");
    section(&mut bytes, "licenses", b"MIT OR Apache-2.0");
    let icon = png(16, 16);
    section(&mut bytes, mod_api::ICON_SECTION, &icon);
    let metadata = read(&bytes).metadata;
    assert_eq!(metadata.name.as_deref(), Some("Zoom Plus"));
    assert_eq!(
        metadata.description.as_deref(),
        Some("Smooth zoom for any key.")
    );
    assert_eq!(metadata.version.as_deref(), Some("1.2.0"));
    assert_eq!(metadata.authors.as_deref(), Some("Alex <alex@example.com>"));
    assert_eq!(metadata.licenses.as_deref(), Some("MIT OR Apache-2.0"));
    assert_eq!(metadata.icon.as_deref(), Some(icon.as_slice()));
}

#[test]
fn missing_malformed_or_oversized_fields_are_empty_and_last_wins() {
    let empty = wat::parse_str("(component)").unwrap();
    assert_eq!(read(&empty).metadata, ModMetadata::default());
    assert_eq!(read(b"(component)").metadata, ModMetadata::default());
    for (name, max) in [
        ("description", MAX_DESCRIPTION_BYTES),
        ("version", MAX_VERSION_BYTES),
        ("authors", MAX_AUTHORS_BYTES),
        ("licenses", MAX_LICENSES_BYTES),
    ] {
        for data in [
            b"\xff".to_vec(),
            b"bell\x07".to_vec(),
            b" \n\t ".to_vec(),
            vec![b'x'; max + 1],
        ] {
            let mut bytes = empty.clone();
            section(&mut bytes, name, &data);
            assert_eq!(read(&bytes).metadata, ModMetadata::default(), "{name}");
        }
        let mut bytes = empty.clone();
        section(&mut bytes, name, &vec![b'x'; max]);
        assert!(read(&bytes).metadata != ModMetadata::default(), "{name}");
    }
    let long = "x".repeat(MAX_NAME_BYTES + 1);
    assert_eq!(read(&named(&empty, &long)).metadata.name, None);
    let mut bytes = empty.clone();
    section(&mut bytes, "version", b"1.0.0");
    section(&mut bytes, "version", b"2.0.0");
    assert_eq!(read(&bytes).metadata.version.as_deref(), Some("2.0.0"));
    let mut nested = wat::parse_str("(component)").unwrap();
    section(&mut nested, "version", b"9.9.9");
    let mut outer = empty.clone();
    outer.push(4);
    outer.push(nested.len() as u8);
    outer.extend(nested);
    assert_eq!(read(&outer).metadata.version, None);
}

#[test]
fn icons_must_be_one_bounded_png_that_decodes() {
    let empty = wat::parse_str("(component)").unwrap();
    let side = mod_api::MAX_ICON_SIDE;
    let largest = png(side, side);
    let mut padded = png(1, 1);
    padded.resize(mod_api::MAX_ICON_BYTES + 1, 0);
    let truncated = largest[..largest.len() / 2].to_vec();
    for (icon, valid) in [
        (largest.clone(), true),
        (png(side + 1, 1), false),
        (padded, false),
        (truncated, false),
        (b"not a PNG".to_vec(), false),
    ] {
        let mut bytes = empty.clone();
        section(&mut bytes, mod_api::ICON_SECTION, &icon);
        assert_eq!(read(&bytes).metadata.icon.is_some(), valid);
    }
    let mut duplicate = empty.clone();
    section(&mut duplicate, mod_api::ICON_SECTION, &largest);
    section(&mut duplicate, mod_api::ICON_SECTION, &largest);
    assert_eq!(read(&duplicate).metadata.icon, None);
}

#[test]
fn requests_are_optional_validated_and_never_hide_metadata() {
    let empty = wat::parse_str("(component)").unwrap();
    assert!(read(&empty).requested.unwrap().is_none());
    let mut bytes = empty.clone();
    section(
        &mut bytes,
        REQUESTED_GRANTS_SECTION,
        br#"{"camera":true,"commands":["ability"]}"#,
    );
    let request = read(&bytes).requested.unwrap().unwrap();
    assert!(request.camera);
    assert_eq!(request.commands, ["ability"]);
    assert!(!ModGrants::default().camera);
    for invalid in [r#"{"root":true}"#, r#"{"commands":["/ability"]}"#] {
        let mut bytes = named(&empty, "Named");
        section(&mut bytes, REQUESTED_GRANTS_SECTION, invalid.as_bytes());
        let declared = read(&bytes);
        assert!(declared.requested.is_err());
        assert_eq!(declared.metadata.name.as_deref(), Some("Named"));
    }
}

#[test]
fn raw_core_requests_follow_valid_top_level_native_exports() {
    for (exports, camera) in [
        ("", false),
        (r#"(func (export "native-init") (param i32))"#, false),
        (
            r#"(func (export "native-init") (param i32)) (func (export "frame") (param i32 i32) (result i32) i32.const 0)"#,
            true,
        ),
        (
            r#"(func (export "frame") (param i32 i32) (result i32) i32.const 0)"#,
            false,
        ),
        (
            r#"(func (export "native-init") (param i32)) (func (export "frame") (param i32 i64) (result i32) i32.const 0)"#,
            false,
        ),
    ] {
        let bytes = wat::parse_str(format!("(module {exports})")).unwrap();
        assert_eq!(
            read(&bytes).requested.unwrap().unwrap(),
            ModGrants {
                packets: true,
                camera,
                players: camera,
                ..Default::default()
            }
        );
    }
}

#[test]
fn raw_core_export_signatures_include_imported_function_offsets() {
    for source in [
        r#"(module
            (import "wasi_snapshot_preview1" "clock_time_get" (func (param i32 i64 i32) (result i32)))
            (import "host" "state" (global i32))
            (import "host" "memory" (memory 1))
            (func (export "native-init") (param i32))
            (func (export "frame") (param i32 i32) (result i32) i32.const 0))"#,
        r#"(module
            (import "wasi_snapshot_preview1" "callback" (func $frame (param i32 i32) (result i32)))
            (func (export "native-init") (param i32))
            (export "frame" (func $frame)))"#,
    ] {
        assert_eq!(
            read(&wat::parse_str(source).unwrap())
                .requested
                .unwrap()
                .unwrap(),
            ModGrants {
                packets: true,
                wasi: true,
                camera: true,
                players: true,
                ..Default::default()
            }
        );
    }
}

#[test]
fn explicit_raw_core_requests_override_native_export_inference() {
    let module = wat::parse_str(
        r#"(module
            (import "wasi_snapshot_preview1" "random_get" (func (param i32 i32) (result i32)))
            (func (export "native-init") (param i32))
            (func (export "frame") (param i32 i32) (result i32) i32.const 0))"#,
    )
    .unwrap();
    for request in [
        br#"{}"#.as_slice(),
        br#"{"packets":true,"controls":false,"camera":false,"players":false}"#,
    ] {
        let mut bytes = module.clone();
        section(&mut bytes, REQUESTED_GRANTS_SECTION, request);
        assert_eq!(
            read(&bytes).requested.unwrap().unwrap(),
            serde_json::from_slice::<ModGrants>(request).unwrap()
        );
    }
    let mut nested = module;
    section(
        &mut nested,
        REQUESTED_GRANTS_SECTION,
        br#"{"controls":true}"#,
    );
    let mut outer = wat::parse_str("(component)").unwrap();
    // A component's core-module section contains the complete nested module encoding.
    outer.push(1);
    let mut size = nested.len();
    loop {
        let byte = (size & 0x7f) as u8;
        size >>= 7;
        outer.push(byte | if size == 0 { 0 } else { 0x80 });
        if size == 0 {
            break;
        }
    }
    outer.extend(nested);
    assert!(read(&outer).requested.unwrap().is_none());
}

#[test]
fn legacy_update_sections_are_ignored_without_losing_other_metadata() {
    let mut bytes = named(&wat::parse_str("(component)").unwrap(), "Zoom");
    for (section_name, data) in [
        (
            mod_api::UPDATE_REPOSITORY_SECTION,
            "https://github.com/example/zoom",
        ),
        (
            mod_api::UPDATE_URL_SECTION,
            "https://github.com/example/zoom/releases/latest/download/zoom.wasm",
        ),
    ] {
        section(&mut bytes, section_name, data.as_bytes());
    }
    let metadata = read(&bytes).metadata;
    assert!(metadata.update_repository.is_none());
    assert!(metadata.update_url.is_none());
    assert_eq!(metadata.name.as_deref(), Some("Zoom"));
}

#[test]
fn snapshot_declarations_keep_native_permissions_and_update_metadata_together() {
    let mut bytes = wat::parse_str(
        r#"(module
        (func (export "native-init") (param i32))
        (func (export "frame") (param i32 i32) (result i32) i32.const 0))"#,
    )
    .unwrap();
    section(
        &mut bytes,
        mod_api::UPDATE_URL_SECTION,
        b"https://github.com/example/native/releases/latest/download/native.wasm",
    );
    let declared = declarations_snapshot(&bytes).unwrap();
    assert!(declared.requested.unwrap().unwrap().camera);
    assert!(declared.metadata.update_url.is_none());
}

#[test]
fn revision_updates_disable_legacy_fallback_even_when_invalid_or_duplicated() {
    let base = wat::parse_str("(component)").unwrap();
    let declaration = serde_json::json!({
        "source": "https://github.com/example/mod/releases/latest/download/mod.wasm",
        "package": ui::mod_metadata::OFFICIAL_UPDATE_PACKAGE, "api_revision": "a".repeat(40), "revision": "a".repeat(40),
    })
    .to_string();
    for data in [declaration.as_bytes(), b"invalid"] {
        let mut bytes = base.clone();
        section(
            &mut bytes,
            mod_api::UPDATE_URL_SECTION,
            b"https://github.com/example/mod/releases/latest/download/mod.wasm",
        );
        section(&mut bytes, mod_api::REVISION_UPDATE_SECTION, data);
        let metadata = read(&bytes).metadata;
        assert!(metadata.update_url.is_none());
        assert!(metadata.update_repository.is_none());
        assert_eq!(
            metadata.revision_update.is_some(),
            data == declaration.as_bytes()
        );
        section(&mut bytes, mod_api::REVISION_UPDATE_SECTION, data);
        let metadata = read(&bytes).metadata;
        assert!(metadata.revision_update.is_none());
        assert!(metadata.update_url.is_none());
    }
}

/// Servers address mods by this ID, so only explicit stable identities produce one.
#[test]
fn a_stable_id_comes_only_from_one_valid_declaration_or_the_official_package() {
    let base = named(&wat::parse_str("(component)").unwrap(), "example.display");
    assert_eq!(read(&base).id, None, "a display name is not an identity");
    let longest = "a".repeat(mod_api::MAX_MOD_ID_BYTES);
    for (data, expected) in [
        ("example.zoom", Some("example.zoom")),
        ("Example:zoom_2-x", Some("Example:zoom_2-x")),
        (longest.as_str(), Some(longest.as_str())),
        (&format!("{longest}a"), None),
        ("", None),
        ("example zoom", None),
        ("exämple", None),
    ] {
        let mut bytes = base.clone();
        section(&mut bytes, mod_api::MOD_ID_SECTION, data.as_bytes());
        assert_eq!(read(&bytes).id.as_deref(), expected, "{data:?}");
        section(&mut bytes, mod_api::MOD_ID_SECTION, data.as_bytes());
        assert_eq!(read(&bytes).id, None, "a duplicate names nothing");
    }
    let official = serde_json::json!({
        "source": "https://github.com/example/mod/releases/latest/download/mod.wasm",
        "package": ui::mod_metadata::OFFICIAL_UPDATE_PACKAGE,
        "api_revision": "a".repeat(40), "revision": "a".repeat(40),
    });
    let mut bytes = base;
    section(
        &mut bytes,
        mod_api::REVISION_UPDATE_SECTION,
        official.to_string().as_bytes(),
    );
    section(&mut bytes, mod_api::MOD_ID_SECTION, b"example.zoom");
    assert_eq!(
        read(&bytes).id.as_deref(),
        Some(ui::mod_metadata::OFFICIAL_UPDATE_PACKAGE)
    );
}

#[test]
fn a_signed_identity_replaces_the_declared_one() {
    let mut bytes = wat::parse_str(crate::tests::fixture("", "Hello")).unwrap();
    section(&mut bytes, mod_api::MOD_ID_SECTION, b"example.zoom");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("other.name.wasm");
    std::fs::write(&path, &bytes).unwrap();
    let mut host = crate::ModHost::load(&path).unwrap();
    assert_eq!(host.id(), Some("example.zoom"));
    host.set_signed_id(Some("signed-slug".into()));
    assert_eq!(host.id(), Some("signed-slug"));
}
