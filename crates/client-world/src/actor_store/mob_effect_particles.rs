//! Fixed-tick potion swirls around mobs and players with visible status effects.

use assets::facts::{
    ParticleEffect::{
        self, InfestedAmbient, InfestedEmitter, MobspellAmbient, MobspellEmitter, OozingAmbient,
        OozingEmitter, RaidOmenAmbient, RaidOmenEmitter, TrialOmenAmbient, TrialOmenEmitter,
        WeavingAmbient, WeavingEmitter, WindChargedAmbient, WindChargedEmitter,
    },
    entity::NativeEntityClass,
};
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
const PACKED_EFFECTS_MASK: u64 = (1 << (ActorSnapshot::MAX_VISIBLE_EFFECTS * EFFECT_BITS)) - 1;
const EFFECT_ID_MASK: u64 = 0x3f;

/// The RGB tint and particles of one status effect's swirls.
struct EffectSwirl {
    color: u32,
    emitter: ParticleEffect,
    ambient: ParticleEffect,
}

/// A swirl with the particles most effects share.
const fn shared(color: u32) -> EffectSwirl {
    custom(color, MobspellEmitter, MobspellAmbient)
}

const fn custom(color: u32, emitter: ParticleEffect, ambient: ParticleEffect) -> EffectSwirl {
    EffectSwirl {
        color,
        emitter,
        ambient,
    }
}

/// Swirls by effect id. The first entry also stands in for unknown ids.
static EFFECT_SWIRLS: [EffectSwirl; 38] = [
    shared(0x385dc6), // empty
    shared(0x33ebff), // speed
    shared(0x8bafe0), // slowness
    shared(0xd9c043), // haste
    shared(0x4a4217), // mining fatigue
    shared(0xffc700), // strength
    shared(0xf82423), // instant health
    shared(0xa9656a), // instant damage
    shared(0xfdff84), // jump boost
    shared(0x551d4a), // nausea
    shared(0xcd5cab), // regeneration
    shared(0x9146f0), // resistance
    shared(0xff9900), // fire resistance
    shared(0x98dac0), // water breathing
    shared(0xf6f6f6), // invisibility
    shared(0x1f1f23), // blindness
    shared(0xc2ff66), // night vision
    shared(0x587653), // hunger
    shared(0x484d48), // weakness
    shared(0x87a363), // poison
    shared(0x736156), // wither
    shared(0xf87d23), // health boost
    shared(0x2552a5), // absorption
    shared(0xf82423), // saturation
    shared(0xceffff), // levitation
    shared(0x4e9331), // fatal poison
    shared(0x1dc2d1), // conduit power
    shared(0xf3cfb9), // slow falling
    shared(0x0b6138), // bad omen
    shared(0x44ff44), // village hero
    shared(0x44ff44), // darkness
    custom(0x16a6a6, TrialOmenEmitter, TrialOmenAmbient),
    custom(0xbdc9ff, WindChargedEmitter, WindChargedAmbient),
    custom(0x78695a, WeavingEmitter, WeavingAmbient),
    custom(0x99ffa3, OozingEmitter, OozingAmbient),
    custom(0x8c9b8c, InfestedEmitter, InfestedAmbient),
    custom(0xde4058, RaidOmenEmitter, RaidOmenAmbient),
    shared(0x00ffee), // breath of the nautilus
];

/// Whether the server lists visible effects on an actor whose class draws them.
pub(super) fn shows_mob_effects(actor: &ActorSnapshot) -> bool {
    ticks_as_mob(actor) && packed_mob_effects(actor).unwrap_or_default() != 0
}

impl ActorSnapshot {
    /// Number of entries in the synced visible effects word.
    pub const MAX_VISIBLE_EFFECTS: u32 = 8;

    /// Masked synced word for consumers caching the decoded effects.
    pub fn visible_effect_word(&self) -> Option<u64> {
        packed_mob_effects(self)
    }

    /// Effect IDs and ambient bits in metadata order. Missing or mistyped metadata is unknown.
    pub fn visible_effects(&self) -> Option<impl Iterator<Item = (u8, bool)>> {
        let mut packed = packed_mob_effects(self)?;
        Some(std::iter::from_fn(move || {
            if packed == 0 {
                return None;
            }
            let entry = (((packed >> 1) & EFFECT_ID_MASK) as u8, packed & 1 != 0);
            packed >>= EFFECT_BITS;
            Some(entry)
        }))
    }
}

/// Retains a reported zero separately from absent effect metadata.
fn packed_mob_effects(actor: &ActorSnapshot) -> Option<u64> {
    match actor
        .metadata
        .get(&ActorDataKey::VisibleMobEffects.wire_value())
    {
        Some(ActorMetadataValue::Long(packed)) => Some(*packed as u64 & PACKED_EFFECTS_MASK),
        _ => None,
    }
}

/// Excludes the native classes that are not mobs. Custom actors count as mobs.
fn ticks_as_mob(actor: &ActorSnapshot) -> bool {
    use NativeEntityClass::*;
    if actor.entity_fact.projectile {
        return false;
    }
    match actor.entity_fact.native_class {
        Unresolved | Ordinary | Player | Horse | Creeper | EnderDragon | Wolf | Sheep
        | Tropicalfish | Shulker | HappyGhast | Wither => true,
        Arrow | Boat | Minecart | EnderCrystal | FallingBlock | Tnt | Painting | FishingHook
        | LightningBolt | Item | XpOrb | SplashPotion | LingeringPotion | DragonFireball
        | FireworksRocket | AreaEffectCloud | ThrownTrident => false,
    }
}

/// Rolls this tick's swirl: one listed effect at random, in its own colour.
fn roll_mob_effect_swirl(actor: &ActorSnapshot, dimension: u8) -> Option<SpawnParticleEffectEvent> {
    let packed = packed_mob_effects(actor)?;
    let count = (u64::BITS - packed.leading_zeros()).div_ceil(EFFECT_BITS);
    let mut seed = actor.runtime_id ^ u64::from(actor.status.age_ticks).rotate_left(32);
    let index = (next_unit(&mut seed) * count as f32) as u32;
    let effect = packed >> (index * EFFECT_BITS);
    let ambient = effect & 1 != 0;

    // The rendering override for invisible actors does not restore the full rate.
    let mut chance = if actor.flag(ActorFlag::Invisible.wire_value()) {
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

    let (min, max) = actor.bounding_box_at([0.0; 3])?;
    let width = (max[0] - min[0]).max(max[2] - min[2]) * SPREAD;
    let height = (max[1] - min[1]) * SPREAD;
    let [x, y, z] = actor.position;
    let position = [
        x + (next_unit(&mut seed) - 0.5) * width,
        y + next_unit(&mut seed) * height,
        z + (next_unit(&mut seed) - 0.5) * width,
    ];
    let swirl = EFFECT_SWIRLS
        .get(((effect >> 1) & EFFECT_ID_MASK) as usize)
        .unwrap_or(&EFFECT_SWIRLS[0]);
    let [_, red, green, blue] = swirl.color.to_be_bytes();
    Some(SpawnParticleEffectEvent {
        dimension: dimension.into(),
        actor_unique_id: None,
        position,
        effect: if ambient {
            swirl.ambient
        } else {
            swirl.emitter
        }
        .identifier()
        .into(),
        molang_variables: Some(
            format!("{{{}}}", color_members([red, green, blue, u8::MAX])).into(),
        ),
    })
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
                .and_then(|actor| roll_mob_effect_swirl(actor, dimension))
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
