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
    by_biome: BTreeMap<Box<str>, BiomeFogRoute>,
}

/// Direct fields are resolved after the stack selects its default fog.
#[derive(Default)]
struct BiomeFogRoute {
    base_identifier: Option<Box<str>>,
    inherited: Option<FogProfile>,
    air_color: Option<u32>,
    water_color: Option<u32>,
    water_distance: Option<f32>,
}

impl BiomeFogRoute {
    /// Inheriting identifiers override the biome's direct fields one medium at a time.
    fn resolve(self, fogs: &Profiles, default: Option<&FogProfile>) -> Option<FogProfile> {
        let base = self.base_identifier.as_ref().and_then(|id| fogs.get(id));
        let lower = if self.air_color.is_some()
            || self.water_color.is_some()
            || self.water_distance.is_some()
        {
            Some(self.direct_profile(base, default))
        } else {
            base.cloned()
        };
        let Some(mut profile) = self.inherited else {
            return lower;
        };
        if let Some(lower) = lower {
            inherit_media(&mut profile, &lower.distances);
        }
        Some(profile)
    }

    /// Direct fields rebuild only air and water. A new water color resets the range.
    fn direct_profile(
        &self,
        base: Option<&FogProfile>,
        default: Option<&FogProfile>,
    ) -> FogProfile {
        let mut direct = Vec::new();
        let air = base.and_then(|fog| fog.distance(FogMedium::Air));
        if let Some(rgb8) = self.air_color.or_else(|| air.map(|distance| distance.rgb8)) {
            let mut air = air
                .or_else(|| default.and_then(|fog| fog.distance(FogMedium::Air)))
                .unwrap_or(FogDistance {
                    medium: FogMedium::Air,
                    mode: FogDistanceMode::RenderRelative,
                    start_bits: 0.92_f32.to_bits(),
                    end_bits: 1.0_f32.to_bits(),
                    rgb8,
                    transition: None,
                });
            air.rgb8 = rgb8;
            air.transition = None;
            direct.push(air);
        }
        let water = base
            .filter(|_| self.water_color.is_none())
            .and_then(|fog| fog.distance(FogMedium::Water));
        if water.is_some() || self.water_color.is_some() || self.water_distance.is_some() {
            let mut water = water
                .or_else(|| default.and_then(|fog| fog.distance(FogMedium::Water)))
                .unwrap_or(FogDistance {
                    medium: FogMedium::Water,
                    mode: FogDistanceMode::Fixed,
                    start_bits: 0,
                    end_bits: 15.0_f32.to_bits(),
                    rgb8: 0x44aff5,
                    transition: None,
                });
            water.rgb8 = self.water_color.unwrap_or(water.rgb8);
            if let Some(end) = self.water_distance {
                water.start_bits = water.start().min(end).to_bits();
                water.end_bits = end.to_bits();
            }
            water.transition = None;
            direct.push(water);
        }
        // Anonymous profiles receive a collision-free name on registration.
        FogProfile {
            identifier: Box::default(),
            distances: direct.into_boxed_slice(),
        }
    }
}

impl BiomeFogRoutes {
    /// A replacement identifier resets both the direct fields and the inherited layers.
    pub(super) fn overlay(&mut self, root: &Value, fogs: &Profiles) {
        let Some(entries) = root["biomes"].as_object() else {
            return;
        };
        if root["biomes"]["default"]["remove_all_prior_fog"] == true {
            self.by_biome.clear();
        }
        let mut unresolved = 0;
        for (name, entry) in entries {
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
            if let Some(id) = entry["fog_identifier"].as_str() {
                // Replacement clears the previous route even when lookup fails.
                let inherit = entry["inherit_from_prior_fog"].as_bool() == Some(true);
                if !inherit {
                    self.by_biome.remove(&key);
                }
                let Some(profile) = fogs.get(id) else {
                    unresolved += 1;
                    continue;
                };
                let route = self.by_biome.entry(key).or_default();
                if !inherit {
                    route.base_identifier = Some(profile.identifier.clone());
                    continue;
                }
                let mut profile = profile.clone();
                if let Some(prior) = &route.inherited {
                    inherit_media(&mut profile, &prior.distances);
                }
                route.inherited = Some(profile);
                continue;
            }
            let air = fog_rgb(&entry["fog_color"]);
            let water = fog_rgb(&entry["water_fog_color"]);
            let distance = entry["water_fog_distance"]
                .as_f64()
                .map(|value| value.max(0.0) as f32)
                .filter(|value| value.is_finite());
            if air.is_some() || water.is_some() || distance.is_some() {
                let route = self.by_biome.entry(key).or_default();
                // A biome retains its base identifier. The table default does not.
                if name == "default" {
                    route.base_identifier = None;
                }
                route.inherited = None;
                route.air_color = air.or(route.air_color);
                route.water_color = water.or(route.water_color);
                route.water_distance = distance.or(route.water_distance);
            }
        }
        if unresolved > 0 {
            bevy::log::warn!(
                unresolved,
                "unresolved fog identifiers in biomes_client.json"
            );
        }
    }

    /// Compile routed defaults into the biome layer without changing named server fogs.
    pub(super) fn apply(
        mut self,
        biomes: &mut BTreeMap<Box<str>, BiomeVisualProfile>,
        fogs: &mut Profiles,
        runtime: &RuntimeAtmosphereAssets,
    ) {
        let default = self
            .by_biome
            .remove("default")
            .and_then(|route| route.resolve(fogs, None));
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
        let mut merged = Vec::<FogProfile>::new();
        let mut next = 0;
        for (name, biome) in biomes {
            let routed = self
                .by_biome
                .remove(name)
                .and_then(|route| route.resolve(fogs, default.as_ref()));
            let Some(mut profile) = routed.or_else(|| fogs.get(&biome.fog_identifier).cloned())
            else {
                continue;
            };
            inherit_media(&mut profile, &fallback);
            if fogs.get(&profile.identifier) == Some(&profile) {
                biome.fog_identifier = profile.identifier;
                continue;
            }
            if let Some(existing) = merged.iter().find(|fog| fog.distances == profile.distances) {
                biome.fog_identifier = existing.identifier.clone();
                continue;
            }
            if fogs.len() + merged.len() >= assets::MAX_ENVIRONMENT_PROFILES {
                bevy::log::warn!(biome = %name, "no room for a merged fog profile");
                continue;
            }
            profile.identifier = merged_identifier(fogs, &mut next);
            biome.fog_identifier = profile.identifier.clone();
            merged.push(profile);
        }
        fogs.extend(merged.into_iter().map(|fog| (fog.identifier.clone(), fog)));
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
