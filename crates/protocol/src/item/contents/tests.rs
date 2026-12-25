use super::*;

/// Appends a named tag header in fixed little-endian NBT.
fn named(out: &mut Vec<u8>, tag: u8, name: &str) {
    out.push(tag);
    out.extend((name.len() as u16).to_le_bytes());
    out.extend(name.as_bytes());
}

fn string(out: &mut Vec<u8>, name: &str, value: &str) {
    named(out, TAG_STRING, name);
    out.extend((value.len() as u16).to_le_bytes());
    out.extend(value.as_bytes());
}

/// Item user data whose root `Items` list states `count` elements and holds `body`.
fn list(element: u8, count: i32, body: &[u8]) -> Vec<u8> {
    let mut extra = vec![0xff, 0xff, 1, TAG_COMPOUND, 0, 0];
    named(&mut extra, TAG_LIST, "Items");
    extra.push(element);
    extra.extend(count.to_le_bytes());
    extra.extend(body);
    extra.push(0);
    extra
}

fn items(entries: &[Vec<u8>]) -> Vec<u8> {
    list(TAG_COMPOUND, entries.len() as i32, &entries.concat())
}

/// A stored stack's compound body, end tag included.
fn item(name: &str, count: u8, damage: i16) -> Vec<u8> {
    let mut out = Vec::new();
    named(&mut out, TAG_BYTE, "Count");
    out.push(count);
    named(&mut out, TAG_SHORT, "Damage");
    out.extend(damage.to_le_bytes());
    string(&mut out, "Name", name);
    out.push(0);
    out
}

fn entry(identifier: &str, metadata: u32, count: u8) -> Option<ContainedItem> {
    Some(ContainedItem {
        identifier: identifier.into(),
        metadata,
        count,
        custom_name: None,
    })
}

#[test]
fn lists_five_entries_in_stored_order_and_counts_the_rest() {
    let entries: Vec<_> = (1..=27)
        .map(|count| item("minecraft:dirt", count, 0))
        .collect();
    let contents = item_contents(&items(&entries));
    let counts: Vec<_> = contents
        .listed
        .iter()
        .map(|item| item.as_ref().unwrap().count)
        .collect();
    assert_eq!(counts, [1, 2, 3, 4, 5]);
    assert_eq!(contents.unlisted, 22);
    assert_eq!(item_contents(&items(&entries[..5])).unlisted, 0);
}

#[test]
fn reads_a_stored_items_name_aux_and_custom_name() {
    let mut renamed = item("Diamond_Sword", 1, 3);
    renamed.pop();
    named(&mut renamed, TAG_COMPOUND, "tag");
    named(&mut renamed, TAG_COMPOUND, "display");
    string(&mut renamed, "Name", "§cBlade");
    renamed.extend([0, 0, 0]);
    let contents = item_contents(&items(&[
        renamed,
        item("example:gem", 200, -1),
        item("minecraft:potion", 1, ANY_AUX as i16),
    ]));
    assert_eq!(
        contents.listed,
        [
            Some(ContainedItem {
                custom_name: Some("§cBlade".into()),
                ..entry("minecraft:diamond_sword", 3, 1).unwrap()
            }),
            entry("example:gem", 0, 200),
            entry("minecraft:potion", 0, 1),
        ]
    );
}

#[test]
fn unreadable_entries_keep_their_place() {
    let mut nameless = Vec::new();
    named(&mut nameless, TAG_BYTE, "Count");
    nameless.extend([1, 0]);
    let contents = item_contents(&items(&[
        item("minecraft:dirt", 0, 0),
        nameless,
        vec![0],
        item("", 1, 0),
        item("minecraft:stone", 2, 0),
        item("minecraft:dirt", 0, 0),
    ]));
    assert_eq!(
        contents.listed,
        [None, None, None, None, entry("minecraft:stone", 0, 2)]
    );
    assert_eq!(contents.unlisted, 1);

    let bytes = item_contents(&list(TAG_BYTE, 6, &[7; 6]));
    assert_eq!(bytes.listed, vec![None; 5]);
    assert_eq!(bytes.unlisted, 1);
}

#[test]
fn absent_empty_and_malformed_lists_hold_nothing() {
    let one = item("minecraft:dirt", 1, 0);
    let mut truncated = items(&[one.clone(), one.clone()]);
    truncated.truncate(truncated.len() - 4);
    for extra in [
        Vec::new(),
        vec![1, 2, 3],
        vec![0xff, 0xff, 1, TAG_COMPOUND, 0, 0, 0],
        items(&[]),
        list(0, 0, &[]),
        list(0, i32::MAX, &[]),
        list(TAG_COMPOUND, -1, &[]),
        list(TAG_COMPOUND, i32::MAX, &one),
        truncated,
    ] {
        assert_eq!(
            item_contents(&extra),
            ContainedItems::default(),
            "{extra:?}"
        );
    }
}
