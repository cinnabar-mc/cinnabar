use super::*;
use experience_sdk::mod_manifest::API;
use sha2::{Digest, Sha256};

/// Writes a standard unsigned section length for the original binary fixtures.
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

/// Adds caller-owned data without invoking a guest or embedding a filesystem path.
fn section(bytes: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut payload = Vec::new();
    length(name.len(), &mut payload);
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data);
    bytes.push(0);
    length(payload.len(), bytes);
    bytes.extend(payload);
}

/// A valid existing bundle with no product layout or assets.
fn bundle(title: &str) -> String {
    serde_json::json!({"panel":{"controls":[],
        "surface":crate::tests::panel_surface(title)},"surfaces":{}})
    .to_string()
}

/// Compresses data as the single Brotli stream a compressed panel bundle carries.
fn brotli(data: &[u8]) -> Vec<u8> {
    let mut compressed = Vec::new();
    brotli::BrotliCompress(
        &mut &data[..],
        &mut compressed,
        &brotli::enc::BrotliEncoderParams::default(),
    )
    .unwrap();
    compressed
}

/// The section embedding `files` with a manifest that hashes `component` and declares `template`.
fn package(component: &[u8], template: &[u8], files: &[(&str, &[u8])]) -> Vec<u8> {
    let hash = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let manifest = format!(
        "id = \"demo\"\nversion = \"0.1.0\"\napi = \"{API}\"\npermissions = [\"screen\"]\n\
         templates = [\"ui/overlay.json\"]\n[files]\n\"mod.wasm\" = \"{}\"\n\
         \"ui/overlay.json\" = \"{}\"\n",
        hash(component),
        hash(template)
    );
    let mut data = Vec::new();
    for (path, bytes) in std::iter::once(&("mod.toml", manifest.as_bytes())).chain(files) {
        length(path.len(), &mut data);
        data.extend_from_slice(path.as_bytes());
        length(bytes.len(), &mut data);
        data.extend_from_slice(bytes);
    }
    data
}

const TEMPLATE: &[u8] = br#"{"namespace":"demo","overlay":{"type":"panel"}}"#;

/// Valid contents for each known section of `component`, so loops over every section admit each
/// one.
fn section_data(name: &str, component: &[u8]) -> Vec<u8> {
    if name == mod_api::PANEL_BUNDLE_SECTION {
        bundle("Local").into_bytes()
    } else if name == mod_api::COMPRESSED_PANEL_BUNDLE_SECTION {
        brotli(bundle("Local").as_bytes())
    } else if name == mod_api::PACKAGE_SECTION {
        package(component, TEMPLATE, &[("ui/overlay.json", TEMPLATE)])
    } else {
        b"resource".to_vec()
    }
}

#[test]
fn static_assets_leave_executable_and_unrelated_metadata_bytes_unchanged() {
    let mut original = wat::parse_str("(component)").unwrap();
    section(&mut original, "example:notice", b"original license text");
    let mut source = original.clone();
    section(
        &mut source,
        mod_api::PANEL_BUNDLE_SECTION,
        bundle("Local").as_bytes(),
    );
    section(
        &mut source,
        mod_api::PANEL_FONT_SECTION,
        b"bounded font source",
    );
    let assets = ComponentAssets::read(&source).unwrap();
    assert_eq!(assets.executable.as_ref(), original);
    assert_eq!(
        assets.panel_bundle.as_ref().unwrap().panel.surface.screen,
        "Local.root"
    );
    assert_eq!(
        assets.font.as_deref(),
        Some(b"bounded font source".as_slice())
    );
    assert!(
        ComponentAssets::read(&original)
            .unwrap()
            .panel_bundle
            .is_none()
    );
}

#[test]
fn known_sections_are_singletons_top_level_and_versioned() {
    for name in mod_api::COMPONENT_ASSET_SECTIONS {
        let data = section_data(name, &wat::parse_str("(component)").unwrap());
        let mut duplicate = wat::parse_str("(component)").unwrap();
        section(&mut duplicate, name, &data);
        section(&mut duplicate, name, &data);
        assert!(ComponentAssets::read(&duplicate).is_err());
        for (id, text) in [(1, "(module)"), (4, "(component)")] {
            let mut nested = wat::parse_str(text).unwrap();
            section(&mut nested, name, &data);
            let mut outer = wat::parse_str("(component)").unwrap();
            outer.push(id);
            length(nested.len(), &mut outer);
            outer.extend(nested);
            assert!(ComponentAssets::read(&outer).is_err());
        }
        let mut core = wat::parse_str("(module)").unwrap();
        section(&mut core, name, &data);
        assert!(ComponentAssets::read(&core).is_err());
        let mut unknown_version = wat::parse_str("(component)").unwrap();
        let base = name.rsplit_once('@').unwrap().0;
        section(&mut unknown_version, &format!("{base}@99"), &data);
        assert!(ComponentAssets::read(&unknown_version).is_err());
    }
}

#[test]
fn compressed_panel_bundles_load_like_uncompressed_ones_within_the_same_limit() {
    let original = wat::parse_str("(component)").unwrap();
    let json = bundle("Packed");
    let mut source = original.clone();
    section(
        &mut source,
        mod_api::COMPRESSED_PANEL_BUNDLE_SECTION,
        &brotli(json.as_bytes()),
    );
    let assets = ComponentAssets::read(&source).unwrap();
    assert_eq!(assets.executable.as_ref(), original);
    assert_eq!(
        assets.panel_bundle.as_ref().unwrap().panel.surface.screen,
        "Packed.root"
    );
    let mut both = source.clone();
    section(&mut both, mod_api::PANEL_BUNDLE_SECTION, json.as_bytes());
    assert!(ComponentAssets::read(&both).is_err());
    let mut truncated = brotli(json.as_bytes());
    truncated.truncate(truncated.len() / 2);
    // JSON permits trailing whitespace, so padding reaches the limit with a valid bundle.
    let at_limit = json.clone() + &" ".repeat(ui::mod_panel::MAX_PANEL_BUNDLE_BYTES - json.len());
    for (data, admitted) in [
        (json.into_bytes(), false),
        (truncated, false),
        (brotli(at_limit.as_bytes()), true),
        (brotli(format!("{at_limit} ").as_bytes()), false),
    ] {
        let mut bytes = original.clone();
        section(&mut bytes, mod_api::COMPRESSED_PANEL_BUNDLE_SECTION, &data);
        assert_eq!(ComponentAssets::read(&bytes).is_ok(), admitted);
    }
}

#[test]
fn invalid_utf8_json_and_truncated_binary_fail_admission() {
    for data in [b"\xff".as_slice(), b"not JSON", b"{}"] {
        let mut bytes = wat::parse_str("(component)").unwrap();
        section(&mut bytes, mod_api::PANEL_BUNDLE_SECTION, data);
        assert!(ComponentAssets::read(&bytes).is_err());
    }
    let mut bytes = wat::parse_str("(component)").unwrap();
    section(&mut bytes, mod_api::PANEL_FONT_SECTION, b"font");
    bytes.pop();
    assert!(ComponentAssets::read(&bytes).is_err());
}

#[test]
fn source_asset_and_executable_ceilings_are_independent() {
    assert!(ComponentAssets::read(&vec![0; MAX_COMPONENT_SOURCE_BYTES + 1]).is_err());
    let mut source = wat::parse_str("(component)").unwrap();
    section(
        &mut source,
        mod_api::PANEL_FONT_SECTION,
        &vec![0; mod_api::MAX_PANEL_FONT_BYTES],
    );
    assert_eq!(ComponentAssets::read(&source).unwrap().executable.len(), 8);
    let mut over = wat::parse_str("(component)").unwrap();
    section(
        &mut over,
        mod_api::PANEL_FONT_SECTION,
        &vec![0; mod_api::MAX_PANEL_FONT_BYTES + 1],
    );
    assert!(ComponentAssets::read(&over).is_err());
    let mut over = wat::parse_str("(component)").unwrap();
    section(
        &mut over,
        mod_api::PANEL_BUNDLE_SECTION,
        &vec![b' '; ui::mod_panel::MAX_PANEL_BUNDLE_BYTES + 1],
    );
    assert!(ComponentAssets::read(&over).is_err());
    section(
        &mut source,
        "unknown:padding",
        &vec![0; MAX_COMPONENT_BYTES],
    );
    assert!(source.len() < MAX_COMPONENT_SOURCE_BYTES);
    assert!(ComponentAssets::read(&source).is_err());
}

#[test]
fn stripping_preserves_nonminimal_valid_section_framing() {
    let mut original = wat::parse_str("(component)").unwrap();
    // A one-byte custom-section name uses an overlong but valid u32 section length.
    original.extend_from_slice(&[0, 0x82, 0x00, 1, b'x']);
    let mut source = original.clone();
    section(&mut source, mod_api::PANEL_FONT_SECTION, b"font");
    assert_eq!(
        ComponentAssets::read(&source).unwrap().executable.as_ref(),
        original
    );
}

#[test]
fn branding_and_notices_are_bounded_utf8_data_stripped_without_product_schema() {
    let original = wat::parse_str("(component)").unwrap();
    let mut source = original.clone();
    section(
        &mut source,
        mod_api::MENU_LOGO_SECTION,
        b"bounded PNG source",
    );
    section(&mut source, mod_api::MENU_TITLE_SECTION, b"EXAMPLE");
    section(
        &mut source,
        mod_api::NOTICES_SECTION,
        b"Original attribution\nLicense terms",
    );
    let assets = ComponentAssets::read(&source).unwrap();
    assert_eq!(assets.executable.as_ref(), original);
    assert_eq!(assets.title.as_deref(), Some("EXAMPLE"));
    assert_eq!(
        assets.notices.as_deref(),
        Some("Original attribution\nLicense terms")
    );
    for (name, max) in [
        (mod_api::MENU_LOGO_SECTION, mod_api::MAX_MENU_LOGO_BYTES),
        (mod_api::MENU_TITLE_SECTION, mod_api::MAX_MENU_TITLE_BYTES),
        (mod_api::NOTICES_SECTION, mod_api::MAX_NOTICES_BYTES),
    ] {
        let mut bytes = original.clone();
        section(&mut bytes, name, &vec![b'x'; max + 1]);
        assert!(ComponentAssets::read(&bytes).is_err());
    }
    for (name, data) in [
        (mod_api::MENU_TITLE_SECTION, b"\xff".as_slice()),
        (mod_api::MENU_TITLE_SECTION, b"two\nlines"),
        (mod_api::NOTICES_SECTION, b"\xff"),
    ] {
        let mut bytes = original.clone();
        section(&mut bytes, name, data);
        assert!(ComponentAssets::read(&bytes).is_err());
    }
}

#[test]
fn directory_packages_retain_plain_components_and_reject_single_file_static_resources() {
    let mut plain = wat::parse_str("(component)").unwrap();
    section(&mut plain, "example:metadata", b"ordinary metadata");
    assert!(ComponentAssets::read_package(&plain).is_ok());
    for name in mod_api::COMPONENT_ASSET_SECTIONS {
        let mut bytes = plain.clone();
        section(&mut bytes, name, &section_data(name, &plain));
        assert!(ComponentAssets::read(&bytes).is_ok());
        assert!(ComponentAssets::read_package(&bytes).is_err());
    }
}

#[test]
fn icon_content_never_fails_admission_and_is_stripped() {
    let original = wat::parse_str("(component)").unwrap();
    for data in [b"not a PNG".to_vec(), vec![0; mod_api::MAX_ICON_BYTES + 1]] {
        let mut source = original.clone();
        section(&mut source, mod_api::ICON_SECTION, &data);
        assert_eq!(
            ComponentAssets::read(&source).unwrap().executable.as_ref(),
            original
        );
    }
}

#[test]
fn an_embedded_package_is_verified_like_a_directory_package() {
    let component = wat::parse_str("(component)").unwrap();
    let read = |data: &[u8]| {
        let mut source = component.clone();
        section(&mut source, mod_api::PACKAGE_SECTION, data);
        ComponentAssets::read(&source).map(|assets| {
            assert_eq!(assets.executable.as_ref(), component);
            assets.package.expect("an embedded package")
        })
    };
    let overlay = ("ui/overlay.json", TEMPLATE);
    let admitted = read(&package(&component, TEMPLATE, &[overlay])).unwrap();
    assert_eq!(admitted.manifest.id, "demo");
    assert_eq!(admitted.component, component);
    assert_eq!(admitted.files.templates["ui/overlay.json"], TEMPLATE);

    // The manifest decides its own permissions; other requests keep the component's word.
    let mut source = component.clone();
    section(
        &mut source,
        mod_api::PACKAGE_SECTION,
        &package(&component, TEMPLATE, &[overlay]),
    );
    section(
        &mut source,
        crate::REQUESTED_GRANTS_SECTION,
        br#"{"world_draw":true,"hud":true}"#,
    );
    assert_eq!(
        crate::declarations_snapshot(&source)
            .unwrap()
            .requested
            .unwrap(),
        Some(crate::ModGrants {
            screen: true,
            hud: true,
            ..Default::default()
        })
    );

    for (reason, data) in [
        (
            "mod.wasm does not match",
            package(b"another component", TEMPLATE, &[overlay]),
        ),
        (
            "ui/overlay.json does not match",
            package(&component, b"{}", &[overlay]),
        ),
        ("read ui/overlay.json", package(&component, TEMPLATE, &[])),
        (
            "is not a file mod.toml declares",
            package(&component, TEMPLATE, &[overlay, ("ui/extra.json", b"{}")]),
        ),
        (
            "is not a file mod.toml declares",
            package(&component, TEMPLATE, &[overlay, ("mod.wasm", &component)]),
        ),
        (
            "is repeated",
            package(&component, TEMPLATE, &[overlay, overlay]),
        ),
    ] {
        let error = format!("{:#}", read(&data).err().expect(reason));
        assert!(error.contains(reason), "{reason}: {error}");
    }
    let whole = package(&component, TEMPLATE, &[overlay]);
    assert!(read(&whole[..whole.len() - 1]).is_err());
    assert!(read(b"").is_err());
}
