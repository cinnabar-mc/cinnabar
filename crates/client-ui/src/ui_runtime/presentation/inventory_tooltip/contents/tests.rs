use super::super::tooltip_lines;
use super::*;
use protocol::NetworkItemStack;

const BOX: &str = "minecraft:undyed_shulker_box";

/// Appends a named tag header in fixed little-endian NBT.
fn named(out: &mut Vec<u8>, tag: u8, name: &str) {
    out.push(tag);
    out.extend((name.len() as u16).to_le_bytes());
    out.extend(name.as_bytes());
}

fn string(out: &mut Vec<u8>, name: &str, value: &str) {
    named(out, 8, name);
    out.extend((value.len() as u16).to_le_bytes());
    out.extend(value.as_bytes());
}

/// A stack storing `(name, aux, count, custom name)` entries, below one lore line.
fn stack(entries: &[(&str, i16, u8, Option<&str>)]) -> NetworkItemStack {
    let mut extra = vec![0xff, 0xff, 1, 10, 0, 0];
    named(&mut extra, 9, "Items");
    extra.push(10);
    extra.extend((entries.len() as i32).to_le_bytes());
    for (name, aux, count, custom_name) in entries {
        string(&mut extra, "Name", name);
        named(&mut extra, 2, "Damage");
        extra.extend(aux.to_le_bytes());
        named(&mut extra, 1, "Count");
        extra.push(*count);
        if let Some(custom_name) = custom_name {
            named(&mut extra, 10, "tag");
            named(&mut extra, 10, "display");
            string(&mut extra, "Name", custom_name);
            extra.extend([0, 0]);
        }
        extra.push(0);
    }
    named(&mut extra, 10, "display");
    named(&mut extra, 9, "Lore");
    extra.push(8);
    extra.extend(1_i32.to_le_bytes());
    extra.extend(4_u16.to_le_bytes());
    extra.extend(b"Lore");
    extra.extend([0, 0]);
    NetworkItemStack {
        network_id: 1,
        count: 1,
        extra_data: extra.into(),
        ..NetworkItemStack::default()
    }
}

/// The tooltip's lines between the item's name and its lore.
fn listed(identifier: &str, stack: &NetworkItemStack) -> Vec<String> {
    let mut runtime = UiRuntime::new(1);
    let input = "tile.dirt.name=Terre\n\
        item.fireball.name=Boule de feu\n\
        potion.moveSpeed.name=Potion of Swiftness\n\
        container.shulkerboxContains=et %d de plus...\n";
    runtime.set_server_lang(assets::ServerLangOverlay::read(input.len(), |target| {
        target.copy_from_slice(input.as_bytes());
        true
    }));
    let mut lines: Vec<_> =
        tooltip_lines(&runtime, &Default::default(), stack, Some(identifier), None)
            .into_iter()
            .map(|line| line.text)
            .collect();
    assert_eq!(lines.pop().as_deref(), Some("Lore"));
    lines.remove(0);
    lines
}

#[test]
fn an_empty_box_adds_no_lines() {
    assert!(listed(BOX, &stack(&[])).is_empty());
}

#[test]
fn lists_translated_names_and_counts_above_the_lore() {
    let stack = stack(&[
        ("minecraft:dirt", 0, 64, None),
        ("minecraft:dirt", 0, 1, None),
    ]);
    for identifier in [BOX, "minecraft:red_shulker_box"] {
        assert_eq!(listed(identifier, &stack), ["§7Terre x64", "§7Terre x1"]);
    }
    assert!(listed("minecraft:chest", &stack).is_empty());
}

#[test]
fn a_full_box_lists_five_items_and_counts_the_rest() {
    let lines = listed(BOX, &stack(&[("minecraft:dirt", 0, 64, None); 27]));
    assert_eq!(lines[..5], ["§7Terre x64"; 5]);
    assert_eq!(lines[5..], ["§7et 22 de plus..."]);
}

#[test]
fn custom_names_replace_the_default_and_their_formatting_carries_on() {
    let lines = listed(
        BOX,
        &stack(&[
            ("minecraft:dirt", 0, 2, Some("§c§lSoil")),
            ("minecraft:dirt", 0, 3, None),
            ("minecraft:dirt", 0, 4, Some("§rPlain")),
            ("minecraft:dirt", 0, 5, None),
        ]),
    );
    assert_eq!(
        lines,
        [
            "§7§c§lSoil x2",
            "§c§l§7Terre x3",
            "§c§l§7§rPlain x4",
            "§7Terre x5"
        ]
    );
}

#[test]
fn unknown_items_are_left_out_but_still_take_a_place() {
    let dirt = ("minecraft:dirt", 0, 1, None);
    let unknown = ("example:missing", 0, 1, None);
    assert_eq!(
        listed(BOX, &stack(&[dirt, unknown, dirt, dirt, dirt, dirt])),
        [
            "§7Terre x1",
            "§7Terre x1",
            "§7Terre x1",
            "§7Terre x1",
            "§7et 1 de plus..."
        ]
    );
    assert_eq!(listed(BOX, &stack(&[unknown, dirt])), ["", "§7Terre x1"]);
    assert_eq!(listed(BOX, &stack(&[unknown; 6])), ["", "et 1 de plus..."]);
    assert!(listed(BOX, &stack(&[unknown])).is_empty());
}

#[test]
fn a_retired_name_lists_its_current_item() {
    let stack = stack(&[("minecraft:fireball", 0, 2, None)]);
    assert_eq!(listed(BOX, &stack), ["§7Boule de feu x2"]);
}

#[test]
fn session_items_count_as_known() {
    let mut ledger = PlayerInventoryLedger::default();
    let mut entry = protocol::vanilla_item_registry()[0].clone();
    entry.identifier = "example:gem".into();
    ledger.apply_registry(&protocol::ItemRegistryEvent {
        entries: [entry].into(),
    });
    let lines = tooltip_lines(
        &UiRuntime::new(1),
        &ledger,
        &stack(&[("example:gem", 0, 3, None)]),
        Some(BOX),
        None,
    );
    assert_eq!(lines[1].text, "§7Gem x3");
}
