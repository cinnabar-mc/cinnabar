//! The items a container item carries in its user data, as its hover text lists them.

use std::sync::Arc;

use super::{
    compound_field, decode_extra_nbt, display::read_text, read_i32_le, read_u8, read_u16_le,
    root_tag, skip_le_payload,
};

/// Leading `Items` entries hover text describes; it only counts the rest.
pub(super) const LISTED_CONTAINED_ITEMS: usize = 5;

const TAG_BYTE: u8 = 1;
const TAG_SHORT: u8 = 2;
const TAG_STRING: u8 = 8;
const TAG_LIST: u8 = 9;
const TAG_COMPOUND: u8 = 10;

/// The stored auxiliary value that matches any variant, which a loaded stack replaces with 0.
const ANY_AUX: u16 = 0x7fff;

/// One item stored in a container item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainedItem {
    /// The lower-case, namespaced item name, not checked against any registry.
    pub identifier: Arc<str>,
    pub metadata: u32,
    pub count: u8,
    /// Its own `display.Name`.
    pub custom_name: Option<Arc<str>>,
}

/// A container item's root `Items` list, reduced to what hover text shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainedItems {
    /// The first five entries in stored order. An entry that names no item
    /// or has no count is `None` and still takes its place.
    pub listed: Vec<Option<ContainedItem>>,
    /// Entries after the listed ones, whatever they hold.
    pub unlisted: usize,
}

/// Reads a container item's `Items` list; an absent or malformed list reads as empty.
#[must_use]
pub(super) fn item_contents(extra_data: &[u8]) -> ContainedItems {
    read_contents(extra_data).unwrap_or_default()
}

/// Walks the whole list so its stated length is only trusted when the data holds that many.
fn read_contents(extra_data: &[u8]) -> Option<ContainedItems> {
    let mut cursor = decode_extra_nbt(extra_data)?;
    let mut list = root_tag(&mut cursor, TAG_LIST, b"Items")?;
    let element = read_u8(&mut list)?;
    let count = usize::try_from(read_i32_le(&mut list)?).ok()?;
    let mut contents = ContainedItems::default();
    for index in 0..count {
        let entry = list;
        skip_le_payload(&mut list, element, 2)?;
        if index < LISTED_CONTAINED_ITEMS {
            contents.listed.push(
                (element == TAG_COMPOUND)
                    .then(|| read_item(entry))
                    .flatten(),
            );
        } else {
            contents.unlisted += 1;
        }
    }
    Some(contents)
}

/// Reads one stored stack from its compound body.
fn read_item(body: &[u8]) -> Option<ContainedItem> {
    let field = |tag, name: &[u8]| compound_field(&mut { body }, tag, name);
    let name = read_text(&mut field(TAG_STRING, b"Name")?)?;
    let count = field(TAG_BYTE, b"Count").and_then(|mut value| read_u8(&mut value))?;
    if name.is_empty() || count == 0 {
        return None;
    }
    let metadata = field(TAG_SHORT, b"Damage")
        .and_then(|mut value| read_u16_le(&mut value))
        .filter(|aux| *aux < ANY_AUX)
        .unwrap_or(0);
    let custom_name = field(TAG_COMPOUND, b"tag")
        .and_then(|mut tag| compound_field(&mut tag, TAG_COMPOUND, b"display"))
        .and_then(|mut display| compound_field(&mut display, TAG_STRING, b"Name"))
        .and_then(|mut value| read_text(&mut value));
    Some(ContainedItem {
        identifier: namespaced(&name),
        metadata: metadata.into(),
        count,
        custom_name,
    })
}

/// Item names compare in lower case and default to the `minecraft` namespace.
fn namespaced(name: &str) -> Arc<str> {
    let name = name.to_ascii_lowercase();
    if name.contains(':') {
        name.into()
    } else {
        format!("minecraft:{name}").into()
    }
}

#[cfg(test)]
mod tests;
