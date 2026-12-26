//! Writes a family's merged definitions as source files the entity compiler admits.

use serde_json::{Map, Value};

/// Room for the root object around the definitions.
const ROOT_BYTES: usize = 64;

/// Serializes `definitions` under `key` into files of at most
/// `assets::MAX_ENTITY_SOURCE_BYTES` each, so one large pack stack does not exceed the per-file
/// bound and lose the whole family. The first file is `merged`, later ones `<stem>_<n>.json`.
/// A single definition larger than the bound gets a file of its own.
pub(super) fn split(
    merged: &str,
    key: &str,
    definitions: Map<String, Value>,
) -> Vec<(Box<str>, Vec<u8>)> {
    let limit = assets::MAX_ENTITY_SOURCE_BYTES - ROOT_BYTES - key.len();
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    for (name, definition) in definitions {
        let mut entry = serde_json::to_vec(&name).unwrap_or_default();
        entry.push(b':');
        if serde_json::to_writer(&mut entry, &definition).is_err() {
            continue;
        }
        match chunks.last_mut() {
            Some(chunk) if chunk.len() + 1 + entry.len() <= limit => {
                chunk.push(b',');
                chunk.extend(entry);
            }
            _ => chunks.push(entry),
        }
    }
    let stem = merged.strip_suffix(".json").unwrap_or(merged);
    chunks
        .into_iter()
        .enumerate()
        .map(|(index, entries)| {
            let path = if index == 0 {
                merged.into()
            } else {
                format!("{stem}_{index}.json").into()
            };
            let mut bytes =
                format!(r#"{{"format_version":"1.8.0",{}:{{"#, Value::from(key)).into_bytes();
            bytes.extend(entries);
            bytes.extend(b"}}");
            (path, bytes)
        })
        .collect()
}
