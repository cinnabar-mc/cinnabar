//! Admission and bounded comparison of item user data.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use bedrock_protocol_1_26_70::wire::{self, MAX_NBT_DEPTH};
use sha2::{Digest, Sha256};

use super::nbt_edit::EMPTY_USER_DATA;
use super::{read_i32_le, read_u8, read_u16_le, skip_le_payload, skip_le_string};

/// Received items whose user data was replaced since the client started.
static UNREADABLE_USER_DATA: AtomicU64 = AtomicU64::new(0);

/// The user data an item received from the server keeps. A length prefix frames the data, so
/// unreadable contents leave the rest of the packet intact: they are counted, logged at each
/// doubling of the count, and replaced with an empty buffer. Every item may carry that one, while
/// an envelope needs a blocking tick for shields, which cannot be told apart here.
pub(crate) fn readable_user_data(extra: &[u8]) -> &[u8] {
    let Err(reason) = check_user_data(extra) else {
        return extra;
    };
    let total = UNREADABLE_USER_DATA.fetch_add(1, Ordering::Relaxed) + 1;
    if total.is_power_of_two() {
        tracing::warn!(
            reason,
            bytes = extra.len(),
            total,
            "dropping unreadable item user data"
        );
    }
    &[]
}

/// Checks the marker and the compound it may introduce. The block lists and shield tick that
/// follow stay unchecked.
fn check_user_data(extra: &[u8]) -> Result<(), &'static str> {
    if extra.is_empty() {
        return Ok(());
    }
    let marker = extra.first_chunk().ok_or("truncated marker")?;
    match i16::from_le_bytes(*marker) {
        0 => Ok(()),
        -1 => match extra.get(2) {
            None => Err("missing version"),
            Some(1) => wire::Reader::new(&extra[3..])
                .read_nbt(wire::NbtVariant::Persistent)
                .map(|_| ())
                .map_err(|_| "malformed compound"),
            Some(_) => Err("unsupported version"),
        },
        _ => Err("unknown marker"),
    }
}

/// Compares typed NBT independently of compound order and restriction-list order.
/// Restriction names are compared directly; resolving block-name aliases needs a block registry.
/// Malformed, excessive or duplicate-key data returns `None`.
#[must_use]
pub fn item_user_data_equal(left: &[u8], right: &[u8]) -> Option<bool> {
    let (left, right) = (read_extra(left)?, read_extra(right)?);
    Some(left.0.reflexive && right.0.reflexive && left == right)
}

/// Whether `extra` is one complete item user-data envelope: an optional compound, both
/// restriction lists and at most a shield's blocking tick, with nothing left over.
#[must_use]
pub(crate) fn item_user_data_complete(extra: &[u8]) -> bool {
    read_extra(extra).is_some()
}

/// Digests one complete envelope so that data [`item_user_data_equal`] calls equal shares a
/// digest. Unlike that comparison, data holding a NaN matches itself.
#[must_use]
pub(crate) fn item_user_data_identity(extra: &[u8]) -> Option<[u8; 32]> {
    let (value, place, destroy, blocking) = read_extra(extra)?;
    let mut hash = Sha256::new();
    hash.update(value.digest);
    for names in [place, destroy] {
        hash.update((names.len() as u32).to_le_bytes());
        for name in names {
            hash.update((name.len() as u32).to_le_bytes());
            hash.update(name);
        }
    }
    hash.update(blocking.to_le_bytes());
    Some(hash.finalize().into())
}

/// One of the two block-restriction lists that trail an item's user-data compound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemBlockList {
    /// `canPlaceOn`: blocks an adventure player may place this item against.
    CanPlaceOn,
    /// `canBreak` (CanDestroy): blocks an adventure player may destroy holding this item.
    CanDestroy,
}

/// The block identifiers in one restriction list of an item's user data. A name without a
/// namespace names a vanilla block, so it gains the `minecraft:` namespace.
///
/// Empty user data has empty lists. Malformed data, a non-UTF-8 name, or a list larger than
/// the remaining bytes returns `None`.
#[must_use]
pub fn item_block_list(extra: &[u8], list: ItemBlockList) -> Option<Vec<Cow<'_, str>>> {
    if extra.len() > crate::MAX_ITEM_NBT_BYTES {
        return None;
    }
    let extra: &[u8] = if extra.is_empty() {
        &EMPTY_USER_DATA
    } else {
        extra
    };
    let marker = i16::from_le_bytes(extra.get(..2)?.try_into().ok()?);
    let mut cursor = extra.get(2..)?;
    match marker {
        0 => {}
        -1 => {
            if read_u8(&mut cursor)? != 1 || read_u8(&mut cursor)? != 10 {
                return None;
            }
            skip_le_string(&mut cursor)?;
            skip_le_payload(&mut cursor, 10, 0)?;
        }
        _ => return None,
    }
    let place = read_restrictions(&mut cursor)?;
    let names = match list {
        ItemBlockList::CanPlaceOn => place,
        ItemBlockList::CanDestroy => read_restrictions(&mut cursor)?,
    };
    names
        .into_iter()
        .map(|name| {
            let name = std::str::from_utf8(name).ok()?;
            Some(if name.contains(':') {
                Cow::Borrowed(name)
            } else {
                Cow::Owned(format!("{}:{name}", crate::world::VANILLA_NAMESPACE))
            })
        })
        .collect()
}

/// A compact typed fingerprint; NaN-containing data never compares equal.
#[derive(Debug, Eq, PartialEq)]
struct Identity {
    digest: [u8; 32],
    reflexive: bool,
}

type Restrictions<'a> = BTreeSet<&'a [u8]>;
type Extra<'a> = (Identity, Restrictions<'a>, Restrictions<'a>, i64);

/// Reads a complete item-data envelope and normalizes its restriction lists.
fn read_extra(extra: &[u8]) -> Option<Extra<'_>> {
    if extra.len() > crate::MAX_ITEM_NBT_BYTES {
        return None;
    }
    let extra: &[u8] = if extra.is_empty() {
        &EMPTY_USER_DATA
    } else {
        extra
    };
    let marker = i16::from_le_bytes(extra.get(..2)?.try_into().ok()?);
    let mut cursor = extra.get(2..)?;
    let value = match marker {
        0 => read_identity(&mut &[0][..], 10, 0)?,
        -1 => {
            if read_u8(&mut cursor)? != 1 || read_u8(&mut cursor)? != 10 {
                return None;
            }
            skip_le_string(&mut cursor)?;
            read_identity(&mut cursor, 10, 0)?
        }
        _ => return None,
    };
    let place = read_restrictions(&mut cursor)?;
    let destroy = read_restrictions(&mut cursor)?;
    let blocking = match cursor {
        [] => 0,
        bytes if bytes.len() == size_of::<i64>() => i64::from_le_bytes(bytes.try_into().ok()?),
        _ => return None,
    };
    Some((value, place, destroy, blocking))
}

/// Reads a bounded set of length-prefixed restriction names without copying them.
fn read_restrictions<'a>(cursor: &mut &'a [u8]) -> Option<Restrictions<'a>> {
    let count = usize::try_from(read_i32_le(cursor)?).ok()?;
    if count > cursor.len() / size_of::<u16>() {
        return None;
    }
    let mut names = BTreeSet::new();
    for _ in 0..count {
        let length = usize::from(read_u16_le(cursor)?);
        names.insert(cursor.get(..length)?);
        *cursor = cursor.get(length..)?;
    }
    Some(names)
}

/// Hashes typed contents once, retaining only compound keys and child fingerprints.
fn read_identity(cursor: &mut &[u8], kind: u8, depth: u32) -> Option<Identity> {
    if depth > MAX_NBT_DEPTH {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update([kind]);
    let mut reflexive = true;
    match kind {
        5 | 6 => hash_float(&mut hash, cursor, kind, &mut reflexive)?,
        9 => {
            let element = read_u8(cursor)?;
            let count = usize::try_from(read_i32_le(cursor)?).ok()?;
            if element > 12
                || (element == 0 && count != 0)
                || count > cursor.len()
                || (count != 0 && depth == MAX_NBT_DEPTH)
            {
                return None;
            }
            hash.update([element]);
            hash.update((count as u32).to_le_bytes());
            match element {
                1..=4 => {
                    let width = match element {
                        1 => 1,
                        2 => 2,
                        3 => 4,
                        _ => 8,
                    };
                    let length = count.checked_mul(width)?;
                    hash.update(cursor.get(..length)?);
                    *cursor = cursor.get(length..)?;
                }
                5 | 6 => {
                    for _ in 0..count {
                        hash_float(&mut hash, cursor, element, &mut reflexive)?;
                    }
                }
                _ => {
                    for _ in 0..count {
                        let child = read_identity(cursor, element, depth.checked_add(1)?)?;
                        hash.update(child.digest);
                        reflexive &= child.reflexive;
                    }
                }
            }
        }
        10 => {
            let mut fields = BTreeMap::new();
            loop {
                let field = read_u8(cursor)?;
                if field == 0 {
                    break;
                }
                let length = usize::from(read_u16_le(cursor)?);
                let name = cursor.get(..length)?;
                *cursor = cursor.get(length..)?;
                let child = read_identity(cursor, field, depth.checked_add(1)?)?;
                if fields.insert(name, child).is_some() {
                    return None;
                }
            }
            hash.update((fields.len() as u32).to_le_bytes());
            for (name, child) in fields {
                hash.update((name.len() as u32).to_le_bytes());
                hash.update(name);
                hash.update(child.digest);
                reflexive &= child.reflexive;
            }
        }
        _ => {
            let start = *cursor;
            skip_le_payload(cursor, kind, 0)?;
            hash.update(start.get(..start.len() - cursor.len())?);
        }
    }
    Some(Identity {
        digest: hash.finalize().into(),
        reflexive,
    })
}

/// Hashes numeric float equality, normalizing signed zero and recording NaN.
fn hash_float(hash: &mut Sha256, cursor: &mut &[u8], kind: u8, reflexive: &mut bool) -> Option<()> {
    if kind == 5 {
        let value = f32::from_le_bytes(cursor.get(..4)?.try_into().ok()?);
        *cursor = cursor.get(4..)?;
        *reflexive &= !value.is_nan();
        hash.update(if value == 0.0 { 0 } else { value.to_bits() }.to_le_bytes());
    } else {
        let value = f64::from_le_bytes(cursor.get(..8)?.try_into().ok()?);
        *cursor = cursor.get(8..)?;
        *reflexive &= !value.is_nan();
        hash.update(if value == 0.0 { 0 } else { value.to_bits() }.to_le_bytes());
    }
    Some(())
}

#[cfg(test)]
mod tests;
