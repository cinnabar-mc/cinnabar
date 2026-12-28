//! Merged reads of pack catalogs across the layered stack, for consumers that
//! need one view. `winning_files("ui/", "json")` feeds `json_ui::Catalog::overlay_text`;
//! `merged_sound_definitions` supplies the audio engine with versioned definitions.

use serde_json::{Map, Value};

use pack_json::parse_jsonc;

use crate::LayeredPackView;

pub const MAX_MERGED_ENTRIES: usize = 65_536;
pub const MAX_WINNING_FILES: usize = 1024;
pub const MAX_WINNING_BYTES: usize = 32 * 1024 * 1024;

/// Folds `object` into `merged`; a later (higher) layer replaces a key wholesale.
fn fold(merged: &mut Map<String, Value>, object: Map<String, Value>) {
    for (key, value) in object {
        if key == "format_version" {
            continue;
        }
        if merged.len() >= MAX_MERGED_ENTRIES && !merged.contains_key(&key) {
            continue;
        }
        merged.insert(key, value);
    }
}

/// Applies the file's own format rules before another layer can replace its version.
fn sound_definitions(mut root: Map<String, Value>) -> Option<Map<String, Value>> {
    let version = root
        .remove("format_version")
        .as_ref()
        .and_then(crate::manifest::Version::from_value)
        .map(|version| version.0);
    let (mut entries, flat) = match root.remove("sound_definitions") {
        Some(Value::Object(entries)) => (entries, false),
        Some(_) => return None,
        None if version.is_none_or(|v| v < [1, 14, 0]) => (root, true),
        None => return None,
    };
    // Unversioned sectioned catalogs already have the modern layout.
    if !flat && version.is_none_or(|v| v >= [1, 20, 20]) {
        return Some(entries);
    }
    for entry in entries.values_mut().filter_map(Value::as_object_mut) {
        if flat {
            entry.insert("__use_legacy_max_distance".into(), "true".into());
            if let Some(Value::Array(alternatives)) = entry.get_mut("sounds") {
                for item in alternatives.iter_mut().filter_map(Value::as_object_mut) {
                    item.remove("pitch");
                }
            }
        }
        // Older readers accepted only real-valued attenuation fields.
        for field in ["min_distance", "max_distance"] {
            if let Some(value) = entry.get_mut(field)
                && (value.is_i64() || value.is_u64())
            {
                *value = Value::from(0.0);
            }
        }
    }
    Some(entries)
}

impl LayeredPackView {
    /// Merges the object under `section` (the root when `None`) of every layer's
    /// copy of `path`. A layer that is unreadable or lacks the section is skipped.
    #[must_use]
    pub fn merged_json_object(&self, path: &str, section: Option<&str>) -> Map<String, Value> {
        let mut merged = Map::new();
        for layer in self.read_layers(path) {
            let Ok(mut root) = parse_jsonc::<Value>(&layer) else {
                continue;
            };
            let object = match section {
                Some(name) => root.get_mut(name).map(Value::take),
                None => Some(root),
            };
            if let Some(Value::Object(object)) = object {
                fold(&mut merged, object);
            }
        }
        merged
    }

    /// Merges `sounds/sound_definitions.json` across layers, accepting both the
    /// sectioned format and the legacy flat one; higher layers replace individual fields and whole sound arrays.
    #[must_use]
    pub fn merged_sound_definitions(&self) -> Map<String, Value> {
        let mut merged = Map::<String, Value>::new();
        for layer in self.read_layers_capped("sounds/sound_definitions.json", u64::MAX) {
            let Some(entries) = parse_jsonc(&layer).ok().and_then(sound_definitions) else {
                continue;
            };
            for (name, mut entry) in entries {
                if name == "format_version" {
                    continue;
                }
                if let Some(existing) = merged.get_mut(&name) {
                    if let (Value::Object(lower), Value::Object(higher)) =
                        (&mut *existing, &mut entry)
                    {
                        lower.append(higher);
                    } else {
                        *existing = entry;
                    }
                } else if merged.len() < MAX_MERGED_ENTRIES {
                    merged.insert(name, entry);
                }
            }
        }
        merged
    }

    /// Winning copy of every file under `prefix` with `extension`, in path order,
    /// bounded by file count and total bytes; unreadable files are skipped.
    #[must_use]
    pub fn winning_files(&self, prefix: &str, extension: &str) -> Vec<(String, Box<[u8]>)> {
        let mut files = Vec::new();
        let mut total = 0usize;
        for path in self.list(prefix) {
            let matches = path
                .rsplit_once('.')
                .is_some_and(|(_, found)| found.eq_ignore_ascii_case(extension));
            if !matches {
                continue;
            }
            let Some(bytes) = self.read(path) else {
                continue;
            };
            total = total.saturating_add(bytes.len());
            if files.len() >= MAX_WINNING_FILES || total > MAX_WINNING_BYTES {
                break;
            }
            files.push((path.to_owned(), bytes));
        }
        files
    }
}

#[cfg(all(test, feature = "handoff"))]
mod tests {
    use crate::{LayeredPackView, test_support::layered_pack_view};

    /// Owned copies of `files` as the fixture archive takes them.
    fn files(files: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
        files
            .iter()
            .map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
            .collect()
    }

    fn view(top: &[(&str, &str)], bottom: &[(&str, &str)]) -> LayeredPackView {
        layered_pack_view(&[&files(bottom), &files(top)])
    }

    // Mixed sectioned and legacy files merge by name with the higher layer winning.
    #[test]
    fn sound_definitions_merge_across_formats() {
        let view = view(
            &[(
                "sounds/sound_definitions.json",
                r#"{"format_version":"1.14.0","sound_definitions":{"a":{"v":"top"},"c":{"v":"c"}}}"#,
            )],
            &[(
                "sounds/sound_definitions.json",
                r#"{"a":{"v":"bottom"},"b":{"v":"b"}}"#,
            )],
        );
        let merged = view.merged_sound_definitions();
        assert_eq!(merged["a"]["v"], "top");
        assert_eq!(merged["b"]["v"], "b");
        assert_eq!(merged["c"]["v"], "c");
        assert!(!merged.contains_key("format_version"));
    }

    #[test]
    fn malformed_sound_section_cannot_replace_valid_lower_definitions() {
        let path = "sounds/sound_definitions.json";
        let packs = view(
            &[(
                path,
                r#"{"format_version":"1.14.0","sound_definitions":null,"click":{}}"#,
            )],
            &[(
                path,
                r#"{/* legacy */ "click":{"sounds":["sounds/click"]}}"#,
            )],
        );
        assert_eq!(
            packs.merged_sound_definitions()["click"]["sounds"][0],
            "sounds/click"
        );
    }

    #[test]
    fn sound_distance_and_pitch_upgrades_run_before_layers_merge() {
        let path = "sounds/sound_definitions.json";
        let packs = crate::test_support::layered_pack_view(&[
            &files(&[(path, r#"{"old":{"sounds":[{"name":"x","pitch":2}]}}"#)]),
            &files(&[(
                path,
                r#"{"format_version":"1.14.0","sound_definitions":{
                "middle":{"min_distance":2.5,"max_distance":32,"sounds":[{"name":"y","pitch":2}]}}}"#,
            )]),
            &files(&[(
                path,
                r#"{"format_version":[1,20,20],"sound_definitions":{
                "new":{"max_distance":32,"sounds":["z"]}}}"#,
            )]),
        ]);
        let merged = packs.merged_sound_definitions();
        assert_eq!(merged["old"]["__use_legacy_max_distance"], "true");
        assert!(merged["old"]["sounds"][0].get("pitch").is_none());
        assert_eq!(merged["middle"]["sounds"][0]["pitch"], 2);
        assert_eq!(merged["middle"]["min_distance"], 2.5);
        assert_eq!(merged["middle"]["max_distance"], 0.0);
        assert_eq!(merged["new"]["max_distance"], 32);
    }

    #[test]
    fn sound_overrides_inherit_fields_but_replace_alternative_arrays() {
        let path = "sounds/sound_definitions.json";
        let packs = view(
            &[(
                path,
                r#"{"format_version":"1.20.20","sound_definitions":{
            "cue":{"sounds":["new"]},"other":{"category":"player"}}}"#,
            )],
            &[(
                path,
                r#"{"format_version":"1.20.20","sound_definitions":{
                "cue":{"category":"neutral","sounds":["old","old2"]},"other":{"sounds":["keep"]}}}"#,
            )],
        );
        let merged = packs.merged_sound_definitions();
        assert_eq!(merged["cue"]["category"], "neutral");
        assert_eq!(merged["cue"]["sounds"], serde_json::json!(["new"]));
        assert_eq!(merged["other"]["sounds"], serde_json::json!(["keep"]));
    }

    #[test]
    fn section_merge_and_winning_files() {
        let view = view(
            &[
                (
                    "blocks.json",
                    r#"{"format_version":[1,1,0],"x":{"sound":"top"}}"#,
                ),
                ("ui/a.json", "{\"t\":1}"),
            ],
            &[
                ("blocks.json", r#"{"x":{"sound":"low"},"y":{}}"#),
                ("ui/a.json", "{\"b\":1}"),
                ("ui/b.json", "{}"),
                ("ui/c.txt", ""),
            ],
        );
        let blocks = view.merged_json_object("blocks.json", None);
        assert_eq!(blocks["x"]["sound"], "top");
        assert!(blocks.contains_key("y"));
        let files = view.winning_files("ui/", "json");
        let names: Vec<_> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["ui/a.json", "ui/b.json"]);
        assert_eq!(&*files[0].1, b"{\"t\":1}");
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    #[test]
    fn review_full_maps_still_accept_higher_layer_replacements() {
        let mut merged: Map<String, Value> = (0..MAX_MERGED_ENTRIES - 1)
            .map(|i| (format!("key{i}"), Value::Null))
            .collect();
        merged.insert("z".into(), Value::from("old"));
        let object = serde_json::from_str(r#"{"a_new":0,"z":"new"}"#).unwrap();
        fold(&mut merged, object);
        assert_eq!(merged["z"], "new");
        assert_eq!(merged.len(), MAX_MERGED_ENTRIES);
    }
}
