//! Armour, tool efficiency and attack damage lines that equipment adds below its enchantments.

use assets::facts::{ArmourMaterial, ItemFact, ItemFacts, ItemTraits};
use protocol_ids::Enchantment;

use super::{BLUE_TEXT_COLOR, TooltipLine, UiRuntime};

/// The efficiency label of each tool family: its trait, lang key and English fallback.
const EFFICIENCY_LABELS: [(ItemTraits, &str, &str); 3] = [
    (
        ItemTraits::PICKAXE,
        "attribute.name.generic.miningEfficiency",
        "Mining Efficiency",
    ),
    (
        ItemTraits::AXE,
        "attribute.name.generic.chopEfficiency",
        "Chop Efficiency",
    ),
    (
        ItemTraits::SHOVEL,
        "attribute.name.generic.digEfficiency",
        "Dig Efficiency",
    ),
];

/// `+4 Attack Damage` style lines for the stats an item and its enchantments add.
pub(super) fn lines(
    runtime: &UiRuntime,
    identifier: &str,
    extra_data: &[u8],
) -> impl Iterator<Item = TooltipLine> {
    let level = |enchantment: Enchantment| {
        protocol::item_enchantment_level_value(extra_data, i16::from(enchantment.wire_value()))
            .map_or(0, i32::from)
    };
    let components = runtime.item_components(identifier);
    let facts = ItemFacts::builtin()
        .ok()
        .and_then(|facts| facts.by_identifier(identifier));
    let protection = components
        .and_then(|components| components.wearable_protection)
        .or_else(|| facts.and_then(|facts| facts.equipment_protection(identifier)))
        .unwrap_or(0);
    let (toughness, knockback_resistance) = facts
        .and_then(ItemFact::equipment_material)
        .map_or((0, 0), ArmourMaterial::toughness_and_knockback_resistance);
    let efficiency = facts.and_then(|facts| {
        let (_, key, fallback) = EFFICIENCY_LABELS
            .into_iter()
            .find(|(family, ..)| facts.traits.contains(*family))?;
        let bonus = match level(Enchantment::Efficiency) {
            ..=0 => 0,
            level => level.unsigned_abs().pow(2) + 1,
        };
        Some((key, fallback, facts.tier?.destroy_speed() + bonus))
    });
    // A component item without its own damage still shows what Sharpness adds.
    let damage = components
        .and_then(|components| components.damage)
        .or_else(|| facts.and_then(ItemFact::attack_damage))
        .or(components.map(|_| 0))
        .map_or(0, |damage| {
            damage.saturating_add_signed((level(Enchantment::Sharpness) * 5).div_euclid(4))
        });
    [
        Some(("attribute.name.generic.armor", "Armor", protection)),
        Some((
            "attribute.name.generic.armorToughness",
            "Toughness",
            toughness,
        )),
        Some((
            "attribute.name.generic.knockbackResistance",
            "Knockback Resistance",
            knockback_resistance,
        )),
        efficiency,
        Some((
            "attribute.name.generic.attackDamage",
            "Attack Damage",
            damage,
        )),
    ]
    .into_iter()
    .flatten()
    .filter(|&(_, _, value)| value > 0)
    .map(move |(key, fallback, value)| {
        let template = runtime.translation("attribute.modifier.plus.0");
        let name = runtime
            .translation(key)
            .map_or_else(|| fallback.to_owned(), |name| name.to_string());
        TooltipLine {
            text: protocol::format_translation(
                template.as_deref().unwrap_or("+%d %s"),
                &[value.to_string(), name],
            ),
            color: BLUE_TEXT_COLOR,
        }
    })
}

#[cfg(test)]
mod tests;
