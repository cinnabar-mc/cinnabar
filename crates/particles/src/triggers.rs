//! Maps protocol particle triggers to effect spawns: legacy particle ids, level events,
//! block break/crack parameters and server-supplied Molang variable maps.

use assets::facts::{ParticleEffect, legacy_particle_effect, level_particle_effect};
use protocol_ids::{LevelEvent, ParticleType};
use serde_json::Value;

use super::{
    emitter::{SpawnRequest, TileRequest},
    molang::{Queries, variable_key},
};

/// Level events at or above this bit carry a legacy particle type in the low bits.
pub const LEVEL_EVENT_PARTICLE_FLAG: i32 = LevelEvent::ParticleLegacyEvent.wire_value();

/// Vanilla's default block destruction particle count.
pub const BLOCK_BREAK_PARTICLES: f32 = 100.0;
/// One piece per vanilla hit-particle event.
pub const BLOCK_CRACK_PARTICLES: f32 = 1.0;
/// Default item fragment count for icon-crack presentation.
pub const ITEM_ICON_PARTICLES: u32 = 6;
/// Basename of the pack-authored Totem activation emitter.
pub const TOTEM_PARTICLE_EFFECT: &str = assets::facts::ParticleEffect::TotemParticle.name();
/// Vanilla keeps hits this far from the edge and outside the selected face.
const CRACK_FACE_INSET: f32 = 0.1;
/// What a level event asks the particle system to do.
#[derive(Clone, Debug, PartialEq)]
pub enum LevelParticle {
    /// Dragon egg teleport trail, with the packed source-to-destination block offset decoded.
    DragonEggTeleport { displacement: [i32; 3] },
    Named {
        effect: ParticleEffect,
        spell_color: Option<[f32; 4]>,
    },
    /// A note: the note particle tinted by its pitch (`variable.note_color`).
    Note { color: [f32; 3] },
    /// Block break pieces textured from the block with this network runtime id.
    BlockBreak { runtime_id: i32 },
    /// Block crack pieces from a face of the block being mined.
    BlockCrack { runtime_id: i32, face: u8 },
    /// A legacy `Terrain` particle: block-textured pieces.
    Terrain { runtime_id: i32 },
    /// Item-icon pieces for an item network id and aux value (item break, food crumbs).
    ItemIcon { network_id: i32, aux: i32 },
    /// Item-icon pieces for a fixed item (snowball and slime impacts).
    FixedItemIcon {
        identifier: &'static str,
        count: u32,
    },
}

fn argb(data: i32) -> [f32; 4] {
    let bits = data as u32;
    [
        ((bits >> 16) & 0xff) as f32 / 255.0,
        ((bits >> 8) & 0xff) as f32 / 255.0,
        (bits & 0xff) as f32 / 255.0,
        if bits >> 24 == 0 {
            1.0
        } else {
            (bits >> 24) as f32 / 255.0
        },
    ]
}

/// A note's colour for pitch `data` (0..=24 around the hue wheel; 0 is green).
#[must_use]
pub fn note_color(data: i32) -> [f32; 3] {
    let turn = data.rem_euclid(25) as f32 / 24.0;
    std::array::from_fn(|channel| {
        let phase = (turn + channel as f32 / 3.0) * std::f32::consts::TAU;
        (phase.sin() * 0.65 + 0.35).max(0.0)
    })
}

/// Classifies a `LevelEvent` id; `None` for events with no particle presentation.
#[must_use]
pub fn classify_level_event(event_id: i32, data: i32) -> Option<LevelParticle> {
    let named = |effect: ParticleEffect| {
        Some(LevelParticle::Named {
            effect,
            spell_color: None,
        })
    };
    if event_id & LEVEL_EVENT_PARTICLE_FLAG != 0 {
        return classify_particle_type(event_id & !LEVEL_EVENT_PARTICLE_FLAG, data);
    }
    match event_id {
        2001 | 2021 => Some(LevelParticle::BlockBreak { runtime_id: data }),
        id if id == LevelEvent::ParticlesCrackBlock.wire_value() => {
            Some(LevelParticle::BlockCrack {
                runtime_id: data & 0x00ff_ffff,
                face: ((data >> 24) & 0x7) as u8,
            })
        }
        id if (LevelEvent::ParticlesCrackBlockDown.wire_value()
            ..=LevelEvent::ParticlesCrackBlockEast.wire_value())
            .contains(&id) =>
        {
            Some(LevelParticle::BlockCrack {
                runtime_id: data,
                face: (id - LevelEvent::ParticlesCrackBlockDown.wire_value()) as u8,
            })
        }
        2002 => Some(LevelParticle::Named {
            effect: ParticleEffect::SplashSpellEmitter,
            spell_color: Some(argb(data)),
        }),
        2010 => {
            let bits = data as u32;
            Some(LevelParticle::DragonEggTeleport {
                displacement: std::array::from_fn(|axis| {
                    let magnitude = ((bits >> (16 - axis * 8)) & 0xff) as i32;
                    if bits & (1 << (24 + axis)) == 0 {
                        -magnitude
                    } else {
                        magnitude
                    }
                }),
            })
        }
        // Vanilla passes only the high half on as the particle's data.
        2009 => classify_particle_type(data & 0xffff, data & !0xffff),
        2025 => named(legacy_particle_effect(
            if data < 2 {
                ParticleType::LargeExplode
            } else {
                ParticleType::HugeExplosion
            }
            .wire_value(),
        )?),
        _ => level_particle_effect(event_id).and_then(named),
    }
}

/// Classifies a native `ParticleType` with the data vanilla hands its particle engine.
fn classify_particle_type(particle_type: i32, data: i32) -> Option<LevelParticle> {
    let fixed_icon = |identifier, count| Some(LevelParticle::FixedItemIcon { identifier, count });
    let effect = legacy_particle_effect(particle_type);
    match ParticleType::from_wire(particle_type)? {
        ParticleType::Terrain => Some(LevelParticle::Terrain { runtime_id: data }),
        ParticleType::IconCrack | ParticleType::Food => Some(LevelParticle::ItemIcon {
            network_id: data >> 16,
            aux: data & 0xffff,
        }),
        ParticleType::SnowballPoof => {
            fixed_icon(assets::facts::VanillaItem::Snowball.identifier(), 1)
        }
        ParticleType::Note => Some(LevelParticle::Note {
            color: note_color(data),
        }),
        ParticleType::Slime => fixed_icon(
            assets::facts::VanillaItem::SlimeBall.identifier(),
            ITEM_ICON_PARTICLES,
        ),
        // These native handlers read the event data as the effect's ARGB colour.
        ParticleType::FallingDust
        | ParticleType::ColoredFlame
        | ParticleType::Sparkler
        | ParticleType::MobSpell
        | ParticleType::MobSpellAmbient
        | ParticleType::MobSpellInstantaneous => Some(LevelParticle::Named {
            effect: effect?,
            spell_color: Some(argb(data)),
        }),
        _ => Some(LevelParticle::Named {
            effect: effect?,
            spell_color: None,
        }),
    }
}

/// Whether a level event id can produce a particle; lets the protocol layer pre-filter.
#[must_use]
pub fn is_particle_level_event(event_id: i32) -> bool {
    classify_level_event(event_id, 0).is_some()
        || matches!(event_id, 2009)
        || event_id & LEVEL_EVENT_PARTICLE_FLAG != 0
}

fn vec3_members(prefix: &str, value: &Value, out: &mut Vec<(String, f32)>) {
    // Typed values ({"type", "value"}); structs are member_arrays of {"name", "value"}.
    if let (Some(_), Some(inner)) = (value.get("type"), value.get("value")) {
        return vec3_members(prefix, inner, out);
    }
    match value {
        Value::Array(items)
            if items.iter().all(|item| item.get("name").is_some()) && !items.is_empty() =>
        {
            for item in items {
                let (Some(name), Some(inner)) =
                    (item.get("name").and_then(Value::as_str), item.get("value"))
                else {
                    continue;
                };
                let member = name.trim_start_matches('.').to_ascii_lowercase();
                vec3_members(&format!("{prefix}.{member}"), inner, out);
            }
        }
        Value::Number(number) => {
            if let Some(number) = number.as_f64() {
                out.push((prefix.to_owned(), number as f32));
            }
        }
        Value::Object(map) => {
            for (member, inner) in map {
                vec3_members(
                    &format!("{prefix}.{}", member.to_ascii_lowercase()),
                    inner,
                    out,
                );
            }
        }
        Value::Array(items) => {
            for (index, inner) in items.iter().enumerate() {
                let member = ["x", "y", "z", "w"].get(index).copied().unwrap_or("x");
                vec3_members(&format!("{prefix}.{member}"), inner, out);
            }
        }
        _ => {}
    }
}

/// Flattens a server Molang variable map into `(name, value)` pairs without the
/// `variable.` prefix. Accepts `{ "variable.x": value }` and `[ {"name", "value"} ]`
/// layouts; typed member arrays flatten to `name.member`.
#[must_use]
pub fn parse_molang_variables(json: &str) -> Vec<(String, f32)> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut add = |name: &str, value: &Value| {
        // A script can supply a bare variable name. Never import another namespace.
        let key = variable_key(name).or_else(|| {
            (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                .then(|| name.to_ascii_lowercase())
        });
        if let Some(key) = key {
            vec3_members(&key, value, &mut out);
        }
    };
    match &root {
        Value::Object(map) => {
            for (name, value) in map {
                add(name, value);
            }
        }
        Value::Array(items) => {
            for item in items {
                if let (Some(name), Some(value)) =
                    (item.get("name").and_then(Value::as_str), item.get("value"))
                {
                    add(name, value);
                }
            }
        }
        _ => {}
    }
    out
}

fn variables(pairs: &[(&str, f32)]) -> Vec<(String, f32)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), *value))
        .collect()
}

/// Starts the authored Totem emitter at the actor's native origin and follows its feet.
#[must_use]
pub fn totem_activation_request(
    runtime_id: u64,
    feet: [f32; 3],
    native_position: [f32; 3],
) -> SpawnRequest {
    SpawnRequest {
        effect: format!("minecraft:{TOTEM_PARTICLE_EFFECT}"),
        position: native_position,
        bound: Some((
            runtime_id,
            std::array::from_fn(|i| native_position[i] - feet[i]),
        )),
        seed: runtime_id,
        ..SpawnRequest::default()
    }
}

/// Spawn request for block break pieces textured from `tile`.
#[must_use]
pub fn block_break_request(
    effect: &str,
    block: [i32; 3],
    tile: TileRequest,
    tint: [f32; 4],
) -> SpawnRequest {
    SpawnRequest {
        effect: effect.to_owned(),
        position: block.map(|c| c as f32 + 0.5),
        variables: variables(&[
            ("emitter_particles_count", BLOCK_BREAK_PARTICLES),
            // Vanilla terrain effects use this exponent.
            ("emitter_intensity", BLOCK_BREAK_PARTICLES.powf(1.0 / 3.0)),
            ("emitter_radius", 0.5),
            ("velocity_scalar", 1.0),
            ("color.r", tint[0]),
            ("color.g", tint[1]),
            ("color.b", tint[2]),
            ("color.a", tint[3]),
        ]),
        tile: Some(tile),
        ..SpawnRequest::default()
    }
}

/// One legacy terrain fragment at the block centre, with no emitter radius.
#[must_use]
pub fn terrain_request(
    effect: &str,
    block: [i32; 3],
    tile: TileRequest,
    tint: [f32; 4],
) -> SpawnRequest {
    let mut request = block_break_request(effect, block, tile, tint);
    for (name, value) in &mut request.variables {
        match name.as_str() {
            "emitter_particles_count" => *value = 1.0,
            "emitter_radius" => *value = 0.0,
            _ => {}
        }
    }
    request
}

/// Item-icon pieces at `position` (item break, snowball and egg impacts).
#[must_use]
pub fn item_icon_request(position: [f32; 3], tile: TileRequest, count: f32) -> SpawnRequest {
    SpawnRequest {
        effect: ParticleEffect::BreakingItemIcon.identifier().to_owned(),
        position,
        variables: variables(&[
            ("num_particles", count),
            ("emitter_radius", 0.25),
            ("size_modifier", 1.0),
            ("speed_modifier", 1.0),
        ]),
        tile: Some(tile),
        ..SpawnRequest::default()
    }
}

/// Item fragments produced by an actor's eating event.
#[must_use]
pub fn eating_item_request(position: [f32; 3], tile: TileRequest) -> SpawnRequest {
    let mut request = item_icon_request(position, tile, 5.0);
    for (name, value) in &mut request.variables {
        match name.as_str() {
            "size_modifier" => *value = 2.0 / 3.0,
            "speed_modifier" => *value = 0.5,
            _ => {}
        }
    }
    request
}

/// Spawn request for crack pieces on `face` (0 down, 1 up, 2 north, 3 south, 4 west, 5 east).
#[must_use]
pub fn block_crack_request(
    effect: &str,
    block: [i32; 3],
    face: u8,
    tile: TileRequest,
    tint: [f32; 4],
) -> SpawnRequest {
    let normal: [f32; 3] = match face {
        0 => [0.0, -1.0, 0.0],
        1 => [0.0, 1.0, 0.0],
        2 => [0.0, 0.0, -1.0],
        3 => [0.0, 0.0, 1.0],
        4 => [-1.0, 0.0, 0.0],
        _ => [1.0, 0.0, 0.0],
    };
    let mut request = block_break_request(effect, block, tile, tint);
    for (component, direction) in request.position.iter_mut().zip(normal) {
        *component += direction * (0.5 + CRACK_FACE_INSET);
    }
    request.position_spread = normal.map(|component| {
        if component == 0.0 {
            0.5 - CRACK_FACE_INSET
        } else {
            0.0
        }
    });
    for (name, value) in &mut request.variables {
        match name.as_str() {
            "emitter_particles_count" => *value = BLOCK_CRACK_PARTICLES,
            "emitter_radius" => *value = 0.0,
            "velocity_scalar" => *value = 0.7,
            _ => {}
        }
    }
    request
}

/// Starts a native route from its admitted handle, without resolving an effect name per tick.
#[must_use]
pub fn native_request(
    effect: ParticleEffect,
    position: [f32; 3],
    spell_color: Option<[f32; 4]>,
) -> SpawnRequest {
    SpawnRequest {
        native_effect: Some(effect),
        ..named_request("", position, spell_color)
    }
}

/// Spawn request for a named effect with potion-swirl colour queries.
#[must_use]
pub fn named_request(
    effect: &str,
    position: [f32; 3],
    spell_color: Option<[f32; 4]>,
) -> SpawnRequest {
    SpawnRequest {
        effect: effect.to_owned(),
        position,
        queries: Queries {
            spell_color: spell_color.unwrap_or([1.0; 4]),
            ..Queries::default()
        },
        variables: spell_color
            .map(|c| {
                variables(&[
                    ("color.r", c[0]),
                    ("color.g", c[1]),
                    ("color.b", c[2]),
                    ("color.a", c[3]),
                ])
            })
            .unwrap_or_default(),
        ..SpawnRequest::default()
    }
}

/// Seconds between hit-particle bursts on a block being mined; needs independent measurement.
const CRACK_INTERVAL_SECONDS: f32 = 0.2;
/// Largest server particle count a critical hit may request.
const MAX_CRITICAL_PARTICLES: i32 = 256;

/// Deterministic jitter in `[-0.4, 0.4]` per axis for a burst piece.
fn jitter(seed: u64) -> [f32; 3] {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    std::array::from_fn(|_| {
        state ^= state >> 29;
        state = state.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        ((state >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.8
    })
}

/// One single-piece spawn per burst piece, each jittered around `origin`.
pub fn burst_requests(
    effect: &str,
    origin: [f32; 3],
    pieces: u64,
    seed: u64,
) -> impl Iterator<Item = SpawnRequest> + '_ {
    (0..pieces).map(move |index| {
        let offset = jitter(seed ^ (index << 32));
        SpawnRequest {
            effect: effect.to_owned(),
            position: std::array::from_fn(|i| origin[i] + offset[i]),
            seed: seed.wrapping_add(index),
            ..SpawnRequest::default()
        }
    })
}

/// Face index (0 down, 1 up, 2 north, 3 south, 4 west, 5 east) of `block` nearest the camera.
#[must_use]
pub fn face_toward(block: [i32; 3], camera: [f32; 3]) -> u8 {
    let delta: [f32; 3] = std::array::from_fn(|i| camera[i] - (block[i] as f32 + 0.5));
    let axis = (0..3)
        .max_by(|&a, &b| delta[a].abs().total_cmp(&delta[b].abs()))
        .unwrap_or(1);
    match (axis, delta[axis] >= 0.0) {
        (0, true) => 5,
        (0, false) => 4,
        (1, true) => 1,
        (1, false) => 0,
        (_, true) => 3,
        (_, false) => 2,
    }
}

/// `variable.particle_count` from a critical Animate's data, truncated as vanilla's `(int)` cast;
/// a non-finite value leaves the pack's fallback count in place.
fn critical_particle_variables(particle_count: f32) -> Vec<(String, f32)> {
    if !particle_count.is_finite() {
        return Vec::new();
    }
    let count = (particle_count as i32).clamp(0, MAX_CRITICAL_PARTICLES);
    vec![("particle_count".to_owned(), count as f32)]
}

/// Spawn request for a (magic) critical hit at `position` with the server's particle count.
#[must_use]
pub fn critical_hit_request(magic: bool, position: [f32; 3], particle_count: f32) -> SpawnRequest {
    let effect = if magic {
        ParticleEffect::MagicCriticalHitEmitter.identifier()
    } else {
        ParticleEffect::CriticalHitEmitter.identifier()
    };
    let mut request = named_request(effect, position, None);
    request.variables = critical_particle_variables(particle_count);
    request
}

/// Advances the crack cadence, keeping the remainder so it does not drift with
/// the frame rate; a long stall yields one burst, not a backlog.
pub fn crack_cadence_due(timer: &mut f32, delta_seconds: f32) -> bool {
    *timer += delta_seconds;
    if *timer < CRACK_INTERVAL_SECONDS {
        return false;
    }
    *timer = (*timer - CRACK_INTERVAL_SECONDS).min(CRACK_INTERVAL_SECONDS);
    true
}

#[cfg(test)]
mod legacy_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_ids_map_to_vanilla_effects() {
        // Wire ids as servers send them (`ParticleLegacyEvent | type`), from the native enum.
        for (id, effect) in [
            (1, ParticleEffect::BasicBubbleParticle),
            (8, ParticleEffect::BasicFlameParticle),
            (9, ParticleEffect::CandleFlameParticle),
            (10, ParticleEffect::LavaParticle),
            (18, ParticleEffect::BreezeWindExplosionEmitter),
            (20, ParticleEffect::HeartParticle),
            (27, ParticleEffect::WaterWakeParticle),
            (62, ParticleEffect::Sneeze),
            (81, ParticleEffect::WaxParticle),
            (83, ParticleEffect::ShriekParticle),
            (90, ParticleEffect::VaultConnectionParticle),
            (91, ParticleEffect::WindExplosionEmitter),
            (101, ParticleEffect::SulfurCubeGoo),
        ] {
            assert_eq!(
                classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | id, 0),
                Some(LevelParticle::Named {
                    effect,
                    spell_color: None
                }),
                "legacy particle {id}"
            );
        }
        assert_eq!(
            classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | 21, 7),
            Some(LevelParticle::Terrain { runtime_id: 7 })
        );
        assert_eq!(legacy_particle_effect(0), None);
        for (id, effect) in [
            (33, ParticleEffect::FallingDust),
            (57, ParticleEffect::ColoredFlameParticle),
            (58, ParticleEffect::SparklerEmitter),
        ] {
            assert_eq!(
                classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | id, 0x00ff_8000),
                Some(LevelParticle::Named {
                    effect,
                    spell_color: Some([1.0, 128.0 / 255.0, 0.0, 1.0])
                }),
                "legacy particle {id} keeps its colour"
            );
        }
        // Native emits one particle manually; the pack's lingering emitter needs cloud variables.
        assert_eq!(
            classify_level_event(
                LEVEL_EVENT_PARTICLE_FLAG | ParticleType::DragonBreath.wire_value(),
                0
            ),
            None
        );
    }

    #[test]
    fn legacy_notes_carry_their_pitch_colour() {
        let Some(LevelParticle::Note { color }) = classify_level_event(
            LEVEL_EVENT_PARTICLE_FLAG | ParticleType::Note.wire_value(),
            0,
        ) else {
            panic!("a legacy note is a note");
        };
        // Pitch 0 is vanilla's green note.
        assert!(
            (color[0] - 0.35).abs() < 1e-3 && color[1] > 0.9 && color[2] == 0.0,
            "{color:?}"
        );
        assert_ne!(note_color(12), note_color(0));
        assert_eq!(note_color(25), note_color(0));
    }

    #[test]
    fn legacy_ids_follow_the_protocol_particle_types() {
        // Ids from the protocol's ParticleType enum.
        for (id, effect) in [
            (9, ParticleEffect::CandleFlameParticle),
            (10, ParticleEffect::LavaParticle),
            (18, ParticleEffect::BreezeWindExplosionEmitter),
            (19, ParticleEffect::MobflameSingle),
            (20, ParticleEffect::HeartParticle),
            (28, ParticleEffect::WaterDripParticle),
            (29, ParticleEffect::LavaDripParticle),
            (44, ParticleEffect::NoteParticle),
            (73, ParticleEffect::SoulParticle),
            (75, ParticleEffect::PortalReverseParticle),
            (82, ParticleEffect::ElectricSparkParticle),
            (84, ParticleEffect::SculkSoulParticle),
            (88, ParticleEffect::DustPlume),
            (89, ParticleEffect::WhiteSmokeParticle),
        ] {
            assert_eq!(
                legacy_particle_effect(id),
                Some(effect),
                "legacy particle {id}"
            );
        }
        assert_eq!(
            classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | 21, 9),
            Some(LevelParticle::Terrain { runtime_id: 9 })
        );
        assert!(matches!(
            classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | 38, 0),
            Some(LevelParticle::FixedItemIcon {
                identifier: "minecraft:slime_ball",
                ..
            })
        ));
        assert!(matches!(
            classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | 33, 0x00ff_0000u32 as i32),
            Some(LevelParticle::Named { effect: ParticleEffect::FallingDust, spell_color: Some(color) }) if color[0] == 1.0
        ));
    }

    #[test]
    fn level_events_classify_by_kind() {
        assert_eq!(
            classify_level_event(2001, 77),
            Some(LevelParticle::BlockBreak { runtime_id: 77 })
        );
        assert_eq!(
            classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | 8, 0),
            Some(LevelParticle::Named {
                effect: ParticleEffect::BasicFlameParticle,
                spell_color: None
            })
        );
        assert!(classify_level_event(1000, 0).is_none());
        assert!(matches!(
            classify_level_event(2002, 0x00ff_0000u32 as i32),
            Some(LevelParticle::Named { spell_color: Some(color), .. }) if color[0] == 1.0
        ));
    }

    #[test]
    fn icon_crack_events_split_item_id_and_aux() {
        let icon_crack = ParticleType::IconCrack.wire_value();
        assert_eq!(
            classify_level_event(LEVEL_EVENT_PARTICLE_FLAG | icon_crack, (300 << 16) | 2),
            Some(LevelParticle::ItemIcon {
                network_id: 300,
                aux: 2
            })
        );
        // Projectile hits send the type in the low half and the item id in the high half.
        assert_eq!(
            classify_level_event(2009, (300 << 16) | icon_crack),
            Some(LevelParticle::ItemIcon {
                network_id: 300,
                aux: 0
            })
        );
        assert_eq!(
            classify_level_event(
                LEVEL_EVENT_PARTICLE_FLAG | ParticleType::SnowballPoof.wire_value(),
                0
            ),
            Some(LevelParticle::FixedItemIcon {
                identifier: assets::facts::VanillaItem::Snowball.identifier(),
                count: 1
            })
        );
    }

    #[test]
    fn crack_event_splits_runtime_id_and_face() {
        assert_eq!(
            classify_level_event(LevelEvent::ParticlesCrackBlock.wire_value(), (1 << 24) | 5),
            Some(LevelParticle::BlockCrack {
                runtime_id: 5,
                face: 1
            })
        );
    }

    #[test]
    fn face_crack_events_preserve_all_block_id_bits() {
        let events = [
            LevelEvent::ParticlesCrackBlockDown,
            LevelEvent::ParticlesCrackBlockUp,
            LevelEvent::ParticlesCrackBlockNorth,
            LevelEvent::ParticlesCrackBlockSouth,
            LevelEvent::ParticlesCrackBlockWest,
            LevelEvent::ParticlesCrackBlockEast,
        ];
        for (face, event) in events.into_iter().enumerate() {
            for runtime_id in [7, 0x7abc_def0, 0xfabc_def0_u32 as i32] {
                assert_eq!(
                    classify_level_event(event.wire_value(), runtime_id),
                    Some(LevelParticle::BlockCrack {
                        runtime_id,
                        face: face as u8,
                    })
                );
            }
            assert!(is_particle_level_event(event.wire_value()));
        }
        assert!(!matches!(
            classify_level_event(LevelEvent::ParticlesCrackBlockDown.wire_value() - 1, 0),
            Some(LevelParticle::BlockCrack { .. })
        ));
        assert!(!matches!(
            classify_level_event(LevelEvent::ParticlesCrackBlockEast.wire_value() + 1, 0),
            Some(LevelParticle::BlockCrack { .. })
        ));
    }

    #[test]
    fn molang_maps_flatten_in_both_layouts() {
        let object = parse_molang_variables(
            r#"{"variable.speed": 2.5, "variable.direction": {"x": 1, "y": 2, "z": 3}}"#,
        );
        assert!(object.contains(&("speed".to_owned(), 2.5)));
        assert!(object.contains(&("direction.y".to_owned(), 2.0)));
        let array = parse_molang_variables(
            r#"[{"name": "variable.size", "value": {"type": "float", "value": 4}}]"#,
        );
        assert_eq!(array, vec![("size".to_owned(), 4.0)]);
        assert!(parse_molang_variables("not json").is_empty());
    }

    #[test]
    fn script_scalar_names_can_arrive_without_a_variable_prefix() {
        assert_eq!(
            parse_molang_variables(
                r#"[{"name":"Surface_Type","value":{"type":"float","value":7}},{"name":"q.health","value":3}]"#
            ),
            vec![("surface_type".to_owned(), 7.)]
        );
    }

    #[test]
    fn packet_variables_after_the_first_sixty_four_reach_the_effect() {
        let mut entries: Vec<_> = (0..64)
            .map(|i| {
                serde_json::json!({
                    "name": format!("variable.unused{i}"), "value": {"type": "float", "value": 0}
                })
            })
            .collect();
        entries.push(serde_json::json!({"name": "v.face", "value": {
            "type": "member_array", "value": [
                {"name": ".x", "value": {"type": "float", "value": -1}},
                {"name": ".y", "value": {"type": "float", "value": 0}},
                {"name": ".z", "value": {"type": "float", "value": 1}}
            ]
        }}));
        entries
            .push(serde_json::json!({"name": "v.surface", "value": {"type": "float", "value": 4}}));
        let vars = parse_molang_variables(&serde_json::to_string(&entries).unwrap());
        assert_eq!(
            &vars[64..],
            &[
                ("face.x".into(), -1.),
                ("face.y".into(), 0.),
                ("face.z".into(), 1.),
                ("surface".into(), 4.)
            ]
        );
    }

    #[test]
    fn member_array_structs_flatten_to_their_members() {
        // Geyser's colour variable for glow, wax and scrape particles.
        let colour = parse_molang_variables(
            r#"[{ "name": "variable.color", "value": { "type": "member_array", "value": [{"name": ".r", "value": { "type": "float", "value": 0.6}},{"name": ".g", "value": {"type": "float", "value": 1.0}},{"name": ".b", "value": {"type": "float", "value": 0.8}}]}}]"#,
        );
        assert_eq!(
            colour,
            vec![
                ("color.r".to_owned(), 0.6),
                ("color.g".to_owned(), 1.0),
                ("color.b".to_owned(), 0.8)
            ]
        );
    }

    #[test]
    fn crack_requests_sit_on_the_hit_face_with_fewer_pieces() {
        let tile = TileRequest {
            key: 1,
            size: 16,
            pixels: vec![0; 1024].into(),
        };
        let request = block_crack_request("block_destruct", [0, 0, 0], 1, tile, [1.0; 4]);
        assert!(request.position[1] > 1.0);
        assert!(
            request
                .variables
                .iter()
                .any(|(name, value)| name == "emitter_particles_count"
                    && *value == BLOCK_CRACK_PARTICLES)
        );
    }

    #[test]
    fn destruction_request_drives_the_native_default_burst() {
        use crate::{system::ParticleSystem, world::EmptyWorld};
        let mut system = ParticleSystem::default();
        // Synthetic emitter checks the real request through the live engine.
        assert!(system.register_effect(br#"{"particle_effect":{"description":{
          "identifier":"minecraft:test_terrain","basic_render_parameters":{"material":"particles_alpha","texture":"atlas.terrain"}},
          "components":{"minecraft:emitter_lifetime_once":{"active_time":1},
          "minecraft:emitter_rate_instant":{"num_particles":"variable.emitter_particles_count"},
          "minecraft:particle_appearance_billboard":{"size":[0.1,0.1]},
          "minecraft:particle_lifetime_expression":{"max_lifetime":1}}}}"#));
        let request = block_break_request(
            "minecraft:test_terrain",
            [-2, 3, 4],
            TileRequest {
                key: 1,
                size: 16,
                pixels: vec![255; 16 * 16 * 4].into(),
            },
            [1.0; 4],
        );
        assert_eq!(request.position, [-1.5, 3.5, 4.5]);
        assert!(request.variables.contains(&(
            "emitter_intensity".into(),
            BLOCK_BREAK_PARTICLES.powf(1.0 / 3.0)
        )));
        assert!(system.spawn_terrain(&request).is_some());
        system.tick(0.01, &EmptyWorld);
        assert_eq!(system.live_particles(), BLOCK_BREAK_PARTICLES as usize);
    }

    /// The server's critical count reaches the emitter; unusable data keeps the pack fallback.
    #[test]
    fn critical_hits_bind_the_server_particle_count() {
        let bound = |data| critical_particle_variables(data);
        assert_eq!(bound(12.7), [("particle_count".to_owned(), 12.0)]);
        assert_eq!(bound(0.0), [("particle_count".to_owned(), 0.0)]);
        assert_eq!(bound(1.0e9), [("particle_count".to_owned(), 256.0)]);
        assert!(bound(f32::NAN).is_empty());
    }

    /// Frame times that straddle the interval keep a steady five bursts per second.
    #[test]
    fn crack_cadence_keeps_the_remainder() {
        let mut timer = 0.0;
        let bursts = (0..61)
            .filter(|_| crack_cadence_due(&mut timer, 0.07))
            .count();
        assert_eq!(
            bursts, 21,
            "4.27 s at 0.2 s per burst, not one per three frames"
        );
    }
}
