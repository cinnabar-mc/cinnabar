use std::{collections::HashMap, sync::Arc};

use zeroize::Zeroizing;

use super::selected_subpack_logical_path;
use crate::{
    AdmissionError,
    crypto::{ContentKey, contents_file_keys, is_encrypted_index},
    pack::{EntryIndex, ValidatedPack, read_entry},
};

const MAX_CONTENTS_INDEX_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const CONTENTS_INDEX_NAME: &str = "contents.json";

pub(super) struct ArchiveKey {
    pub(super) cipher: ContentKey,
    pub(super) requires_encrypted_index: bool,
}

type IndexEntry<'a> = (&'a str, Option<&'a EntryIndex>);
type FileKeys = HashMap<Box<str>, ContentKey>;
type KeyPositions = HashMap<Box<str>, usize>;

/// Matches the index name within the chosen directory.
pub(super) fn is_contents_index(path: &str, subpack: &str) -> bool {
    let name = if subpack.is_empty() {
        Some(path)
    } else {
        selected_subpack_logical_path(path, subpack)
    };
    name.is_some_and(|name| name.eq_ignore_ascii_case(CONTENTS_INDEX_NAME))
}

/// Keeps the first usable index, or a marker for a present but unreadable one.
pub(super) fn loose_index<'a>(
    indexes: impl Iterator<Item = IndexEntry<'a>>,
    subpack: &str,
) -> Option<IndexEntry<'a>> {
    let mut matches = indexes.filter(|(path, _)| is_contents_index(path, subpack));
    let first = matches.next()?;
    if first.1.is_some() {
        Some(first)
    } else {
        matches.find(|(_, entry)| entry.is_some()).or(Some(first))
    }
}

/// Returns listed keys and whether parsing used the advertised cipher.
pub(super) fn load_index_keys(
    pack: &ValidatedPack,
    key: Option<&ArchiveKey>,
    index: Option<IndexEntry<'_>>,
    root_keys: Option<&KeyPositions>,
) -> Result<(FileKeys, bool), AdmissionError> {
    let (Some(key), Some((path, entry))) = (key, index) else {
        return Ok((FileKeys::new(), false));
    };
    let entry = entry.ok_or(AdmissionError::MissingContentsIndex)?;
    let raw = Zeroizing::new(
        read_entry(&pack.zip, &pack.containers, entry, MAX_CONTENTS_INDEX_BYTES)
            .map_err(|_| AdmissionError::MalformedContentsIndex)?,
    );
    let encrypted = is_encrypted_index(&raw);
    // The root can list a subpack's index as an ordinary encrypted file.
    if !encrypted
        && let Some(binding) = root_keys.and_then(|keys| file_binding(path, entry, |p| keys.get(p)))
    {
        let mut body = Zeroizing::new(raw.to_vec());
        pack.keys[binding].decrypt(&mut body);
        let encrypted = is_encrypted_index(&body);
        if encrypted || pack_json::validate_jsonc(&body).is_ok() {
            return Ok((contents_file_keys(&body, &key.cipher)?, encrypted));
        }
    }
    Ok((contents_file_keys(&raw, &key.cipher)?, encrypted))
}

/// Moves the keys into the pack before its first clone.
pub(super) fn store_file_keys(keys: &mut Arc<Vec<ContentKey>>, entries: FileKeys) -> KeyPositions {
    let keys = Arc::get_mut(keys).expect("pack has not been shared");
    let mut positions = KeyPositions::with_capacity(entries.len());
    for (path, key) in entries {
        positions.insert(path, keys.len());
        keys.push(key);
    }
    positions
}

/// Prefers the archived member's spelling when it replaced a loose file.
fn file_binding<'a>(
    path: &str,
    entry: &EntryIndex,
    lookup: impl Fn(&str) -> Option<&'a usize>,
) -> Option<usize> {
    entry
        .member
        .as_ref()
        .and_then(|member| lookup(member.respelled_from.as_deref()?))
        .or_else(|| lookup(path))
        .copied()
}

/// The selected subpack's keys apply before root keys, for either member spelling.
pub(super) fn attach_file_keys(
    rooted: &mut HashMap<Box<str>, EntryIndex>,
    root_keys: &KeyPositions,
    selected: &str,
    subpack_keys: &KeyPositions,
) {
    for (path, entry) in rooted.iter_mut() {
        if path.eq_ignore_ascii_case(CONTENTS_INDEX_NAME) {
            continue;
        }
        entry.key = file_binding(path, entry, |path| {
            selected_subpack_logical_path(path, selected)
                .and_then(|logical| subpack_keys.get(logical))
        })
        .or_else(|| file_binding(path, entry, |path| root_keys.get(path)));
    }
}
