use super::super::tooltip_lines;
use super::*;
use protocol::NetworkItemStack;
use std::sync::Arc;

const BLUE: [u8; 4] = BLUE_TEXT_COLOR;

fn stack(identifier: &str) -> NetworkItemStack {
    NetworkItemStack {
        network_id: protocol::vanilla_item_registry()
            .iter()
            .find(|item| item.identifier.as_ref() == identifier)
            .unwrap()
            .network_id,
        count: 1,
        ..NetworkItemStack::default()
    }
}

/// A runtime whose server lang carries the pack's attribute templates.
fn runtime() -> UiRuntime {
    runtime_with_lang(
        "attribute.modifier.plus.0=+%d %s\n\
        attribute.name.generic.attackDamage=Attack Damage\n\
        attribute.name.generic.armor=Armor\n",
    )
}

/// A runtime whose server lang is `input`.
fn runtime_with_lang(input: &str) -> UiRuntime {
    let mut runtime = UiRuntime::new(1);
    runtime.set_server_lang(assets::ServerLangOverlay::read(input.len(), |target| {
        target.copy_from_slice(input.as_bytes());
        true
    }));
    runtime
}

/// The tooltip lines below the item's name.
fn stats(runtime: &UiRuntime, identifier: &str) -> Vec<(String, [u8; 4])> {
    tooltip_lines(runtime, &stack(identifier), Some(identifier), None)
        .into_iter()
        .skip(1)
        .map(|line| (line.text, line.color))
        .collect()
}

/// The blue stat lines of a stack carrying one enchantment.
fn enchanted_stats(
    runtime: &UiRuntime,
    identifier: &str,
    enchantment: Enchantment,
    level: i16,
) -> Vec<String> {
    let mut extra = vec![0xff, 0xff, 1, 10, 0, 0, 9, 4, 0];
    extra.extend_from_slice(b"ench");
    extra.push(10);
    extra.extend_from_slice(&1_i32.to_le_bytes());
    for (name, value) in [("id", i16::from(enchantment.wire_value())), ("lvl", level)] {
        extra.push(2);
        extra.extend_from_slice(&(name.len() as u16).to_le_bytes());
        extra.extend_from_slice(name.as_bytes());
        extra.extend_from_slice(&value.to_le_bytes());
    }
    extra.extend_from_slice(&[0, 0]);
    extra.extend_from_slice(&[0; 8]);
    let stack = NetworkItemStack {
        network_id: 10_001,
        count: 1,
        extra_data: extra.into(),
        ..NetworkItemStack::default()
    };
    let lines = tooltip_lines(runtime, &stack, Some(identifier), None);
    assert_eq!(lines[1].color, super::super::ENCHANT_COLOR);
    lines
        .into_iter()
        .skip(2)
        .inspect(|line| assert_eq!(line.color, BLUE))
        .map(|line| line.text)
        .collect()
}

fn line(text: &str) -> (String, [u8; 4]) {
    (text.to_owned(), BLUE)
}

#[test]
fn vanilla_weapons_and_tools_show_their_attack_damage() {
    let runtime = runtime();
    for (identifier, text) in [
        ("minecraft:wooden_sword", "+4 Attack Damage"),
        ("minecraft:netherite_sword", "+8 Attack Damage"),
        ("minecraft:golden_hoe", "+2 Attack Damage"),
        ("minecraft:iron_spear", "+3 Attack Damage"),
        ("minecraft:trident", "+8 Attack Damage"),
        ("minecraft:mace", "+5 Attack Damage"),
    ] {
        assert_eq!(stats(&runtime, identifier), [line(text)], "{identifier}");
    }
}

#[test]
fn pickaxes_axes_and_shovels_show_their_efficiency_before_their_damage() {
    let runtime = runtime();
    for (material, speed, bonus) in [
        ("wooden", 2, 0),
        ("golden", 12, 0),
        ("stone", 4, 1),
        ("copper", 5, 1),
        ("iron", 6, 2),
        ("diamond", 8, 3),
        ("netherite", 9, 4),
    ] {
        for (family, label, damage) in [
            ("pickaxe", "Mining", 2),
            ("axe", "Chop", 3),
            ("shovel", "Dig", 1),
        ] {
            let identifier = format!("minecraft:{material}_{family}");
            assert_eq!(
                stats(&runtime, &identifier),
                [
                    line(&format!("+{speed} {label} Efficiency")),
                    line(&format!("+{} Attack Damage", damage + bonus)),
                ],
                "{identifier}"
            );
        }
    }
}

#[test]
fn sharpness_and_efficiency_raise_the_stats_they_affect() {
    let runtime = runtime();
    for (identifier, enchantment, level, expected) in [
        (
            "minecraft:diamond_sword",
            Enchantment::Sharpness,
            5,
            &["+13 Attack Damage"][..],
        ),
        (
            "minecraft:diamond_sword",
            Enchantment::Sharpness,
            1,
            &["+8 Attack Damage"],
        ),
        (
            "minecraft:diamond_sword",
            Enchantment::Smite,
            5,
            &["+7 Attack Damage"],
        ),
        (
            "minecraft:diamond_pickaxe",
            Enchantment::Efficiency,
            5,
            &["+34 Mining Efficiency", "+5 Attack Damage"],
        ),
        (
            "minecraft:iron_axe",
            Enchantment::Sharpness,
            4,
            &["+6 Chop Efficiency", "+10 Attack Damage"],
        ),
        (
            "minecraft:diamond_sword",
            Enchantment::Sharpness,
            300,
            &["+382 Attack Damage"],
        ),
        (
            "minecraft:diamond_sword",
            Enchantment::Sharpness,
            -1,
            &["+5 Attack Damage"],
        ),
        (
            "minecraft:iron_pickaxe",
            Enchantment::Efficiency,
            300,
            &["+90007 Mining Efficiency", "+4 Attack Damage"],
        ),
        (
            "minecraft:iron_pickaxe",
            Enchantment::Efficiency,
            -1,
            &["+6 Mining Efficiency", "+4 Attack Damage"],
        ),
        ("minecraft:stick", Enchantment::Sharpness, 5, &[]),
    ] {
        assert_eq!(
            enchanted_stats(&runtime, identifier, enchantment, level),
            expected,
            "{identifier} {enchantment:?} {level}"
        );
    }
}

#[test]
fn sharpness_adds_to_component_items_with_or_without_declared_damage() {
    let mut runtime = runtime();
    runtime.set_session_items(Some(Arc::new(
        crate::ui_runtime::item_facts::SessionItemComponents::from_iter(
            [("fixture:blade", Some(10)), ("fixture:charm", None)].map(|(identifier, damage)| {
                (
                    Arc::from(identifier),
                    protocol::ItemComponents {
                        damage,
                        ..Default::default()
                    },
                )
            }),
        ),
    )));
    for (identifier, expected) in [
        ("fixture:blade", "+16 Attack Damage"),
        ("fixture:charm", "+6 Attack Damage"),
    ] {
        assert_eq!(
            enchanted_stats(&runtime, identifier, Enchantment::Sharpness, 5),
            [expected],
            "{identifier}"
        );
    }
}

#[test]
fn labels_and_template_come_from_the_language_pack() {
    let runtime = runtime_with_lang(
        "attribute.modifier.plus.0=%d x %s\n\
        attribute.name.generic.armor=A\n\
        attribute.name.generic.armorToughness=B\n\
        attribute.name.generic.knockbackResistance=C\n\
        attribute.name.generic.miningEfficiency=D\n\
        attribute.name.generic.chopEfficiency=E\n\
        attribute.name.generic.digEfficiency=F\n\
        attribute.name.generic.attackDamage=G\n",
    );
    for (identifier, expected) in [
        (
            "minecraft:netherite_boots",
            &["3 x A", "3 x B", "1 x C"][..],
        ),
        ("minecraft:iron_pickaxe", &["6 x D", "4 x G"]),
        ("minecraft:iron_axe", &["6 x E", "5 x G"]),
        ("minecraft:iron_shovel", &["6 x F", "3 x G"]),
    ] {
        let expected: Vec<_> = expected.iter().map(|text| line(text)).collect();
        assert_eq!(stats(&runtime, identifier), expected, "{identifier}");
    }
}

#[test]
fn swords_and_hoes_show_no_efficiency() {
    let runtime = runtime();
    for identifier in ["minecraft:diamond_sword", "minecraft:diamond_hoe"] {
        let lines = stats(&runtime, identifier);
        assert!(
            lines.iter().all(|(text, _)| !text.contains("Efficiency")),
            "{identifier}: {lines:?}"
        );
    }
}

#[test]
fn vanilla_armour_shows_its_protection() {
    let runtime = runtime();
    for (identifier, text) in [
        ("minecraft:leather_helmet", "+1 Armor"),
        ("minecraft:iron_chestplate", "+6 Armor"),
        ("minecraft:golden_boots", "+1 Armor"),
    ] {
        assert_eq!(stats(&runtime, identifier), [line(text)], "{identifier}");
    }
}

#[test]
fn diamond_and_netherite_armour_add_toughness_and_netherite_knockback_resistance() {
    let runtime = runtime();
    assert_eq!(
        stats(&runtime, "minecraft:diamond_leggings"),
        [line("+6 Armor"), line("+2 Toughness")]
    );
    assert_eq!(
        stats(&runtime, "minecraft:netherite_boots"),
        [
            line("+3 Armor"),
            line("+3 Toughness"),
            line("+1 Knockback Resistance")
        ]
    );
}

#[test]
fn mount_armour_shows_its_protection_and_material_modifiers() {
    let runtime = runtime();
    assert_eq!(
        stats(&runtime, "minecraft:leather_horse_armor"),
        [line("+3 Armor")]
    );
    assert_eq!(stats(&runtime, "minecraft:wolf_armor"), [line("+11 Armor")]);
    for mount in ["horse", "nautilus"] {
        for (material, expected) in [
            ("copper", vec![line("+4 Armor")]),
            ("iron", vec![line("+5 Armor")]),
            ("golden", vec![line("+7 Armor")]),
            ("diamond", vec![line("+11 Armor"), line("+2 Toughness")]),
            (
                "netherite",
                vec![
                    line("+19 Armor"),
                    line("+3 Toughness"),
                    line("+1 Knockback Resistance"),
                ],
            ),
        ] {
            let identifier = format!("minecraft:{material}_{mount}_armor");
            assert_eq!(stats(&runtime, &identifier), expected, "{identifier}");
        }
    }
}

#[test]
fn items_without_equipment_stats_show_no_stat_lines() {
    let runtime = runtime();
    for identifier in ["minecraft:stick", "minecraft:bow", "minecraft:apple"] {
        assert_eq!(stats(&runtime, identifier), [], "{identifier}");
    }
}

#[test]
fn missing_translations_fall_back_to_english() {
    let runtime = UiRuntime::new(1);
    assert_eq!(
        stats(&runtime, "minecraft:wooden_sword"),
        [line("+4 Attack Damage")]
    );
    assert_eq!(
        stats(&runtime, "minecraft:netherite_boots"),
        [
            line("+3 Armor"),
            line("+3 Toughness"),
            line("+1 Knockback Resistance")
        ]
    );
    assert_eq!(
        stats(&runtime, "minecraft:diamond_shovel")[0],
        line("+8 Dig Efficiency")
    );
}

#[test]
fn server_components_override_vanilla_stats() {
    let mut runtime = runtime();
    runtime.set_session_items(Some(Arc::new(
        crate::ui_runtime::item_facts::SessionItemComponents::from_iter([
            (
                Arc::from("minecraft:wooden_sword"),
                protocol::ItemComponents {
                    damage: Some(12),
                    ..Default::default()
                },
            ),
            (
                Arc::from("fixture:coat"),
                protocol::ItemComponents {
                    wearable_protection: Some(7),
                    damage: Some(0),
                    ..Default::default()
                },
            ),
        ]),
    )));
    assert_eq!(
        stats(&runtime, "minecraft:wooden_sword"),
        [line("+12 Attack Damage")]
    );
    let coat = NetworkItemStack {
        network_id: 10_001,
        count: 1,
        ..NetworkItemStack::default()
    };
    let lines: Vec<_> = tooltip_lines(&runtime, &coat, Some("fixture:coat"), None)
        .into_iter()
        .skip(1)
        .map(|line| (line.text, line.color))
        .collect();
    assert_eq!(lines, [line("+7 Armor")]);
}
