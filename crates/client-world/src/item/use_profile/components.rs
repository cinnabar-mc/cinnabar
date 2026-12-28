//! Registry component action admission and presentation overlays.

use super::*;

/// Admit an action before applying its movement, consumption and category overlays.
/// A duration alone supplies timing. A movement value also subscribes to use, unless
/// the shooter owns that press and must check its ammunition or fire immediately.
pub(super) fn admit_component_use(
    profile: &mut ItemUseProfile,
    components: &protocol::ItemComponents,
) {
    if !matches!(profile, ItemUseProfile::Unresolved) {
        return;
    }
    let (kind, requirement) = match &components.shooter {
        Some(shooter) if !shooter.starts_held_draw() => return,
        Some(shooter) if shooter.charge_on_draw => (
            ItemUseKind::Crossbow,
            ItemUseRequirement::ArrowOrOffhandRocket,
        ),
        Some(shooter) if !shooter.ammunition.is_empty() => {
            (ItemUseKind::Hold, ItemUseRequirement::Arrow)
        }
        Some(_) => (ItemUseKind::Hold, ItemUseRequirement::Nothing),
        None if components.use_modifiers_present
            && components.use_movement_modifier_bits.is_some() =>
        {
            (ItemUseKind::Hold, ItemUseRequirement::Nothing)
        }
        _ => return,
    };
    *profile = ItemUseProfile::Provisional {
        animation: assets::item_use::ItemUseAnimation::None,
        kind,
        duration: ItemUseDurationRule::Declared,
        requirement,
        consumption: ItemConsumption::None,
        movement_bits: DEFAULT_USE_MOVEMENT_MODIFIER.to_bits(),
        cooldown: None,
        projectile: ItemProjectileRole::None,
        duration_alias: None,
    };
}

/// Converts parsed wire evidence once before applying the common authored overlay.
pub(super) fn overlay_components(
    profile: &mut ItemUseProfile,
    components: &protocol::ItemComponents,
) {
    use assets::facts::ItemUseAnimationFact as Fact;
    let declared = components
        .use_animation
        .as_deref()
        .map(|name| Fact::from_component(name).unwrap_or(Fact::None));
    let overlay = assets::equipment::CompiledItemUseOverlay {
        identifier: Box::from(""),
        duration_ticks: components.use_duration_ticks,
        food_can_always_eat: components.food_can_always_eat,
        consumption: declared
            .map(|animation| match animation {
                Fact::Eat => ItemConsumption::Eat,
                Fact::Drink => ItemConsumption::Drink,
                _ => ItemConsumption::None,
            })
            .or_else(|| components.food.then_some(ItemConsumption::Eat)),
        use_modifiers_present: components.use_modifiers_present,
        movement_modifier_bits: components.use_movement_modifier_bits,
        cooldown: components.use_cooldown.as_ref().map(|cooldown| {
            assets::item_use::ItemUseCategory {
                category: cooldown.category.as_ref().into(),
                ticks: cooldown.ticks,
            }
        }),
    };
    overlay_authored(profile, &overlay);
    if let (ItemUseProfile::Provisional { animation, .. }, Some(fact)) = (profile, declared) {
        use assets::item_use::ItemUseAnimation as Animation;
        *animation = match fact {
            Fact::Bow => Animation::Bow,
            Fact::Crossbow => Animation::Crossbow,
            Fact::Spear => Animation::Spear,
            Fact::Brush => Animation::Brush,
            _ => Animation::None,
        };
    }
}
