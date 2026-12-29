use std::{collections::HashMap, sync::Arc};

use zeroize::Zeroizing;

use super::MountedSubpack;
use crate::{
    AdmissionError,
    crypto::{ContentKey, FileKeys, contents_file_keys, decrypted_file_keys, is_encrypted_index},
    pack::{EntryIndex, ValidatedPack, read_entry},
};

const MAX_CONTENTS_INDEX_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const CONTENTS_INDEX_NAME: &str = "contents.json";

pub(super) struct ArchiveKey {
    pub(super) cipher: ContentKey,
    pub(super) legacy: Option<ContentKey>,
    pub(super) requires_encrypted_index: bool,
}

impl ArchiveKey {
    /// Keeps both interpretations of an advertised key until an index identifies its cipher.
    #[cfg(feature = "handoff")]
    pub(super) fn advertised(bytes: &[u8]) -> Result<Option<Self>, AdmissionError> {
        if bytes.is_empty() {
            return Ok(None);
        }
        let cipher = ContentKey::new(bytes).ok_or(AdmissionError::InvalidContentKey)?;
        Ok(Some(Self {
            legacy: cipher.legacy_fallback(bytes),
            cipher,
            requires_encrypted_index: !ContentKey::valid_legacy_length(bytes),
        }))
    }
}

type IndexEntry<'a> = (&'a str, Option<&'a EntryIndex>);
type KeyPositions = HashMap<Box<str>, usize>;

/// Matches the index name within the chosen directory.
pub(super) fn is_contents_index(path: &str, subpack: MountedSubpack<'_>) -> bool {
    let name = if subpack.folder.is_empty() {
        Some(path)
    } else {
        subpack.logical_path(path)
    };
    name.is_some_and(|name| name.eq_ignore_ascii_case(CONTENTS_INDEX_NAME))
}

/// Prefers usable indexes in the declared folder, then usable aliases in ZIP order.
pub(super) fn loose_index<'a>(
    indexes: impl Iterator<Item = IndexEntry<'a>>,
    subpack: MountedSubpack<'_>,
) -> Option<IndexEntry<'a>> {
    indexes
        .filter(|(path, _)| is_contents_index(path, subpack))
        .min_by_key(|(path, entry)| {
            (
                entry.is_none(),
                entry.map(|entry| subpack.priority(path, entry)),
            )
        })
}

/// Selects a mounted index, preferring a readable archived member over a loose file.
pub(super) fn selected_index<'a>(
    pack: &'a ValidatedPack,
    loose_indexes: impl Iterator<Item = IndexEntry<'a>>,
    subpack: MountedSubpack<'_>,
    unreadable_archived_index: bool,
) -> Result<Option<IndexEntry<'a>>, AdmissionError> {
    let archived = pack.index.files.iter().find_map(|(path, entry)| {
        (entry.member.is_some() && is_contents_index(path, subpack))
            .then_some((path.as_ref(), Some(entry)))
    });
    let index = archived.or_else(|| loose_index(loose_indexes, subpack));
    if unreadable_archived_index && index.is_none_or(|(_, entry)| entry.is_none()) {
        return Err(AdmissionError::MissingContentsIndex);
    }
    Ok(index)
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
        if is_encrypted_index(&body) {
            return Ok((
                contents_file_keys(&body, &key.cipher, key.legacy.as_ref())?,
                true,
            ));
        }
        match decrypted_file_keys(&body) {
            Ok(keys) => return Ok((keys, false)),
            Err(AdmissionError::MalformedContentsIndex) => {}
            Err(error) => return Err(error),
        }
    }
    Ok((
        contents_file_keys(&raw, &key.cipher, key.legacy.as_ref())?,
        encrypted,
    ))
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
    selected: MountedSubpack<'_>,
    subpack_keys: &KeyPositions,
) {
    for (path, entry) in rooted.iter_mut() {
        if path.eq_ignore_ascii_case(CONTENTS_INDEX_NAME) {
            continue;
        }
        entry.key = file_binding(path, entry, |path| {
            selected
                .logical_path(path)
                .and_then(|logical| subpack_keys.get(logical))
        })
        .or_else(|| file_binding(path, entry, |path| root_keys.get(path)));
    }
}
