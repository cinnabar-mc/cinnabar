//! Legacy spawn egg icons for server actors: `description.spawn_egg` either names a pinned
//! atlas variant or colours the shared egg mask.
//!
//! Vanilla reads the actor icon map in `textures/item_texture.json`. Server packs often omit
//! that atlas, so `texture_index` is resolved through the merged pack atlas first and the
//! pinned generated table second. A higher pack always wins an actor definition, and within a
//! layer the highest `min_engine_version` the client supports wins. Art a session pack gives a
//! reviewed actor also reaches the generic `minecraft:spawn_egg` auxiliaries that draw it.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use assets::icon::{SpawnEggAtlas, spawn_egg_atlas};
use assets::texture::policy::MAX_SUBSCRIBER_BYTES;
use client_ui::ui_runtime::presentation::SessionIcon;
use pack_runtime::pack_textures::{DecodedTexture, parse_pack_json};
use resource_pack::LayeredPackView;
use serde_json::Value;

use super::{MAX_SESSION_ICONS, icon, images, vanilla};

/// One actor's spawn egg declaration after layer and engine-version selection.
struct ActorEgg {
    minimum: [u32; 3],
    egg: Option<Value>,
}

/// Appends an icon for each registered spawn egg item whose actor declares art this client can
/// draw, keeping icons a pack or registry key already resolved. A generic egg in `keyed` took
/// variant zero from its icon key, which covers every auxiliary.
pub(super) fn append(
    view: &LayeredPackView,
    registered: &HashSet<Arc<str>>,
    atlases: &HashMap<String, Vec<String>>,
    block_rendered: &HashSet<Arc<str>>,
    keyed: &HashSet<Arc<str>>,
    icons: &mut Vec<SessionIcon>,
    retained_bytes: &mut usize,
) {
    if registered.is_empty() {
        return;
    }
    let selectors = pack_entity_compiler::generic_spawn_egg_selectors().unwrap_or_default();
    let actors = actors(view, registered, selectors);
    let generic = Arc::<str>::from(assets::facts::SPAWN_EGG_IDENTIFIER);
    let drawable = |identifier: &Arc<str>| {
        registered.contains(identifier) && !block_rendered.contains(identifier)
    };
    let generic_drawable = drawable(&generic) && !keyed.contains(&generic);
    // Each generic auxiliary draws the declaration of the actor it names, or its reviewed
    // replacement when the pack defines that replacement.
    let mut auxiliaries = HashMap::<&str, Vec<u32>>::new();
    for (auxiliary, actor) in selectors {
        let target = assets::facts::pack::rules()
            .superseding_egg(actor)
            .filter(|newer| actors.contains_key(*newer))
            .unwrap_or(actor);
        auxiliaries
            .entry(target.as_ref())
            .or_default()
            .push(*auxiliary);
    }
    let atlas = spawn_egg_atlas();
    let mut present = icons
        .iter()
        .map(|icon| (Arc::clone(&icon.identifier), icon.metadata))
        .collect::<HashSet<_>>();
    for (actor, definition) in &actors {
        if icons.len() >= MAX_SESSION_ICONS {
            break;
        }
        if assets::facts::pack::rules()
            .superseding_egg(actor)
            .is_some_and(|newer| actors.contains_key(newer))
        {
            continue;
        }
        let Some(egg) = &definition.egg else {
            continue;
        };
        let named: Arc<str> = assets::facts::pack::rules().egg_identifier(actor).into();
        let mut destinations = Vec::new();
        if drawable(&named) {
            destinations.push((named, 0));
        }
        if generic_drawable {
            let auxiliaries = auxiliaries.get(actor.as_ref()).into_iter().flatten();
            destinations.extend(auxiliaries.map(|auxiliary| (Arc::clone(&generic), *auxiliary)));
        }
        destinations.retain(|destination| !present.contains(destination));
        if destinations.is_empty() {
            continue;
        }
        let Some(texture) = resolve(view, atlases, atlas, egg) else {
            continue;
        };
        for destination in destinations {
            if publish(icons, retained_bytes, &destination, &texture) {
                present.insert(destination);
            }
        }
    }
}

/// Appends `texture` as the `(identifier, metadata)` icon when both session budgets allow it.
fn publish(
    icons: &mut Vec<SessionIcon>,
    retained_bytes: &mut usize,
    (identifier, metadata): &(Arc<str>, u32),
    texture: &DecodedTexture,
) -> bool {
    if icons.len() >= MAX_SESSION_ICONS
        || texture.rgba8.len() > MAX_SUBSCRIBER_BYTES.saturating_sub(*retained_bytes)
    {
        return false;
    }
    let mut replacement = icon(Arc::clone(identifier), texture.clone());
    replacement.metadata = *metadata;
    *retained_bytes += replacement.rgba8.len();
    icons.push(replacement);
    true
}

/// The winning spawn egg declaration of each actor, lowest pack layer first so a higher layer
/// replaces the whole definition. Actors a registered named egg or a reviewed generic selector
/// names are the only ones admitted.
fn actors(
    view: &LayeredPackView,
    registered: &HashSet<Arc<str>>,
    selectors: &[(u32, Box<str>)],
) -> BTreeMap<Box<str>, ActorEgg> {
    let supported = supported_version();
    let selector_actors = selectors
        .iter()
        .map(|(_, actor)| actor.as_ref())
        .collect::<HashSet<_>>();
    let mut actors = BTreeMap::new();
    for layer in view.layers() {
        let mut selected_actors = BTreeMap::<Box<str>, ActorEgg>::new();
        let mut ambiguous = HashSet::new();
        for path in layer.files_under("entity/") {
            if !path.ends_with(".json") {
                continue;
            }
            let Ok(Some(bytes)) = layer.read_file(path) else {
                continue;
            };
            let Some(document) = parse_pack_json(&bytes) else {
                continue;
            };
            let Some(description) = document.pointer("/minecraft:client_entity/description") else {
                continue;
            };
            let Some(identifier) = description.get("identifier").and_then(Value::as_str) else {
                continue;
            };
            let egg_identifier = assets::facts::pack::rules().egg_identifier(identifier);
            if !registered.contains(egg_identifier.as_str())
                && !selector_actors.contains(identifier)
            {
                continue;
            }
            let Some(minimum) = engine_version(description.get("min_engine_version")) else {
                continue;
            };
            if minimum > supported {
                continue;
            }
            let candidate = ActorEgg {
                minimum,
                egg: description.get("spawn_egg").cloned(),
            };
            match selected_actors.get_mut(identifier) {
                None => {
                    selected_actors.insert(identifier.into(), candidate);
                }
                Some(existing) if candidate.minimum > existing.minimum => {
                    ambiguous.remove(identifier);
                    *existing = candidate;
                }
                Some(existing)
                    if candidate.minimum == existing.minimum && existing.egg != candidate.egg =>
                {
                    ambiguous.insert(Box::<str>::from(identifier));
                }
                Some(_) => {}
            }
        }
        for (identifier, definition) in selected_actors {
            // An ambiguous layer replaces lower art with nothing rather than keeping stale art.
            let egg = if ambiguous.contains(&identifier) {
                None
            } else {
                definition.egg
            };
            actors.insert(
                identifier,
                ActorEgg {
                    minimum: definition.minimum,
                    egg,
                },
            );
        }
    }
    actors
}

/// Parses the client's pinned engine version, or `0.0.0` so unreadable pins draw no art.
fn supported_version() -> [u32; 3] {
    let text = assets::vanilla_source().tag.trim_start_matches('v');
    parse_version(text).unwrap_or([0; 3])
}

/// Parses an actor's `min_engine_version`, which an absent field leaves at `0.0.0`.
fn engine_version(value: Option<&Value>) -> Option<[u32; 3]> {
    parse_version(value.and_then(Value::as_str).unwrap_or("0.0.0"))
}

/// Parses the first three dot-separated version components.
fn parse_version(text: &str) -> Option<[u32; 3]> {
    let mut components = text.split('.');
    let mut version = [0; 3];
    for component in &mut version {
        *component = components.next()?.parse().ok()?;
    }
    Some(version)
}

/// Draws the egg: a valid colour pair composites the shared mask, otherwise `texture` and
/// `texture_index` select an atlas variant. Either way an incomplete declaration draws nothing.
fn resolve(
    view: &LayeredPackView,
    atlases: &HashMap<String, Vec<String>>,
    atlas: &SpawnEggAtlas,
    egg: &Value,
) -> Option<DecodedTexture> {
    let egg = egg.as_object()?;
    if egg.contains_key("base_color") || egg.contains_key("overlay_color") {
        let base = egg
            .get("base_color")
            .and_then(Value::as_str)
            .and_then(hex_colour)?;
        let overlay = egg
            .get("overlay_color")
            .and_then(Value::as_str)
            .and_then(hex_colour)?;
        return Some(compose(&mask(view, atlases, atlas)?, base, overlay));
    }
    let texture = egg.get("texture")?.as_str()?;
    let index = match egg.get("texture_index") {
        None => 0,
        Some(value) => u32::try_from(value.as_u64()?).ok()?,
    };
    let path = atlas_source(atlases, atlas, texture, index)?;
    let mut decoded = images::decode(view, path, vanilla::texture)?;
    decoded.retain_first_strip_frame();
    Some(decoded)
}

/// Resolves a variant through the merged pack atlas, then the pinned table of the alias named
/// by that table. A variant the pack omits keeps the pinned art; an unrelated alias does not.
fn atlas_source<'a>(
    atlases: &'a HashMap<String, Vec<String>>,
    atlas: &'a SpawnEggAtlas,
    texture: &str,
    index: u32,
) -> Option<&'a str> {
    if let Some(path) = atlases
        .get(texture)
        .and_then(|variants| variants.get(index as usize))
        .filter(|path| !path.is_empty())
    {
        return Some(path);
    }
    (texture == atlas.key())
        .then(|| atlas.path(index))
        .flatten()
}

/// The pack's shared egg mask when its atlas names one, else the pinned mask.
fn mask(
    view: &LayeredPackView,
    atlases: &HashMap<String, Vec<String>>,
    atlas: &SpawnEggAtlas,
) -> Option<DecodedTexture> {
    let path = atlases
        .get(atlas.key())
        .and_then(|variants| variants.get(atlas.mask_index()))
        .filter(|path| !path.is_empty())
        .map_or_else(|| atlas.mask_path(), String::as_str);
    let mut decoded = images::decode(view, path, vanilla::texture)?;
    decoded.retain_first_strip_frame();
    Some(decoded)
}

/// Colours the mask: red selects the base colour and green the overlay, each scaled by its
/// channel; blue is unused. Alpha comes from the mask, and every product rounds half up.
fn compose(mask: &DecodedTexture, base: [u8; 3], overlay: [u8; 3]) -> DecodedTexture {
    let mut rgba8 = mask.rgba8.clone();
    for pixel in rgba8.as_chunks_mut::<4>().0 {
        let [red, green, _, alpha] = *pixel;
        let colour = if green > 0 {
            scale(overlay, green)
        } else {
            scale(base, red)
        };
        *pixel = [colour[0], colour[1], colour[2], alpha];
    }
    DecodedTexture {
        width: mask.width,
        height: mask.height,
        rgba8,
    }
}

/// Scales each channel by `weight` out of 255, rounding half up.
fn scale(colour: [u8; 3], weight: u8) -> [u8; 3] {
    let weight = u16::from(weight);
    colour.map(|channel| ((u16::from(channel) * weight + 127) / 255) as u8)
}

/// Reads `#rrggbb`; alpha-bearing or short colours are not spawn egg colours.
fn hex_colour(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&hex[range], 16).ok();
    Some([channel(0..2)?, channel(2..4)?, channel(4..6)?])
}

#[cfg(test)]
mod tests;
