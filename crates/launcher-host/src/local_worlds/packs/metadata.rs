//! Active pack lists and histories are committed together with the unpacked folders.

use super::{
    Change, MAX_MANIFEST_BYTES, PackKind, PackSummary, Path, PathBuf, Read, Value, WorldError,
    failed, files, fs, io, json,
};
use std::io::Write;
use tempfile::{Builder, NamedTempFile, TempPath};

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
        row.as_object_mut().unwrap().remove("subpack");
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

/// A complete replacement and a rollback path, both on the destination filesystem.
pub(super) struct Document {
    path: PathBuf,
    replacement: TempPath,
    backup: Option<TempPath>,
}

/// Reserves a unique sibling so interrupted edits cannot block the next one.
fn sibling<T>(
    path: &Path,
    suffix: &str,
    create: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<NamedTempFile<T>> {
    Builder::new()
        .prefix(path.file_name().unwrap())
        .suffix(suffix)
        .make_in(path.parent().unwrap(), create)
}

/// Writes a private copy without truncating an existing file or following a link.
fn stage(path: &Path, suffix: &str, bytes: &[u8]) -> io::Result<TempPath> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = sibling(path, suffix, |candidate| options.open(candidate))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file.into_temp_path())
}

/// Reserves rollback storage before publishing. Filesystems without hard links
/// get a staged copy of the original, including comments and unknown fields.
fn prepare(path: PathBuf, before: Option<&[u8]>, after: &[u8]) -> io::Result<Document> {
    let replacement = stage(&path, ".cinnabar", after)?;
    let backup = if let Some(bytes) = before {
        let backup = sibling(&path, ".cinnabar.bak", |candidate| {
            fs::hard_link(&path, candidate)
        });
        Some(match backup {
            Ok(link) => link.into_temp_path(),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied
                ) =>
            {
                stage(&path, ".cinnabar.bak", bytes)?
            }
            Err(error) => return Err(error),
        })
    } else {
        None
    };
    Ok(Document {
        path,
        replacement,
        backup,
    })
}

/// Describes a staging or publication failure to the world editor.
fn write_error(error: io::Error) -> WorldError {
    failed(format!("write pack metadata: {error}"))
}

/// Stages every replacement before moving any pack folders.
pub(super) fn plan(level: &Path, changes: &[Change]) -> Result<Vec<Document>, WorldError> {
    let mut documents = Vec::new();
    for change in changes {
        let names = files(change.kind);
        if change.before != change.after {
            let path = level.join(names.list);
            let before = snapshot(&path)?;
            documents.push(
                prepare(path, before.as_deref(), &encode(&change.after)?).map_err(write_error)?,
            );
        }
        if !change.packs.is_empty() {
            let path = level.join(names.history);
            let before = snapshot(&path)?;
            let after = encode(&history(before.as_deref(), change)?)?;
            documents.push(prepare(path, before.as_deref(), &after).map_err(write_error)?);
        }
    }
    Ok(documents)
}

/// Rollback needs only renames and unlinks, even if publication exhausted the disk.
pub(super) fn publish(mut documents: Vec<Document>) -> Result<(), WorldError> {
    for (at, document) in documents.iter().enumerate() {
        if let Err(error) = fs::rename(&document.replacement, &document.path) {
            for saved in documents[..at].iter_mut().rev() {
                let result = match &mut saved.backup {
                    Some(backup) => {
                        // Leave the original available for recovery if even the rename fails.
                        backup.disable_cleanup(true);
                        fs::rename(backup, &saved.path)
                    }
                    None => fs::remove_file(&saved.path),
                };
                if let Err(error) = result {
                    tracing::error!(%error, "could not restore world pack metadata");
                }
            }
            return Err(write_error(error));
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

/// Automatic selection is represented by an absent folder.
pub(super) fn omit_empty_subpacks(entries: &mut [Value]) {
    for row in entries.iter_mut().filter_map(Value::as_object_mut) {
        if row.get("subpack").and_then(Value::as_str) == Some("") {
            row.remove("subpack");
        }
    }
}

/// Saves a list edit without modifying history.
pub(super) fn write_entries(
    level: &Path,
    kind: PackKind,
    mut entries: Vec<Value>,
) -> Result<(), WorldError> {
    omit_empty_subpacks(&mut entries);
    let path = level.join(files(kind).list);
    let temporary = stage(&path, ".cinnabar", &encode(&entries)?).map_err(write_error)?;
    fs::rename(temporary, path).map_err(write_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftover_replacements_and_backups_do_not_block_later_edits() {
        let dir = tempfile::tempdir().unwrap();
        let level = dir.path();
        let kind = PackKind::Resource;
        let path = level.join(files(kind).list);
        fs::write(&path, b"[]").unwrap();
        let abandoned = prepare(path.clone(), Some(b"[]"), b"abandoned").unwrap();
        let next = prepare(path.clone(), Some(b"[]"), b"[{}]").unwrap();
        publish(vec![next]).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"[{}]");
        write_entries(level, kind, vec![]).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"[]");
        assert_eq!(fs::read(&abandoned.replacement).unwrap(), b"abandoned");
        assert_eq!(fs::read(abandoned.backup.as_ref().unwrap()).unwrap(), b"[]");
    }

    #[test]
    fn failed_pack_publication_restores_the_original_file_and_removes_new_lists() {
        let dir = tempfile::tempdir().unwrap();
        let level = dir.path();
        let list = level.join(files(PackKind::Resource).list);
        let other = level.join(files(PackKind::Behaviour).list);
        let original = level.join("original");
        fs::write(&list, b"[] // preserved").unwrap();
        fs::hard_link(&list, &original).unwrap();
        let changes = [PackKind::Resource, PackKind::Behaviour].map(|kind| Change {
            kind,
            packs: vec![],
            before: vec![],
            after: vec![json!({})],
        });
        let documents = plan(level, &changes).unwrap();
        fs::create_dir(&other).unwrap();
        assert!(publish(documents).is_err());
        assert_eq!(fs::read(&list).unwrap(), b"[] // preserved");
        fs::write(&original, b"same file").unwrap();
        assert_eq!(fs::read(&list).unwrap(), b"same file");
        assert_eq!(fs::read_dir(level).unwrap().count(), 3);

        fs::remove_file(&list).unwrap();
        fs::remove_dir(&other).unwrap();
        let documents = plan(level, &changes).unwrap();
        fs::create_dir(&other).unwrap();
        assert!(publish(documents).is_err());
        assert!(!list.exists());
        assert_eq!(fs::read_dir(level).unwrap().count(), 2);
    }
}
