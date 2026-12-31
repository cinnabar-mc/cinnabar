//! Lenient manifest reading for pack application and world add-on management.

use serde_json::Value;
use uuid::Uuid;

use pack_json::parse_jsonc;

use crate::{AdmissionError, Subpack};

mod format;

use format::Layout;

/// A `major.minor.patch` pack version, compared by number as the client compares pack identities.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Version(pub(crate) [u32; 3]);

impl Version {
    /// Parses a version string with the client's semantic version grammar, so `"1"` and `"1.0"` are
    /// `1.0.0`; pre-release and build suffixes are not part of the numeric identity.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        format::SemVersion::parse(text).map(|version| Self(version.triple))
    }

    /// Reads a manifest version written as a string or a `[major, minor, patch]` array.
    pub(crate) fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => Self::parse(text),
            Value::Array(parts) if parts.len() == 3 => {
                let mut parsed = [0; 3];
                for (slot, part) in parsed.iter_mut().zip(parts) {
                    *slot = u32::from(u16::try_from(part.as_u64()?).ok()?);
                }
                Some(Self(parsed))
            }
            _ => None,
        }
    }
}

/// The pack identity a manifest declares, read with the layout its format version selects.
pub(crate) fn manifest_identity(
    bytes: &[u8],
    root: &Value,
) -> Result<(Uuid, Version), AdmissionError> {
    let layout = format::layout(bytes, root).ok_or(AdmissionError::UnsupportedManifestFormat)?;
    declared_identity(root, layout)
}

/// The pack identity a manifest declares in its layout's header keys.
fn declared_identity(root: &Value, layout: Layout) -> Result<(Uuid, Version), AdmissionError> {
    let (uuid_key, version_key) = layout.identity_keys();
    let header = &root["header"];
    let uuid = header[uuid_key]
        .as_str()
        .and_then(|text| Uuid::parse_str(text.trim()).ok())
        .ok_or(AdmissionError::MalformedManifest)?;
    let version =
        Version::from_value(&header[version_key]).ok_or(AdmissionError::InvalidVersion)?;
    Ok((uuid, version))
}

/// What a pack manifest declares about the pack itself, for lists that attach packs to a world.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackSummary {
    pub id: Uuid,
    pub version: [u32; 3],
    /// The header name as authored, which may be a localization key.
    pub name: String,
    pub description: String,
    /// Declares a `resources` module.
    pub resources: bool,
    /// Declares a `data` or `script` module, which a dedicated server loads as a behaviour pack.
    pub behaviour: bool,
    /// The ids of the packs it depends on. Dependencies on script modules name no pack.
    pub dependencies: Vec<Uuid>,
    /// Named script APIs and their authored versions, including prerelease suffixes.
    pub script_dependencies: Vec<(String, String)>,
    /// Valid variants in manifest order.
    pub subpacks: Vec<Subpack>,
    /// Number of subpacks when declared, for the world history entry.
    pub subpacks_count: Option<usize>,
}

impl PackSummary {
    /// Accepted manifest file names in preference order for installed packs and archives.
    pub const MANIFEST_NAMES: [&'static str; 2] = crate::parser::MANIFEST_NAMES;

    /// Decodes the world's pack list or history with the same JSONC rules as a manifest.
    pub fn parse_world_document(bytes: &[u8]) -> Result<Value, serde_json::Error> {
        parse_jsonc(bytes)
    }
}

/// Reads a manifest's identity, display text and module kinds with the client's format rules.
pub fn summarize_manifest(bytes: &[u8]) -> Result<PackSummary, AdmissionError> {
    let root: Value = parse_jsonc(bytes).map_err(|_| AdmissionError::MalformedManifest)?;
    let layout = format::layout(bytes, &root).ok_or(AdmissionError::UnsupportedManifestFormat)?;
    let (id, version) = declared_identity(&root, layout)?;
    let has_module = |kinds: &[&str]| {
        layout.modules(&root).as_array().is_some_and(|modules| {
            modules.iter().any(|module| {
                module["type"]
                    .as_str()
                    .is_some_and(|kind| kinds.contains(&kind))
            })
        })
    };
    let text = |key: &str| root["header"][key].as_str().unwrap_or_default().to_owned();
    Ok(PackSummary {
        id,
        version: version.0,
        name: text("name"),
        description: text("description"),
        resources: has_module(&["resources"]),
        behaviour: has_module(&["data", "script"]),
        subpacks: declared_subpacks(&root),
        subpacks_count: root["subpacks"].as_array().map(Vec::len),
        script_dependencies: root["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|dependency| {
                let name = dependency["module_name"].as_str()?.trim();
                let version = dependency["version"].as_str()?.trim();
                (!name.is_empty() && !version.is_empty())
                    .then(|| (name.to_owned(), version.to_owned()))
            })
            .collect(),
        dependencies: root["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|dependency| Uuid::parse_str(dependency["uuid"].as_str()?.trim()).ok())
            .collect(),
    })
}

pub(crate) struct Manifest {
    pub(crate) settings: std::sync::Arc<[crate::PackSetting]>,
    pub(crate) subpacks: Vec<Subpack>,
}

/// Local selections must match their archive; server selections use negotiated transport IDs.
#[derive(Clone, Eq, PartialEq)]
pub(crate) enum IdentityPolicy {
    Manifest(Version),
    #[cfg(feature = "handoff")]
    ServerAdvertisement(String),
}

impl IdentityPolicy {
    /// Formats local numeric versions while preserving a server's advertised text.
    pub(crate) fn version_text(&self) -> String {
        match self {
            Self::Manifest(version) => version.0.map(|part| part.to_string()).join("."),
            #[cfg(feature = "handoff")]
            Self::ServerAdvertisement(version) => version.clone(),
        }
    }
}

/// Validates a manifest against a locally selected identity.
pub(crate) fn read_manifest(
    bytes: &[u8],
    pack_id: Uuid,
    version: Version,
) -> Result<Manifest, AdmissionError> {
    read_manifest_with_policy(bytes, pack_id, &IdentityPolicy::Manifest(version))
}

/// Validates manifest structure while keeping server transfer identity separate from authored metadata.
pub(crate) fn read_manifest_with_policy(
    bytes: &[u8],
    pack_id: Uuid,
    identity: &IdentityPolicy,
) -> Result<Manifest, AdmissionError> {
    let root: Value = parse_jsonc(bytes).map_err(|_| AdmissionError::MalformedManifest)?;
    let layout = format::layout(bytes, &root).ok_or(AdmissionError::UnsupportedManifestFormat)?;
    let (uuid, manifest_version) = declared_identity(&root, layout)?;
    match identity {
        IdentityPolicy::Manifest(selected_version) => {
            if uuid != pack_id || manifest_version != *selected_version {
                return Err(AdmissionError::ManifestIdentityMismatch);
            }
        }
        #[cfg(feature = "handoff")]
        IdentityPolicy::ServerAdvertisement(version) => {
            Version::parse(version).ok_or(AdmissionError::InvalidVersion)?;
        }
    }
    let has_resources = layout.modules(&root).as_array().is_some_and(|modules| {
        modules
            .iter()
            .any(|module| module["type"].as_str() == Some("resources"))
    });
    if !has_resources {
        return Err(AdmissionError::InvalidModules);
    }
    Ok(Manifest {
        settings: root["settings"]
            .as_array()
            .filter(|_| layout == Layout::Current)
            .into_iter()
            .flatten()
            .filter_map(crate::PackSetting::parse)
            .collect(),
        subpacks: declared_subpacks(&root),
    })
}

/// Reads the same selectable folders for world settings and pack mounting.
fn declared_subpacks(root: &Value) -> Vec<Subpack> {
    let subpacks = root["subpacks"].as_array().map_or(&[][..], Vec::as_slice);
    subpacks
        .iter()
        .filter_map(|subpack| {
            let folder = subpack["folder_name"].as_str()?;
            (!folder.is_empty() && !folder.contains(['/', '\\']) && !matches!(folder, "." | ".."))
                .then(|| Subpack {
                    folder: folder.into(),
                    name: subpack["name"].as_str().unwrap_or(folder).into(),
                    memory_tier: crate::subpacks::manifest_memory_tier(subpack),
                })
        })
        .collect()
}

/// The engine version a pack's definitions load for, or `None` when the manifest states none the
/// client reads. Formats below 2 predate 1.13: they default to 1.2.5, and a minimum of 1.13 or
/// later counts as 1.12.
pub(crate) fn engine_version(bytes: &[u8]) -> Option<[u16; 3]> {
    let root: Value = parse_jsonc(bytes).ok()?;
    let predates_1_13 = match format::layout(bytes, &root)? {
        Layout::Legacy0 => true,
        Layout::Legacy => root["format_version"]
            .as_f64()
            .is_some_and(|format| format < 2.0),
        Layout::Current => false,
    };
    let minimum = &root["header"]["min_engine_version"];
    if predates_1_13 && minimum.is_null() {
        return Some([1, 2, 5]);
    }
    // `Version` admits only components that fit.
    let minimum = Version::from_value(minimum)?.0.map(|part| part as u16);
    Some(if predates_1_13 && minimum >= [1, 13, 0] {
        [1, 12, 0]
    } else {
        minimum
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Uuid = Uuid::from_u128(1);

    #[test]
    fn summaries_report_identity_text_and_module_kinds() {
        let text = r#"{"format_version": 2, "header": {"name": "Arena", "description": "A pack",
            "uuid": "00000000-0000-0000-0000-000000000001", "version": [1, 2, 3]},
            "modules": [{"type": "data"}, {"type": "script"}],
            "dependencies": [
                {"uuid": "00000000-0000-0000-0000-000000000001", "version": [1, 0, 0]},
                {"module_name": "@minecraft/server", "version": "1.7.0"}
            ]}"#;
        let summary = summarize_manifest(text.as_bytes()).unwrap();
        assert_eq!(summary.dependencies, [ID]);
        assert_eq!(
            summary.script_dependencies,
            [("@minecraft/server".into(), "1.7.0".into())]
        );
        assert_eq!(summary.id, ID);
        assert_eq!(summary.version, [1, 2, 3]);
        assert_eq!(
            (summary.name.as_str(), summary.description.as_str()),
            ("Arena", "A pack")
        );
        assert!(summary.behaviour && !summary.resources);
        let resources = text.replace("\"data\"", "\"resources\"");
        let summary = summarize_manifest(resources.as_bytes()).unwrap();
        assert!(summary.resources && summary.behaviour);
        assert!(summarize_manifest(b"{").is_err());
    }

    #[test]
    fn pack_version_components_stop_at_u16_max() {
        for component in 0..3 {
            let mut parts = [0_u32; 3];
            parts[component] = 65536;
            assert_eq!(Version::from_value(&serde_json::json!(parts)), None);
            parts[component] = 65535;
            assert_eq!(
                Version::from_value(&serde_json::json!(parts)),
                Some(Version(parts))
            );
        }
    }

    #[test]
    #[cfg(feature = "handoff")]
    fn server_identity_policy_still_validates_manifest_and_selected_metadata() {
        let valid = manifest("2", "[1, 2, 3]", r#"{"type":"resources"}"#);
        let check = |text: &str, version: &str| {
            read_manifest_with_policy(
                text.as_bytes(),
                Uuid::from_u128(2),
                &IdentityPolicy::ServerAdvertisement(version.into()),
            )
        };
        assert!(check(&valid, "9.8.7").is_ok());
        assert_eq!(
            check(&valid, "invalid").err(),
            Some(AdmissionError::InvalidVersion)
        );
        assert_eq!(
            check(&valid.replace(&ID.to_string(), "invalid"), "9.8.7").err(),
            Some(AdmissionError::MalformedManifest),
        );
        assert_eq!(
            check(&manifest("2", "[1, 2]", r#"{"type":"resources"}"#), "9.8.7").err(),
            Some(AdmissionError::InvalidVersion),
        );
        assert_eq!(
            check(&manifest("2", "[1, 2, 3]", r#"{"type":"data"}"#), "9.8.7").err(),
            Some(AdmissionError::InvalidModules),
        );
    }

    fn manifest(format: &str, version: &str, modules: &str) -> String {
        format!(
            r#"{{"format_version": {format}, "header": {{"uuid": "{ID}", "version": {version},
            "unknown": true}}, "modules": [{modules}], "dependencies": [{{"module_name": "@x"}}],
            "extra": {{}}}}"#
        )
    }

    #[test]
    fn numeric_formats_one_to_three_read_the_current_header_and_ignore_unknown_fields() {
        let resources = r#"{"type": "resources"}, {"type": "script", "language": "js"}"#;
        // The client reads a number's literal text as a semantic version and truncates it for the
        // legacy parser, so 2.5 is format 2 while 2e0 is not a version at all.
        for (format, version) in [
            ("1", "[1, 2, 3]"),
            ("2", "[1, 2, 3]"),
            ("2.0", "[1, 2, 3]"),
            ("2.5", "[1, 2, 3]"),
            ("3", "\"1.2.3\""),
            ("3.0", "[1, 2, 3]"),
            ("\"3.0.0\"", "[1, 2, 3]"),
            ("[3, 0, 0]", "[1, 2, 3]"),
        ] {
            let text = manifest(format, version, resources);
            assert!(
                read_manifest(text.as_bytes(), ID, Version([1, 2, 3])).is_ok(),
                "format {format}"
            );
        }
        for format in [
            "4", "3.1", "2e0", "-2.0", "1e100", "\"4.0\"", "\"x\"", "[2, 0]", "{}",
        ] {
            let text = manifest(format, "[1, 2, 3]", resources);
            assert_eq!(
                read_manifest(text.as_bytes(), ID, Version([1, 2, 3])).err(),
                Some(AdmissionError::UnsupportedManifestFormat),
                "format {format}"
            );
        }
    }

    #[test]
    fn manifests_with_escaped_keys_are_read_like_their_unescaped_text() {
        // Every key and value is written with escapes, as some servers' packs do.
        let escaped: String = manifest("2", "[1, 2, 3]", r#"{"type": "resources"}"#)
            .split('"')
            .enumerate()
            .map(|(index, part)| {
                if index % 2 == 1 {
                    part.chars()
                        .map(|c| format!("\\u{:04x}", c as u32))
                        .collect()
                } else {
                    part.to_owned()
                }
            })
            .collect::<Vec<String>>()
            .join("\"");
        assert!(!escaped.contains("format_version"));
        assert!(read_manifest(escaped.as_bytes(), ID, Version([1, 2, 3])).is_ok());
    }

    #[test]
    fn string_and_array_formats_below_three_read_the_format_zero_header() {
        // The legacy parser reads these as format 0, whose header names the pack `pack_id`.
        for format in ["\"2\"", "\"2.0\"", "\"2.0.0\"", "[2, 0, 0]"] {
            let text = manifest(format, "[1, 2, 3]", r#"{"type": "resources"}"#);
            assert_eq!(
                read_manifest(text.as_bytes(), ID, Version([1, 2, 3])).err(),
                Some(AdmissionError::MalformedManifest),
                "format {format}"
            );
        }
        let format_zero = format!(
            r#"{{"format_version": "2.0", "header": {{"pack_id": "{ID}", "packs_version": "1.2.3",
            "modules": [{{"type": "resources"}}]}}}}"#
        );
        assert!(read_manifest(format_zero.as_bytes(), ID, Version([1, 2, 3])).is_ok());
        let unversioned = format_zero.replace(r#""format_version": "2.0", "#, "");
        assert!(read_manifest(unversioned.as_bytes(), ID, Version([1, 2, 3])).is_ok());
    }

    #[test]
    fn manifests_older_than_format_two_load_definitions_for_engines_before_1_13() {
        for (format, minimum, expected) in [
            ("2", "[1, 16, 0]", Some([1, 16, 0])),
            ("3", "\"1.16.0\"", Some([1, 16, 0])),
            ("2", "null", None),
            ("2", "\"x\"", None),
            ("1", "[1, 8, 0]", Some([1, 8, 0])),
            ("1", "[1, 12, 5]", Some([1, 12, 5])),
            ("1.9", "[1, 13, 0]", Some([1, 12, 0])),
            ("1", "null", Some([1, 2, 5])),
            ("1", "\"x\"", None),
            // Text below three reads as format 0.
            ("\"2\"", "null", Some([1, 2, 5])),
        ] {
            let text = format!(
                r#"{{"format_version": {format}, "header": {{"min_engine_version": {minimum}}}}}"#
            );
            assert_eq!(engine_version(text.as_bytes()), expected, "{text}");
        }
    }

    #[test]
    fn rejects_identity_mismatch_and_behavior_only_packs() {
        let text = manifest("2", "[1, 2, 3]", r#"{"type": "resources"}"#);
        assert_eq!(
            read_manifest(text.as_bytes(), ID, Version([1, 2, 4])).err(),
            Some(AdmissionError::ManifestIdentityMismatch)
        );
        let text = manifest("2", "[1, 2, 3]", r#"{"type": "data"}"#);
        assert_eq!(
            read_manifest(text.as_bytes(), ID, Version([1, 2, 3])).err(),
            Some(AdmissionError::InvalidModules)
        );
    }

    #[test]
    fn versions_parse_with_the_client_grammar() {
        assert_eq!(Version::parse("1.0.0-beta"), Some(Version([1, 0, 0])));
        assert_eq!(Version::parse("1.0"), Some(Version([1, 0, 0])));
        assert_eq!(Version::parse("2"), Some(Version([2, 0, 0])));
        assert_eq!(Version::parse("01.0.11"), None);
        assert_eq!(Version::parse("x.0.0"), None);
    }

    #[test]
    fn partial_selected_version_matches_the_manifest_triple() {
        let text = manifest("2", "[1, 0, 0]", r#"{"type": "resources"}"#);
        assert!(read_manifest(text.as_bytes(), ID, Version::parse("1.0").unwrap()).is_ok());
        let text = manifest("2", "\"1.0\"", r#"{"type": "resources"}"#);
        assert!(read_manifest(text.as_bytes(), ID, Version::parse("1.0.0").unwrap()).is_ok());
    }
}
