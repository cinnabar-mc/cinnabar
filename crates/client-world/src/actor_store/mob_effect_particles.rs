//! Fixed-tick potion swirls around mobs and players with visible status effects.

use assets::facts::{ParticleEffect, entity::NativeEntityClass};
use protocol::{ActorMetadataValue, SpawnParticleEffectEvent};
use protocol_ids::{ActorDataKey, ActorFlag};

use super::{
    ActorSnapshot, ActorStore,
    dragon_particles::{color_members, next_unit, push_effect},
};

/// Chance that a mob showing effects spawns a swirl in one tick.
const EMISSION_CHANCE: f32 = 0.25;
const INVISIBLE_EMISSION_CHANCE: f32 = 1.0 / 15.0;
/// Scales either chance when the picked effect is ambient, such as a beacon's.
const AMBIENT_CHANCE_SCALE: f32 = 0.2;
/// Swirls fill the collision box enlarged by this factor.
const SPREAD: f32 = 1.1;

/// The synced word packs up to eight effects from its low end: an ambient bit, then the id.
const EFFECT_BITS: u32 = 7;
const PACKED_EFFECTS_MASK: u64 = (1 << (8 * EFFECT_BITS)) - 1;
const EFFECT_ID_MASK: u64 = 0x3f;

/// RGB particle colour by effect id. The first entry also stands in for unknown ids.
const EFFECT_COLORS: [u32; 38] = [
    0x385dc6, // empty
    0x33ebff, // speed
    0x8bafe0, // slowness
    0xd9c043, // haste
    0x4a4217, // mining fatigue
    0xffc700, // strength
    0xf82423, // instant health
    0xa9656a, // instant damage
    0xfdff84, // jump boost
    0x551d4a, // nausea
    0xcd5cab, // regeneration
    0x9146f0, // resistance
    0xff9900, // fire resistance
    0x98dac0, // water breathing
    0xf6f6f6, // invisibility
    0x1f1f23, // blindness
    0xc2ff66, // night vision
    0x587653, // hunger
    0x484d48, // weakness
    0x87a363, // poison
    0x736156, // wither
    0xf87d23, // health boost
    0x2552a5, // absorption
    0xf82423, // saturation
    0xceffff, // levitation
    0x4e9331, // fatal poison
    0x1dc2d1, // conduit power
    0xf3cfb9, // slow falling
    0x0b6138, // bad omen
    0x44ff44, // village hero
    0x44ff44, // darkness
    0x16a6a6, // trial omen
    0xbdc9ff, // wind charged
    0x78695a, // weaving
    0x99ffa3, // oozing
    0x8c9b8c, // infested
    0xde4058, // raid omen
    0x00ffee, // breath of the nautilus
];

impl ActorSnapshot {
    /// Whether the server lists visible effects on an actor whose class draws them.
    pub(super) fn shows_mob_effects(&self) -> bool {
        self.ticks_as_mob() && self.packed_mob_effects() != 0
    }

    fn packed_mob_effects(&self) -> u64 {
        match self
            .metadata
            .get(&ActorDataKey::VisibleMobEffects.wire_value())
        {
            Some(ActorMetadataValue::Long(packed)) => *packed as u64 & PACKED_EFFECTS_MASK,
            _ => 0,
        }
    }

    /// Excludes the native classes that are not mobs. Custom actors count as mobs.
    fn ticks_as_mob(&self) -> bool {
        use NativeEntityClass::*;
        if self.entity_fact.projectile {
            return false;
        }
        match self.entity_fact.native_class {
            Unresolved | Ordinary | Player | Horse | Creeper | EnderDragon | Wolf | Sheep
            | Tropicalfish | Shulker | HappyGhast => true,
            Arrow | Boat | Minecart | EnderCrystal | FallingBlock | Tnt | Painting
            | FishingHook | LightningBolt | Item | XpOrb | SplashPotion | LingeringPotion
            | DragonFireball | FireworksRocket | AreaEffectCloud | ThrownTrident => false,
        }
    }

    /// Rolls this tick's swirl: one listed effect at random, in its own colour.
    fn roll_mob_effect_swirl(&self, dimension: u8) -> Option<SpawnParticleEffectEvent> {
        let packed = self.packed_mob_effects();
        let count = (u64::BITS - packed.leading_zeros()).div_ceil(EFFECT_BITS);
        let mut seed = self.runtime_id ^ u64::from(self.status.age_ticks).rotate_left(32);
        let index = (next_unit(&mut seed) * count as f32) as u32;
        let effect = packed >> (index * EFFECT_BITS);
        let ambient = effect & 1 != 0;

        // The rendering override for invisible actors does not restore the full rate.
        let mut chance = if self.flag(ActorFlag::Invisible.wire_value()) {
            INVISIBLE_EMISSION_CHANCE
        } else {
            EMISSION_CHANCE
        };
        if ambient {
            chance *= AMBIENT_CHANCE_SCALE;
        }
        if next_unit(&mut seed) >= chance {
            return None;
        }

        let (min, max) = self.bounding_box_at([0.0; 3])?;
        let width = (max[0] - min[0]) * SPREAD;
        let height = (max[1] - min[1]) * SPREAD;
        let [x, y, z] = self.position;
        let position = [
            x + (next_unit(&mut seed) - 0.5) * width,
            y + next_unit(&mut seed) * height,
            z + (next_unit(&mut seed) - 0.5) * width,
        ];
        let [_, red, green, blue] = EFFECT_COLORS
            .get(((effect >> 1) & EFFECT_ID_MASK) as usize)
            .unwrap_or(&EFFECT_COLORS[0])
            .to_be_bytes();
        Some(SpawnParticleEffectEvent {
            dimension,
            actor_unique_id: None,
            position,
            effect: if ambient {
                ParticleEffect::MobspellAmbient
            } else {
                ParticleEffect::MobspellEmitter
            }
            .identifier()
            .into(),
            molang_variables: Some(
                format!("{{{}}}", color_members([red, green, blue, u8::MAX])).into(),
            ),
        })
    }
}

impl ActorStore {
    /// Queues this tick's swirls, including the local player's own in first person.
    pub(super) fn advance_mob_effect_particles(&mut self) {
        let Ok(dimension) = u8::try_from(self.dimension) else {
            return;
        };
        for runtime_id in &self.effect_members.mob_effects {
            let Some(swirl) = self
                .actors
                .get(runtime_id)
                .filter(|actor| !actor.is_spectator(self.facts.world_default_game_mode))
                .and_then(|actor| actor.roll_mob_effect_swirl(dimension))
            else {
                continue;
            };
            push_effect(
                &mut self.notices.particle_effects,
                self.latest_sequence,
                self.dimension,
                swirl,
            );
        }
    }
}

#[cfg(test)]
#[path = "mob_effect_particles_tests.rs"]
mod tests;
