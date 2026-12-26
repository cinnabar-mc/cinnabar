//! Optional pack fog parsing shares carrier validation and transition data.

use assets::{
    BiomeVisualProfile, FogDistance, FogDistanceMode, FogMedium, FogProfile, FogTransition,
    RuntimeAtmosphereAssets,
};
use serde_json::Value;
use std::collections::BTreeMap;

const DEFAULT_FOG: &str = "minecraft:fog_default";

type Profiles = BTreeMap<Box<str>, FogProfile>;

/// The legacy biome table merges separately from client-biome components.
#[derive(Default)]
pub(super) struct BiomeFogRoutes {
    by_biome: Profiles,
}

impl BiomeFogRoutes {
    /// Each entry replaces the previous route unless it explicitly inherits missing media.
    pub(super) fn overlay(&mut self, root: &Value, fogs: &Profiles) {
        let Some(entries) = root["biomes"].as_object() else {
            return;
        };
        if root["biomes"]["default"]["remove_all_prior_fog"] == true {
            self.by_biome.clear();
        }
        for (name, entry) in entries {
            let Some(id) = entry["fog_identifier"].as_str() else {
                continue;
            };
            let Some(profile) = fogs.get(id) else {
                bevy::log::warn!(biome = %name, fog = id, "unresolved biome fog");
                continue;
            };
            if name.is_empty() || name.len() > assets::MAX_ENVIRONMENT_IDENTIFIER_BYTES {
                continue;
            }
            let key: Box<str> = if name == "default" || name.contains(':') {
                name.as_str().into()
            } else {
                format!("minecraft:{name}").into()
            };
            if key.len() > assets::MAX_ENVIRONMENT_IDENTIFIER_BYTES
                || (self.by_biome.len() >= assets::MAX_ENVIRONMENT_PROFILES
                    && !self.by_biome.contains_key(&key))
            {
                continue;
            }
            let mut current = profile.clone();
            if entry["inherit_from_prior_fog"] == true
                && let Some(prior) = self.by_biome.get(&key)
            {
                inherit_media(&mut current, &prior.distances);
            }
            self.by_biome.insert(key, current);
        }
    }

    /// Compile routed defaults into the biome layer without changing named server fogs.
    pub(super) fn apply(
        mut self,
        biomes: &mut BTreeMap<Box<str>, BiomeVisualProfile>,
        fogs: &mut Profiles,
        runtime: &RuntimeAtmosphereAssets,
    ) {
        let default = self.by_biome.remove("default");
        let fallback = default_overrides(
            default.as_ref(),
            fogs.get(DEFAULT_FOG),
            runtime.fog_profile(DEFAULT_FOG),
        );
        if self.by_biome.is_empty() && fallback.is_empty() {
            return;
        }
        for name in self.by_biome.keys() {
            if !biomes.contains_key(name)
                && let Some(profile) = super::biome_profile(biomes, name)
            {
                biomes.insert(name.clone(), profile);
            }
        }
        let mut merged = BTreeMap::<Box<str>, Box<str>>::new();
        let mut next = 0;
        for (name, biome) in biomes {
            let Some(selected) = self
                .by_biome
                .get(name)
                .or_else(|| fogs.get(&biome.fog_identifier))
            else {
                continue;
            };
            let inherited = fogs.get(&selected.identifier) != Some(selected);
            if !inherited && let Some(id) = merged.get(&selected.identifier) {
                biome.fog_identifier = id.clone();
                continue;
            }
            let mut profile = selected.clone();
            inherit_media(&mut profile, &fallback);
            if !inherited && profile == *selected {
                biome.fog_identifier = profile.identifier;
                continue;
            }
            if fogs.len() >= assets::MAX_ENVIRONMENT_PROFILES {
                bevy::log::warn!(biome = %name, "no room for a merged fog profile");
                continue;
            }
            let id = merged_identifier(fogs, &mut next);
            if !inherited {
                merged.insert(profile.identifier, id.clone());
            }
            profile.identifier = id.clone();
            fogs.insert(id.clone(), profile);
            biome.fog_identifier = id;
        }
    }
}

/// Merged routes must never replace a definition a pack or server can reference by name.
fn merged_identifier(fogs: &Profiles, next: &mut usize) -> Box<str> {
    loop {
        let id: Box<str> = format!("cinnabar:merged_fog_{next}").into();
        *next += 1;
        if !fogs.contains_key(&id) {
            return id;
        }
    }
}

/// The frame resolver already supplies the named default. Only compile differences into biomes.
fn default_overrides(
    selected: Option<&FogProfile>,
    named: Option<&FogProfile>,
    base: Option<&FogProfile>,
) -> Vec<FogDistance> {
    FogMedium::ALL
        .into_iter()
        .filter_map(|medium| {
            let fallback = named.and_then(|fog| fog.distance(medium));
            let distance = selected
                .or(named)
                .and_then(|fog| fog.distance(medium))
                .or_else(|| base?.distance(medium))?;
            (Some(distance) != fallback).then_some(distance)
        })
        .collect()
}

/// Keep the start, end, color and transition of each authored medium together.
fn inherit_media(profile: &mut FogProfile, lower: &[FogDistance]) {
    if lower.iter().any(|d| profile.distance(d.medium).is_none()) {
        profile.distances = FogMedium::ALL
            .into_iter()
            .filter_map(|medium| {
                profile
                    .distance(medium)
                    .or_else(|| lower.iter().find(|d| d.medium == medium).copied())
            })
            .collect();
    }
}

/// Parses finite supported fog distances, dropping unfamiliar media independently.
pub(super) fn fog_profile(root: &Value) -> Option<FogProfile> {
    let settings = &root["minecraft:fog_settings"];
    let identifier = settings["description"]["identifier"].as_str()?;
    if identifier.is_empty() || identifier.len() > assets::MAX_ENVIRONMENT_IDENTIFIER_BYTES {
        return None;
    }
    let mut distances = Vec::new();
    for (medium, source) in settings["distance"].as_object()? {
        let Some(medium) = FogMedium::from_source_name(medium) else {
            continue;
        };
        let Some((mode, start_bits, end_bits, rgb8)) = distance_fields(source) else {
            continue;
        };
        let transition = if source["transition_fog"].is_null() {
            None
        } else if let Some(transition) = transition(&source["transition_fog"]) {
            Some(transition)
        } else {
            continue;
        };
        distances.push(FogDistance {
            medium,
            mode,
            start_bits,
            end_bits,
            rgb8,
            transition,
        });
    }
    distances.sort_by_key(|distance| distance.medium);
    (!distances.is_empty()).then(|| FogProfile {
        identifier: identifier.into(),
        distances: distances.into_boxed_slice(),
    })
}

/// Uses the same finite, ordered distance bounds as the pinned atmosphere carrier.
fn distance_fields(source: &Value) -> Option<(FogDistanceMode, u32, u32, u32)> {
    let mode = FogDistanceMode::from_source_name(source["render_distance_type"].as_str()?)?;
    let start = source["fog_start"].as_f64()? as f32;
    let end = source["fog_end"].as_f64()? as f32;
    if !start.is_finite() || !end.is_finite() || end < start {
        return None;
    }
    Some((
        mode,
        start.to_bits(),
        end.to_bits(),
        fog_rgb(&source["fog_color"])?,
    ))
}

/// Distance fog uses the RGB channels of packed ARGB strings or byte arrays.
fn fog_rgb(value: &Value) -> Option<u32> {
    if let Some(hex) = value.as_str().and_then(|s| s.strip_prefix('#'))
        && hex.len() == 8
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Some(u32::from_str_radix(hex, 16).ok()? & 0x00ff_ffff);
    }
    if let Some(channels) = value.as_array()
        && matches!(channels.len(), 3 | 4)
        && channels.iter().all(Value::is_i64)
    {
        return channels[..3].iter().try_fold(0, |rgb, channel| {
            Some((rgb << 8) | channel.as_i64()?.clamp(0, 255) as u32)
        });
    }
    parse_rgb(value)
}

/// Retains pack transition fields and delegates their bounds to the shared fog validator.
fn transition(source: &Value) -> Option<FogTransition> {
    let initial = &source["init_fog"];
    if !initial["transition_fog"].is_null() {
        return None;
    }
    let (mode, start_bits, end_bits, rgb8) = distance_fields(initial)?;
    let bits = |key: &str| source[key].as_f64().map(|value| (value as f32).to_bits());
    let transition = FogTransition {
        mode,
        start_bits,
        end_bits,
        rgb8,
        min_percent_bits: bits("min_percent")?,
        mid_seconds_bits: bits("mid_seconds")?,
        mid_percent_bits: bits("mid_percent")?,
        max_seconds_bits: bits("max_seconds")?,
    };
    transition.is_valid().then_some(transition)
}

/// Accepts Bedrock's RGB hex strings and numeric RGB triples.
pub(super) fn parse_rgb(value: &Value) -> Option<u32> {
    if let Some(text) = value.as_str() {
        let text = text.strip_prefix('#').unwrap_or(text);
        return (text.len() == 6)
            .then(|| u32::from_str_radix(text, 16).ok())
            .flatten();
    }
    let channels = value.as_array()?;
    if channels.len() != 3 {
        return None;
    }
    let mut rgb = 0;
    for channel in channels {
        let value = channel.as_f64()?;
        if !(0.0..=1.0).contains(&value) {
            return None;
        }
        rgb = (rgb << 8) | (value * 255.0).round() as u32;
    }
    Some(rgb)
}
