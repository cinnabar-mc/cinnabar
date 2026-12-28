//! Cinnabar extension: prepare optional environment layers for a live pack swap.

use assets::BiomeVisualProfile;
use bevy::prelude::Resource;
use pack_runtime::pack_textures::{decode_pack_texture, parse_pack_json};
use resource_pack::LayeredPackView;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

mod atmosphere;
use atmosphere::prepare_atmosphere;
#[cfg(test)]
use atmosphere::supports_texture_dimensions;
mod biomes;
mod fog;
use fog::{fog_profile, parse_rgb};
mod images;
mod particles;
mod publication;
pub use biomes::apply_biome_overlay;
pub use publication::EnvironmentPublication;

/// Original carriers retained so removing every optional layer restores their resources.
#[derive(Resource, Clone)]
pub struct EnvironmentBase {
    atmosphere: render_scene::AtmosphereTextureAssets,
    particles: Option<Arc<assets::RuntimeParticleAssets>>,
    weather: render_scene::WeatherTextureAssets,
    screen_overlays: Option<Arc<render_scene::ScreenOverlayTextures>>,
}

impl EnvironmentBase {
    /// Retains startup carrier resources before any optional stack is applied.
    pub fn new(
        atmosphere: render_scene::AtmosphereTextureAssets,
        particles: Option<Arc<assets::RuntimeParticleAssets>>,
        weather: render_scene::WeatherTextureAssets,
    ) -> Self {
        Self {
            atmosphere,
            particles,
            weather,
            screen_overlays: None,
        }
    }
}

pub struct PreparedEnvironment {
    atmosphere: Option<PreparedAtmosphere>,
    pub(crate) particles: Option<::particles::ParticleSystem>,
    pub dependencies: pack_runtime::reload_diff::Dependencies,
}

/// Environment images prepared together under the atmosphere subscriber's dependencies.
struct PreparedAtmosphere {
    atmosphere: render_scene::AtmosphereTextureAssets,
    weather: render_scene::WeatherTextureAssets,
    screen_overlays: Option<Arc<render_scene::ScreenOverlayTextures>>,
}

/// Decodes and builds environment resources entirely on the pack reload worker.
pub fn prepare_environment(
    view: &LayeredPackView,
    base: &EnvironmentBase,
    vanilla: Option<&assets::VanillaEntityRefs>,
    atmosphere_changed: bool,
    particles_changed: bool,
) -> PreparedEnvironment {
    use pack_runtime::reload_diff::{Subscriber, compile};
    let stack = view.shared_stack();
    let mut dependencies = Default::default();
    let atmosphere = atmosphere_changed.then(|| {
        compile(Subscriber::Atmosphere, &stack, &mut dependencies, |view| {
            PreparedAtmosphere {
                atmosphere: prepare_atmosphere(view, &base.atmosphere),
                weather: images::prepare_weather(view, &base.weather),
                screen_overlays: images::prepare_screen_overlays(
                    view,
                    base.screen_overlays.as_ref(),
                ),
            }
        })
    });
    let particles = particles_changed.then(|| {
        compile(Subscriber::Particles, &stack, &mut dependencies, |view| {
            particles::prepare_particles(view, base.particles.as_deref(), vanilla)
        })
    });
    PreparedEnvironment {
        atmosphere,
        particles,
        dependencies,
    }
}

/// Stream definitions before routes so lower layers can't exhaust a file list before overrides.
fn environment_files(view: &LayeredPackView) -> impl Iterator<Item = (&str, Arc<[u8]>)> {
    ["fogs/", "biomes/"]
        .into_iter()
        .flat_map(move |prefix| json_files(view, prefix))
}

/// Streams shared documents in layer and path order, including repeated paths across layers.
fn json_files<'a>(
    view: &'a LayeredPackView,
    prefix: &'a str,
) -> impl Iterator<Item = (&'a str, Arc<[u8]>)> {
    // An empty stack has no PackLayer to record the lookup.
    view.track_directory(prefix);
    view.layers().flat_map(move |pack| {
        pack.files_under(prefix)
            .into_vec()
            .into_iter()
            .filter(|path| path.ends_with(".json"))
            .filter_map(move |path| Some((path, pack.read_shared(path).ok()??)))
    })
}

/// Bounds the source bytes parsed for one family without limiting the number of documents.
fn layered_json<'a>(
    view: &'a LayeredPackView,
    prefix: &'a str,
) -> impl Iterator<Item = (&'a str, Arc<[u8]>)> {
    bounded_json(json_files(view, prefix))
}

/// Charges source bytes as the caller visits each document.
fn bounded_json<'a>(
    files: impl Iterator<Item = (&'a str, Arc<[u8]>)>,
) -> impl Iterator<Item = (&'a str, Arc<[u8]>)> {
    let mut total = 0usize;
    files.take_while(move |(_, bytes)| {
        total = total.saturating_add(bytes.len());
        total <= resource_pack::MAX_WINNING_BYTES
    })
}

/// Applies client-biome components only when their fog route resolves, retaining absent values.
fn overlay_biome_profile(
    root: &Value,
    profiles: &mut BTreeMap<Box<str>, BiomeVisualProfile>,
    fogs: &BTreeMap<Box<str>, assets::FogProfile>,
) {
    let biome = &root["minecraft:client_biome"];
    let Some(identifier) = biome["description"]["identifier"].as_str() else {
        return;
    };
    let Some(mut profile) = biome_profile(profiles, identifier) else {
        return;
    };
    let components = &biome["components"];
    for (key, field, target) in [
        (
            "minecraft:fog_appearance",
            "fog_identifier",
            &mut profile.fog_identifier,
        ),
        (
            "minecraft:atmosphere_identifier",
            "atmosphere_identifier",
            &mut profile.atmosphere_identifier,
        ),
        (
            "minecraft:lighting_identifier",
            "lighting_identifier",
            &mut profile.lighting_identifier,
        ),
    ] {
        if let Some(value) = components[key][field].as_str().filter(|value| {
            !value.is_empty() && value.len() <= assets::MAX_ENVIRONMENT_IDENTIFIER_BYTES
        }) {
            *target = value.into();
        }
    }
    if let Some(rgb) = parse_rgb(&components["minecraft:sky_color"]["sky_color"]) {
        profile.sky_rgb8 = Some(rgb);
    }
    if !fogs.contains_key(&profile.fog_identifier) {
        bevy::log::warn!(
            biome = identifier,
            fog = %profile.fog_identifier,
            "optional client-biome profile has an unresolved fog route; skipping entry"
        );
        return;
    }
    profiles.insert(identifier.into(), profile);
}

/// New biome names start with the overworld fallback's visual components.
fn biome_profile(
    profiles: &BTreeMap<Box<str>, BiomeVisualProfile>,
    identifier: &str,
) -> Option<BiomeVisualProfile> {
    if identifier.is_empty() || identifier.len() > assets::MAX_ENVIRONMENT_IDENTIFIER_BYTES {
        return None;
    }
    if let Some(profile) = profiles.get(identifier) {
        return Some(profile.clone());
    }
    if profiles.len() >= assets::MAX_ENVIRONMENT_PROFILES {
        return None;
    }
    let mut fallback = profiles
        .get(assets::facts::dimension_fallback_biome(0)?)?
        .clone();
    fallback.biome_identifier = identifier.into();
    Some(fallback)
}

#[cfg(test)]
mod tests;
