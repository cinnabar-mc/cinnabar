use super::{Arc, MAX_TEXT_BYTES, Nbt, duration_ticks};

/// Additional data-driven item declarations. No allocation for ordinary items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtraItemComponents {
    pub armor_texture: Option<Arc<str>>,
    pub enchant_slot: Option<Arc<str>>,
    pub enchant_value: Option<u8>,
    pub default_color: Option<Arc<str>>,
    pub fire_resistant: Option<bool>,
    pub composting_percent: Option<u8>,
    pub projectile_entity: Option<Arc<str>>,
    pub minimum_critical_power_bits: Option<u32>,
    pub record_sound: Option<Arc<str>>,
    pub record_ticks: Option<u32>,
    pub comparator_signal: Option<u8>,
    pub attack_hit: Option<Arc<str>>,
    pub attack_miss: Option<Arc<str>>,
    pub attack_critical_hit: Option<Arc<str>>,
}

impl ExtraItemComponents {
    /// Read network tags independently so one malformed declaration cannot mask the rest.
    pub(super) fn parse(components: Nbt<'_>) -> Option<Arc<Self>> {
        let field = |key, name| components.field(key)?.field(name);
        let text = |key, name| {
            field(key, name)?
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= MAX_TEXT_BYTES)
                .map(Arc::from)
        };
        let byte = |key, name| match field(key, name)? {
            Nbt::Byte(value) => Some(value as u8),
            _ => None,
        };
        let facts = Self {
            armor_texture: text("minecraft:armor", "texture_type"),
            enchant_slot: text("minecraft:enchantable", "slot"),
            enchant_value: byte("minecraft:enchantable", "value"),
            default_color: text("minecraft:dyeable", "default_color"),
            fire_resistant: byte("minecraft:fire_resistant", "value").map(|v| v != 0),
            composting_percent: byte("minecraft:compostable", "composting_chance")
                .filter(|v| *v <= 100),
            projectile_entity: text("minecraft:projectile", "projectile_entity"),
            minimum_critical_power_bits: field("minecraft:projectile", "minimum_critical_power")
                .and_then(Nbt::number)
                .map(|v| v as f32)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(f32::to_bits),
            record_sound: text("minecraft:record", "sound_event"),
            record_ticks: field("minecraft:record", "duration")
                .and_then(Nbt::number)
                .and_then(duration_ticks),
            comparator_signal: match field("minecraft:record", "comparator_signal") {
                Some(Nbt::Int(v @ 0..=15)) => Some(v as u8),
                _ => None,
            },
            attack_hit: text("minecraft:swing_sounds", "attack_hit"),
            attack_miss: text("minecraft:swing_sounds", "attack_miss"),
            attack_critical_hit: text("minecraft:swing_sounds", "attack_critical_hit"),
        };
        (facts != Self::default()).then(|| Arc::new(facts))
    }

    /// Account for shared allocations under the registry admission budget.
    pub(super) fn retained_bytes(&self) -> usize {
        [
            &self.armor_texture,
            &self.enchant_slot,
            &self.default_color,
            &self.projectile_entity,
            &self.record_sound,
            &self.attack_hit,
            &self.attack_miss,
            &self.attack_critical_hit,
        ]
        .into_iter()
        .flatten()
        .fold(size_of::<Self>() + 32, |sum, s| {
            sum.saturating_add(s.len() + 32)
        })
    }
}
