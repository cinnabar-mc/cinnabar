//! Active pack lists and histories are committed together with the unpacked folders.

use super::{
    Change, MAX_MANIFEST_BYTES, PackKind, PackSummary, Path, PathBuf, Read, Value, WorldError,
    failed, files, fs, io, json, write_private,
};

/// A missing document is distinct from an existing empty list when rolling back.
fn snapshot(path: &Path) -> Result<Option<Vec<u8>>, WorldError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(format!("read pack metadata: {error}"))),
    };
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| failed(format!("read pack metadata: {error}")))?;
    check_size(&bytes)?;
    Ok(Some(bytes))
}

/// Reject documents too large to read back after a change.
fn check_size(bytes: &[u8]) -> Result<(), WorldError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(WorldError::Rejected(
            "the world's pack list or history is too large".into(),
        ));
    }
    Ok(())
}

/// Never overwrite a list the player may need to repair.
pub(super) fn read_entries(level: &Path, kind: PackKind) -> Result<Vec<Value>, WorldError> {
    let Some(bytes) = snapshot(&level.join(files(kind).list))? else {
        return Ok(Vec::new());
    };
    match PackSummary::parse_world_document(&bytes) {
        Ok(Value::Array(entries)) => Ok(entries),
        _ => Err(WorldError::Rejected(
            "the world's pack list cannot be read".into(),
        )),
    }
}

/// Updates one history row per header identity, preserving unrelated packs, localized names,
/// marketplace information and unknown fields. Removing a pack does not erase its history.
fn history(before: Option<&[u8]>, change: &Change) -> Result<Value, WorldError> {
    let invalid = || WorldError::Rejected("the world's pack history cannot be read".into());
    let mut document = match before {
        Some(bytes) => PackSummary::parse_world_document(bytes).map_err(|_| invalid())?,
        None => json!({"packs":[]}),
    };
    if !document.is_object() || document.get("packs").is_none() {
        return Err(invalid());
    }
    if document["packs"].is_null() {
        document["packs"] = json!([]);
    }
    let rows = document["packs"].as_array_mut().ok_or_else(invalid)?;
    for pack in &change.packs {
        let summary = &pack.summary;
        let id = summary.id.to_string();
        let matches = |row: &Value| {
            row["uuid"]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(&id))
        };
        let at = rows.iter().position(matches).unwrap_or(rows.len());
        let mut row = rows.get(at).cloned().unwrap_or_else(|| json!({}));
        rows.retain(|row| !matches(row));
        row["uuid"] = json!(id);
        row["version"] = json!(summary.version);
        if !row["name"].is_object() {
            row["name"] = json!(summary.name);
        }
        if !row["can_be_redownloaded"].is_boolean() {
            row["can_be_redownloaded"] = json!(false);
        }
        if let Some(count) = summary.subpacks_count {
            row["subpacks_count"] = json!(count);
        } else {
            row.as_object_mut().unwrap().remove("subpacks_count");
        }
        rows.insert(at, row);
    }
    Ok(document)
}

/// A validated replacement and the original bytes, including any comments.
pub(super) struct Document {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
}

/// Prepares every replacement before moving any pack folders.
pub(super) fn plan(level: &Path, changes: &[Change]) -> Result<Vec<Document>, WorldError> {
    let mut documents = Vec::new();
    for change in changes {
        let names = files(change.kind);
        if change.before != change.after {
            let path = level.join(names.list);
            documents.push(Document {
                before: snapshot(&path)?,
                path,
                after: encode(&change.after)?,
            });
        }
        if !change.packs.is_empty() {
            let path = level.join(names.history);
            let before = snapshot(&path)?;
            let after = encode(&history(before.as_deref(), change)?)?;
            documents.push(Document {
                path,
                before,
                after,
            });
        }
    }
    Ok(documents)
}

/// Restores both lists and histories on a failed install, including originally absent files.
pub(super) fn publish(documents: Vec<Document>) -> Result<(), WorldError> {
    for (at, document) in documents.iter().enumerate() {
        if let Err(error) = replace(&document.path, &document.after) {
            for saved in documents[..at].iter().rev() {
                let result = match &saved.before {
                    Some(bytes) => replace(&saved.path, bytes),
                    None => fs::remove_file(&saved.path).map_err(|e| failed(e.to_string())),
                };
                if let Err(error) = result {
                    tracing::error!(%error,"could not restore world pack metadata");
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

/// Formats a list or history within the same bounds used for loading.
fn encode(value: &(impl serde::Serialize + ?Sized)) -> Result<Vec<u8>, WorldError> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| failed(format!("write pack metadata: {error}")))?;
    check_size(&bytes)?;
    Ok(bytes)
}

/// Makes a single priority change without modifying history.
pub(super) fn write_entries(
    level: &Path,
    kind: PackKind,
    entries: &[Value],
) -> Result<(), WorldError> {
    replace(&level.join(files(kind).list), &encode(entries)?)
}

/// Publishes one complete document with a same-directory rename.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), WorldError> {
    let temporary = path.with_extension("json.cinnabar");
    write_private(&temporary, bytes)
        .and_then(|()| fs::rename(&temporary, path))
        .map_err(|error| failed(format!("write pack metadata: {error}")))
}
