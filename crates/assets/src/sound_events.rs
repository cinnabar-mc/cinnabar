//! Parsed `sounds.json` routing: event names to sound-definition names with volume/pitch ranges.
//!
//! Block, entity, individual and interactive (per-material footstep) sections share one route
//! model. An explicit empty sound string is silence, distinct from an absent event.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// Material used when neither a resource-pack block entry nor a server component names a sound.
pub const DEFAULT_BLOCK_MATERIAL: &str = "stone";

/// Material whose events stand in for any event a block's own material lacks.
const FALLBACK_SOUND_MATERIAL: &str = "normal";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatRange {
    pub min: f32,
    pub max: f32,
}

impl FloatRange {
    pub const ONE: Self = Self { min: 1.0, max: 1.0 };

    /// Triangular value from two independent rolls in `[0, 1]`: the midpoint plus half the
    /// span times their difference, as vanilla samples sound volume and pitch.
    pub fn sample(self, first: f32, second: f32) -> f32 {
        let offset = first.clamp(0.0, 1.0) - second.clamp(0.0, 1.0);
        (self.min + self.max) * 0.5 + (self.max - self.min) * offset * 0.5
    }

    fn scaled(self, other: Self) -> Self {
        Self {
            min: self.min * other.min,
            max: self.max * other.max,
        }
    }

    fn from_json(value: &Value) -> Option<Self> {
        let number = |value: &Value| value.as_f64().map(|n| n as f32).filter(|n| n.is_finite());
        match value {
            Value::Array(pair) if pair.len() == 2 => {
                let (a, b) = (number(&pair[0])?, number(&pair[1])?);
                Some(Self {
                    min: a.min(b),
                    max: a.max(b),
                })
            }
            other => number(other).map(|n| Self { min: n, max: n }),
        }
    }
}

/// A resolved sound-definition name with its volume/pitch ranges.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundRoute {
    pub sound: Box<str>,
    pub volume: FloatRange,
    pub pitch: FloatRange,
}

/// An event entry as written: its own ranges replace its set's ranges, and an omitted
/// range inherits the set's.
#[derive(Clone, Debug, PartialEq)]
struct EventRoute {
    sound: Box<str>,
    volume: Option<FloatRange>,
    pitch: Option<FloatRange>,
}

impl EventRoute {
    /// Fills omitted ranges from the defining set.
    fn resolve(self, set: &EventSet) -> SoundRoute {
        SoundRoute {
            sound: self.sound,
            volume: self.volume.unwrap_or(set.volume),
            pitch: self.pitch.unwrap_or(set.pitch),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Silent,
    Route(EventRoute),
    /// Per-material alternatives keyed by material name plus `default`.
    ByMaterial(HashMap<Box<str>, Option<EventRoute>>),
}

#[derive(Clone, Debug, PartialEq)]
struct EventSet {
    base: Option<Box<str>>,
    volume: FloatRange,
    pitch: FloatRange,
    events: HashMap<Box<str>, Entry>,
}

impl Default for EventSet {
    fn default() -> Self {
        Self {
            base: None,
            volume: FloatRange::ONE,
            pitch: FloatRange::ONE,
            events: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct EntitySet {
    base: EventSet,
    variants: HashMap<Box<str>, EventSet>,
}

/// `sounds.json` routing plus the `blocks.json` block-to-material map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoundEventTables {
    blocks: HashMap<Box<str>, EventSet>,
    entity_defaults: EventSet,
    entities: HashMap<Box<str>, EntitySet>,
    individual: HashMap<Box<str>, Option<SoundRoute>>,
    interactive_blocks: HashMap<Box<str>, EventSet>,
    interactive_defaults: EventSet,
    interactive_entities: HashMap<Box<str>, EventSet>,
    materials: HashMap<Box<str>, Box<str>>,
}

fn event_route(value: &Value) -> Option<EventRoute> {
    match value {
        Value::String(name) if !name.is_empty() => Some(EventRoute {
            sound: name.as_str().into(),
            volume: None,
            pitch: None,
        }),
        Value::Object(map) => {
            let sound = map.get("sound")?.as_str().filter(|name| !name.is_empty())?;
            Some(EventRoute {
                sound: sound.into(),
                volume: map.get("volume").and_then(FloatRange::from_json),
                pitch: map.get("pitch").and_then(FloatRange::from_json),
            })
        }
        _ => None,
    }
}

/// Individual events belong to no set, so omitted ranges are unity.
fn route(value: &Value) -> Option<SoundRoute> {
    event_route(value).map(|found| SoundRoute {
        sound: found.sound,
        volume: found.volume.unwrap_or(FloatRange::ONE),
        pitch: found.pitch.unwrap_or(FloatRange::ONE),
    })
}

fn entry(value: &Value) -> Entry {
    if let Some(found) = event_route(value) {
        return Entry::Route(found);
    }
    match value {
        Value::Object(map) if !map.contains_key("sound") && !map.is_empty() => Entry::ByMaterial(
            map.iter()
                .map(|(material, value)| (material.as_str().into(), event_route(value)))
                .collect(),
        ),
        _ => Entry::Silent,
    }
}

fn event_set(value: &Value) -> Option<EventSet> {
    let map = value.as_object()?;
    let mut set = EventSet {
        base: map
            .get("base")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(Into::into),
        ..Default::default()
    };
    if let Some(range) = map.get("volume").and_then(FloatRange::from_json) {
        set.volume = range;
    }
    if let Some(range) = map.get("pitch").and_then(FloatRange::from_json) {
        set.pitch = range;
    }
    if let Some(Value::Object(events)) = map.get("events") {
        set.events = events
            .iter()
            .map(|(name, value)| (name.as_str().into(), entry(value)))
            .collect();
    }
    Some(set)
}

fn set_map(value: Option<&Value>) -> HashMap<Box<str>, EventSet> {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.as_str().into(), event_set(value)?)))
        .collect()
}

fn entity_map(value: Option<&Value>) -> HashMap<Box<str>, EntitySet> {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let base = event_set(value)?;
            let variants = value
                .pointer("/variants/map")
                .map(|map| set_map(Some(map)))
                .unwrap_or_default();
            Some((name.as_str().into(), EntitySet { base, variants }))
        })
        .collect()
}

fn bare(identifier: &str) -> &str {
    identifier.strip_prefix("minecraft:").unwrap_or(identifier)
}

/// Looks up an exact pack entry before trying the shared legacy block alias.
fn explicit_material<'a>(
    materials: &'a HashMap<Box<str>, Box<str>>,
    identifier: &str,
) -> Option<&'a str> {
    materials
        .get(bare(identifier))
        .or_else(|| materials.get(crate::legacy_resource_pack_block_alias(identifier)?))
        .map(AsRef::as_ref)
}

/// Accepts a lowered material name or the sound property of a block definition.
fn block_material(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value.get("sound").and_then(Value::as_str))
}

/// Outcome of an event lookup; `Silent` is an explicit empty sound, `Absent` means no entry.
#[derive(Clone, Debug, PartialEq)]
pub enum RouteLookup {
    Absent,
    Silent,
    Route(SoundRoute),
}

impl RouteLookup {
    pub fn route(self) -> Option<SoundRoute> {
        match self {
            Self::Route(route) => Some(route),
            _ => None,
        }
    }
}

fn lookup(set: &EventSet, event: &str, material: Option<&str>) -> RouteLookup {
    let Some(found) = set.events.get(event).or_else(|| set.events.get("default")) else {
        return RouteLookup::Absent;
    };
    let base = match found {
        Entry::Silent => return RouteLookup::Silent,
        Entry::Route(route) => route.clone(),
        Entry::ByMaterial(map) => {
            match map
                .get(material.unwrap_or("default"))
                .or_else(|| map.get("default"))
                .cloned()
                .flatten()
            {
                Some(route) => route,
                None => return RouteLookup::Silent,
            }
        }
    };
    RouteLookup::Route(base.resolve(set))
}

fn resolve(set: &EventSet, event: &str, material: Option<&str>) -> Option<SoundRoute> {
    lookup(set, event, material).route()
}

/// The set defining `event` along `material`'s `base` chain. A valid chain visits each
/// material once, which also bounds malformed cycles.
fn defining_set<'a>(
    sets: &'a HashMap<Box<str>, EventSet>,
    material: &str,
    event: &str,
) -> Option<&'a EventSet> {
    let mut material = material;
    for _ in 0..sets.len() {
        let set = sets.get(material)?;
        if set.events.contains_key(event) {
            return Some(set);
        }
        material = set.base.as_deref()?;
    }
    None
}

/// The set and event name a material plays for `event`, as the native lookup chooses them:
/// the material's own event through its `base` chain, else the `normal` material's event,
/// else that material's `default`. A material's own `default` is no fallback for other events.
/// An empty material disables block sound lookup.
fn material_event<'a>(
    sets: &'a HashMap<Box<str>, EventSet>,
    material: &str,
    event: &'a str,
) -> Option<(&'a EventSet, &'a str)> {
    if material.is_empty() {
        return None;
    }
    defining_set(sets, material, event)
        .map(|set| (set, event))
        .or_else(|| {
            [event, "default"].into_iter().find_map(|candidate| {
                defining_set(sets, FALLBACK_SOUND_MATERIAL, candidate).map(|set| (set, candidate))
            })
        })
}

impl SoundEventTables {
    /// Parses `sounds.json` (already JSONC-normalized) and a `block -> material` map.
    #[allow(clippy::field_reassign_with_default)]
    pub fn from_json(sounds: &Value, block_materials: &Value) -> Self {
        let mut tables = Self::default();
        tables.blocks = set_map(sounds.get("block_sounds"));
        if let Some(defaults) = sounds
            .pointer("/entity_sounds/defaults")
            .and_then(event_set)
        {
            tables.entity_defaults = defaults;
        }
        tables.entities = entity_map(sounds.pointer("/entity_sounds/entities"));
        for section in [
            "/individual_event_sounds/events",
            "/individual_named_sounds/sounds",
        ] {
            if let Some(Value::Object(events)) = sounds.pointer(section) {
                for (name, value) in events {
                    if let Some(found) = route(value) {
                        tables.individual.insert(name.as_str().into(), Some(found));
                    } else if value.as_str() == Some("")
                        || value.get("sound").and_then(Value::as_str) == Some("")
                    {
                        tables.individual.insert(name.as_str().into(), None);
                    }
                }
            }
        }
        tables.interactive_blocks = set_map(sounds.pointer("/interactive_sounds/block_sounds"));
        if let Some(defaults) = sounds
            .pointer("/interactive_sounds/entity_sounds/defaults")
            .and_then(event_set)
        {
            tables.interactive_defaults = defaults;
        }
        tables.interactive_entities =
            set_map(sounds.pointer("/interactive_sounds/entity_sounds/entities"));
        if let Value::Object(map) = block_materials {
            tables.materials = map
                .iter()
                .filter_map(|(block, value)| {
                    Some((bare(block).into(), block_material(value)?.into()))
                })
                .collect();
        }
        tables
    }

    /// Later tables replace same-named entries; used for server pack `sounds.json`.
    pub fn merge(&mut self, later: Self) {
        self.blocks.extend(later.blocks);
        self.entities.extend(later.entities);
        self.individual.extend(later.individual);
        self.interactive_blocks.extend(later.interactive_blocks);
        self.interactive_entities.extend(later.interactive_entities);
        self.materials.extend(later.materials);
        if !later.entity_defaults.events.is_empty() {
            self.entity_defaults = later.entity_defaults;
        }
        if !later.interactive_defaults.events.is_empty() {
            self.interactive_defaults = later.interactive_defaults;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
            && self.entity_defaults.events.is_empty()
            && self.entities.is_empty()
            && self.individual.is_empty()
            && self.interactive_blocks.is_empty()
            && self.interactive_defaults.events.is_empty()
            && self.interactive_entities.is_empty()
            && self.materials.is_empty()
    }

    /// Sound material name (`stone`, `wood`, ...) of a block identifier.
    pub fn material_of(&self, block_identifier: &str) -> Option<&str> {
        Some(explicit_material(&self.materials, block_identifier).unwrap_or(DEFAULT_BLOCK_MATERIAL))
    }

    /// Prefers an explicit pack material, then a nonempty component, then the default.
    pub fn material_of_with_component<'a>(
        &'a self,
        block_identifier: &str,
        component_material: Option<&'a str>,
    ) -> &'a str {
        explicit_material(&self.materials, block_identifier)
            .or_else(|| component_material.filter(|material| !material.is_empty()))
            .unwrap_or(DEFAULT_BLOCK_MATERIAL)
    }

    /// Resolves a block event through its base materials, then the `normal` material's event
    /// or default, preserving explicit silence and the defining material's ranges.
    pub fn block(&self, material: &str, event: &str) -> Option<SoundRoute> {
        let (set, event) = material_event(&self.blocks, material, event)?;
        resolve(set, event, None)
    }

    /// Route of an actor event; `variant` selects a `variants.map` entry when the base lacks it.
    pub fn entity(
        &self,
        identifier: &str,
        event: &str,
        variant: Option<&str>,
    ) -> Option<SoundRoute> {
        self.entity_lookup(identifier, event, variant).route()
    }

    /// Enumerates audible resolved events for an entity's default variant.
    pub fn entity_events<'a>(
        &'a self,
        identifier: &'a str,
    ) -> impl Iterator<Item = (&'a str, SoundRoute)> {
        let events: HashSet<_> = self
            .entity_defaults
            .events
            .keys()
            .chain(
                self.entities
                    .get(bare(identifier))
                    .into_iter()
                    .flat_map(|entity| {
                        entity.base.events.keys().chain(
                            entity
                                .variants
                                .get("default")
                                .into_iter()
                                .flat_map(|set| set.events.keys()),
                        )
                    }),
            )
            .collect();
        events.into_iter().filter_map(move |event| {
            self.entity(identifier, event, None)
                .map(|route| (event.as_ref(), route))
        })
    }

    /// Like [`Self::entity`] but distinguishing an explicit silent entry from no entry.
    pub fn entity_lookup(
        &self,
        identifier: &str,
        event: &str,
        variant: Option<&str>,
    ) -> RouteLookup {
        match self.explicit_entity_lookup(identifier, event, variant) {
            // Shared defaults keep their own ranges and never override explicit silence.
            RouteLookup::Absent => lookup(&self.entity_defaults, event, None),
            found => found,
        }
    }

    /// Looks up only events declared by this entity or its variant, excluding shared defaults.
    pub fn explicit_entity_lookup(
        &self,
        identifier: &str,
        event: &str,
        variant: Option<&str>,
    ) -> RouteLookup {
        let Some(entity) = self.entities.get(bare(identifier)) else {
            return RouteLookup::Absent;
        };
        let variant_set = variant
            .and_then(|key| entity.variants.get(key))
            .or_else(|| entity.variants.get("default"));
        if let Some(set) = variant_set.filter(|set| set.events.contains_key(event)) {
            return lookup(set, event, None);
        }
        if entity.base.events.contains_key(event) {
            return lookup(&entity.base, event, None);
        }
        RouteLookup::Absent
    }

    /// Footstep/fall/jump/land route of an actor moving over a block sound material. Block routes
    /// follow the material's base chain and then the `normal` material, as [`Self::block`] does,
    /// scaled by the actor's interactive volume/pitch (the shared default when it has none).
    pub fn interactive(&self, entity: &str, event: &str, material: &str) -> Option<SoundRoute> {
        let explicit = self.interactive_entities.get(bare(entity));
        if let Some(set) = explicit.filter(|set| set.events.contains_key(event)) {
            return resolve(set, event, Some(material));
        }
        let scale = explicit.unwrap_or(&self.interactive_defaults);
        if let Some((set, event)) = material_event(&self.interactive_blocks, material, event) {
            return resolve(set, event, Some(material)).map(|route| SoundRoute {
                volume: route.volume.scaled(scale.volume),
                pitch: route.pitch.scaled(scale.pitch),
                ..route
            });
        }
        resolve(&self.interactive_defaults, event, Some(material))
    }

    /// Distinguishes explicit individual silence from an absent event before fallback routing.
    pub fn individual_lookup(&self, event: &str) -> RouteLookup {
        match self.individual.get(event) {
            Some(Some(route)) => RouteLookup::Route(route.clone()),
            Some(None) => RouteLookup::Silent,
            None => RouteLookup::Absent,
        }
    }

    /// Named individual sound event (`bucket.fill.water`, `random.click`, ...).
    pub fn individual(&self, event: &str) -> Option<&SoundRoute> {
        self.individual.get(event).and_then(Option::as_ref)
    }

    /// Iterates audible individual event routes, omitting explicit silence.
    pub fn individual_events(&self) -> impl Iterator<Item = (&str, &SoundRoute)> {
        self.individual
            .iter()
            .filter_map(|(event, route)| Some((event.as_ref(), route.as_ref()?)))
    }
}

#[cfg(test)]
#[path = "sound_events/block_tests.rs"]
mod block_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn review_explicit_individual_silence_overrides_an_earlier_route() {
        for silent in [serde_json::json!(""), serde_json::json!({"sound":""})] {
            let mut base = super::SoundEventTables::from_json(
                &serde_json::json!({"individual_event_sounds":{"events":{"click":"base.click"}}}),
                &serde_json::json!({}),
            );
            let later = super::SoundEventTables::from_json(
                &serde_json::json!({"individual_event_sounds":{"events":{"click":silent}}}),
                &serde_json::json!({}),
            );
            base.merge(later);
            assert!(base.individual("click").is_none());
            assert_eq!(base.individual_lookup("click"), super::RouteLookup::Silent);
            assert_eq!(
                base.individual_lookup("missing"),
                super::RouteLookup::Absent
            );
        }
    }

    use super::*;
    use serde_json::json;

    fn tables() -> SoundEventTables {
        SoundEventTables::from_json(
            &json!({
                "block_sounds": {"stone": {"volume": 0.5, "pitch": [1.0, 2.0], "events": {
                    "break": {"sound": "dig.stone", "volume": 0.8},
                    "default": ""}}},
                "entity_sounds": {
                    "defaults": {"events": {"hurt": "game.hurt", "eat": {"sound": "random.eat"}}},
                    "entities": {"cow": {"pitch": [0.8, 1.2], "events": {"hurt": "mob.cow.hurt", "step": ""}}}
                },
                "individual_event_sounds": {"events": {"random.click": {"sound": "random.click"}}},
                "interactive_sounds": {"block_sounds": {"stone": {"events": {
                    "step": {"sound": "step.stone", "volume": 0.3}}}}}
            }),
            &json!({"minecraft:stone": "stone", "dirt": "gravel"}),
        )
    }

    #[test]
    fn block_event_ranges_replace_set_ranges_and_default_is_silent() {
        let route = tables().block("stone", "break").expect("break route");
        assert_eq!(&*route.sound, "dig.stone");
        assert_eq!(route.volume, FloatRange { min: 0.8, max: 0.8 });
        assert_eq!(route.pitch, FloatRange { min: 1.0, max: 2.0 });
        assert!(tables().block("stone", "place").is_none());
    }

    #[test]
    fn entity_override_beats_defaults_and_empty_string_is_silence() {
        let tables = tables();
        assert_eq!(
            &*tables.entity("minecraft:cow", "hurt", None).unwrap().sound,
            "mob.cow.hurt"
        );
        assert!(tables.entity("cow", "step", None).is_none());
        let eat = tables.entity("minecraft:cow", "eat", None).unwrap();
        assert_eq!(eat.pitch, FloatRange::ONE);
        assert_eq!(
            &*tables.entity("pig", "hurt", None).unwrap().sound,
            "game.hurt"
        );
    }

    #[test]
    fn explicit_entity_lookup_distinguishes_omitted_and_silent_events() {
        let tables = SoundEventTables::from_json(
            &json!({"entity_sounds": {
                "defaults": {"events": {"ambient": "shared.call"}},
                "entities": {"example:mob": {
                    "events": {"ambient": ""},
                    "variants": {"map": {"young": {"events": {"ambient": "own.call"}}}}
                }}
            }}),
            &json!({}),
        );
        assert_eq!(
            tables.explicit_entity_lookup("other", "ambient", None),
            RouteLookup::Absent
        );
        assert_eq!(
            &*tables.entity("other", "ambient", None).unwrap().sound,
            "shared.call"
        );
        assert_eq!(
            tables.explicit_entity_lookup("example:mob", "ambient", None),
            RouteLookup::Silent
        );
        assert!(tables.entity("example:mob", "ambient", None).is_none());
        let young = tables.explicit_entity_lookup("example:mob", "ambient", Some("young"));
        assert_eq!(&*young.route().unwrap().sound, "own.call");
    }

    /// The pinned pack gives the player no `eat`, so it plays the shared default's
    /// own ranges, not those ranges multiplied by the default and player set ranges.
    #[test]
    fn player_eat_uses_the_default_event_ranges_unscaled() {
        let tables = SoundEventTables::from_json(
            &json!({"entity_sounds": {
                "defaults": {"volume": 1.0, "pitch": [0.8, 1.2], "events": {
                    "eat": {"sound": "random.eat", "volume": [0.5, 1.1], "pitch": [0.8, 1.2]},
                    "hurt": "game.hurt"
                }},
                "entities": {"player": {"volume": 1.0, "pitch": [0.8, 1.2], "events": {
                    "attack.strong": "game.player.attack.strong"
                }}}
            }}),
            &json!({}),
        );
        let eat = tables.entity("minecraft:player", "eat", None).unwrap();
        assert_eq!(&*eat.sound, "random.eat");
        assert_eq!(eat.pitch, FloatRange { min: 0.8, max: 1.2 });
        assert_eq!(eat.volume, FloatRange { min: 0.5, max: 1.1 });
        let hurt = tables.entity("minecraft:player", "hurt", None).unwrap();
        assert_eq!(hurt.pitch, FloatRange { min: 0.8, max: 1.2 });
        let attack = tables
            .entity("minecraft:player", "attack.strong", None)
            .unwrap();
        assert_eq!(attack.pitch, FloatRange { min: 0.8, max: 1.2 });
        assert_eq!(attack.volume, FloatRange::ONE);
    }

    /// Two rolls give a triangular spread that peaks at the midpoint and stays in range.
    #[test]
    fn range_samples_are_triangular_within_the_bounds() {
        let range = FloatRange { min: 0.8, max: 1.2 };
        assert!((range.sample(0.5, 0.5) - 1.0).abs() < 1e-6);
        assert!((range.sample(0.9, 0.9) - 1.0).abs() < 1e-6);
        assert!((range.sample(1.0, 0.0) - 1.2).abs() < 1e-6);
        assert!((range.sample(0.0, 1.0) - 0.8).abs() < 1e-6);
        assert!((range.sample(0.75, 0.25) - 1.1).abs() < 1e-6);
        assert_eq!(FloatRange::ONE.sample(0.3, 0.9), 1.0);
    }

    #[test]
    fn material_and_interactive_lookup() {
        let tables = tables();
        assert_eq!(tables.material_of("minecraft:stone"), Some("stone"));
        let step = tables.interactive("player", "step", "stone").unwrap();
        assert_eq!(&*step.sound, "step.stone");
        assert!(tables.individual("random.click").is_some());
        let mut scaled = tables.clone();
        scaled.interactive_defaults.volume = FloatRange { min: 0.5, max: 0.5 };
        let quiet = scaled.interactive("player", "step", "stone").unwrap();
        assert!((quiet.volume.min - 0.15).abs() < 1e-6);
    }

    #[test]
    fn legacy_block_materials_resolve_canonical_names_and_unknowns_use_stone() {
        let tables = SoundEventTables::from_json(
            &json!({}),
            &json!({"grass": "grass", "dirt": "gravel", "chain": "metal"}),
        );
        assert_eq!(tables.material_of("minecraft:grass_block"), Some("grass"));
        assert_eq!(tables.material_of("grass_block"), Some("grass"));
        assert_eq!(tables.material_of("minecraft:grass"), Some("grass"));
        assert_eq!(tables.material_of("minecraft:dirt"), Some("gravel"));
        assert_eq!(tables.material_of("minecraft:iron_chain"), Some("metal"));
        assert_eq!(tables.material_of("example:grass_block"), Some("stone"));
        assert_eq!(tables.material_of("minecraft:unknown_block"), Some("stone"));
    }

    #[test]
    fn blocks_json_objects_and_sound_components_follow_the_requested_precedence() {
        let tables = SoundEventTables::from_json(
            &json!({}),
            &json!({
                "stone": {"sound": "stone"},
                "example:resource_block": {"sound": "wood"}
            }),
        );
        assert_eq!(tables.material_of("minecraft:stone"), Some("stone"));
        assert_eq!(tables.material_of("example:resource_block"), Some("wood"));
        assert_eq!(
            tables.material_of_with_component("example:resource_block", Some("metal")),
            "wood"
        );
        assert_eq!(
            tables.material_of_with_component("example:component_block", Some("metal")),
            "metal"
        );
        assert_eq!(
            tables.material_of_with_component("example:unknown_block", None),
            "stone"
        );
    }

    #[test]
    fn exact_material_and_server_overrides_win_over_legacy_aliases() {
        let mut tables = SoundEventTables::from_json(
            &json!({}),
            &json!({"grass": "grass", "grass_block": "modern_grass"}),
        );
        assert_eq!(
            tables.material_of("minecraft:grass_block"),
            Some("modern_grass")
        );
        tables.merge(SoundEventTables::from_json(
            &json!({}),
            &json!({"minecraft:grass_block": ""}),
        ));
        assert_eq!(tables.material_of("minecraft:grass_block"), Some(""));

        let legacy_only = SoundEventTables::from_json(&json!({}), &json!({"grass": "grass"}));
        let mut overridden = legacy_only;
        overridden.merge(SoundEventTables::from_json(
            &json!({}),
            &json!({"grass": "custom_grass"}),
        ));
        assert_eq!(
            overridden.material_of("minecraft:grass_block"),
            Some("custom_grass")
        );
    }

    #[test]
    fn merge_replaces_named_entries() {
        let mut base = tables();
        let later = SoundEventTables::from_json(
            &json!({"individual_event_sounds": {"events": {"random.click": "custom.click"}}}),
            &json!({}),
        );
        base.merge(later);
        assert_eq!(
            &*base.individual("random.click").unwrap().sound,
            "custom.click"
        );
        assert!(base.block("stone", "break").is_some());
    }
}
