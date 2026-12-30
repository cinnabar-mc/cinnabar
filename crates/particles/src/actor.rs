//! Authored controller-state particle aliases, resolved against each client entity.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod clips;
pub use clips::ClipEffect;
mod initialization;
pub use initialization::ActorInitialization;

use serde_json::Value;

mod lifecycle;
pub use lifecycle::{ActorEffectKey, ActorEffectTracker};

#[derive(Clone, Debug)]
struct EffectReference {
    alias: Box<str>,
    bound: bool,
    locator: Option<Box<str>>,
    initialization: Option<Arc<ActorInitialization>>,
}

/// The effects a client entity names for its controllers and animations.
#[derive(Default)]
struct EntityAliases {
    particles: BTreeMap<Box<str>, Box<str>>,
    sounds: BTreeMap<Box<str>, Box<str>>,
}

/// Particle bindings accompany the optional pack effect catalog without changing its carrier.
#[derive(Default)]
pub struct ActorEffectBindings {
    revision: u64,
    entities: BTreeMap<Box<str>, EntityAliases>,
    controllers: BTreeMap<Box<str>, BTreeMap<Box<str>, Vec<EffectReference>>>,
    /// Empty overrides still occupy a catalog slot, but never participate in frame lookups.
    empty_controllers: BTreeSet<Box<str>>,
    animations: BTreeMap<Box<str>, Vec<clips::ScheduledEffect>>,
    /// Authored fragments whose locator or initialization expression is not supported.
    pub unsupported: u64,
}

impl ActorEffectBindings {
    /// Marks controller bindings dirty even when a replacement has the same number of aliases.
    pub(crate) fn invalidate(&mut self) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.revision = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Identifies the alias and controller definitions paired with an actor state.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Replaces the winning client entity's aliases, including an explicitly empty set.
    pub fn insert_entity(&mut self, root: &Value) {
        if let Some((entity, aliases)) = self.entity(root) {
            *entity = aliases;
        }
    }

    /// Adds a client entity's aliases to those already named for it.
    pub fn extend_entity(&mut self, root: &Value) {
        if let Some((entity, aliases)) = self.entity(root) {
            entity.particles.extend(aliases.particles);
            entity.sounds.extend(aliases.sounds);
        }
    }

    /// The retained aliases of a client entity document beside the ones it names.
    fn entity(&mut self, root: &Value) -> Option<(&mut EntityAliases, EntityAliases)> {
        self.invalidate();
        let description = &root["minecraft:client_entity"]["description"];
        let identifier = name(&description["identifier"])?;
        if self.entities.len() >= assets::MAX_ENTITY_ASSET_SYMBOLS
            && !self.entities.contains_key(identifier)
        {
            self.unsupported += 1;
            return None;
        }
        let aliases = |key: &str| {
            description[key]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(alias, value)| Some((name_str(alias)?.into(), name(value)?.into())))
                .take(assets::MAX_ENTITY_DEPENDENCIES)
                .collect()
        };
        let aliases = EntityAliases {
            particles: aliases("particle_effects"),
            sounds: aliases("sound_effects"),
        };
        Some((self.entities.entry(identifier.into()).or_default(), aliases))
    }

    /// Replaces each controller definition's state effects in pack priority order.
    pub fn insert_controllers(&mut self, root: &Value) {
        self.invalidate();
        for (identifier, controller) in root["animation_controllers"]
            .as_object()
            .into_iter()
            .flatten()
        {
            let Some(identifier) = name_str(identifier) else {
                continue;
            };
            if self.controllers.len() + self.empty_controllers.len()
                >= assets::MAX_ENTITY_CONTROLLERS
                && !self.controllers.contains_key(identifier)
                && !self.empty_controllers.contains(identifier)
            {
                self.unsupported += 1;
                continue;
            }
            let mut states = BTreeMap::new();
            for (state, definition) in controller["states"]
                .as_object()
                .into_iter()
                .flatten()
                .take(assets::MAX_ENTITY_CONTROLLER_STATES)
            {
                let Some(state) = name_str(state) else {
                    continue;
                };
                let mut effects = Vec::new();
                for effect in definition["particle_effects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(assets::MAX_ENTITY_DEPENDENCIES)
                {
                    match EffectReference::parse(effect) {
                        Some(reference) => effects.push(reference),
                        None => self.unsupported += 1,
                    }
                }
                if !effects.is_empty() {
                    states.insert(state.into(), effects);
                }
            }
            if states.is_empty() {
                self.controllers.remove(identifier);
                self.empty_controllers.insert(identifier.into());
            } else {
                self.empty_controllers.remove(identifier);
                self.controllers.insert(identifier.into(), states);
            }
        }
    }

    /// Whether walking the active rigs could find any controller particle placements.
    #[must_use]
    pub fn has_controller_effects(&self) -> bool {
        !self.controllers.is_empty() && !self.entities.is_empty()
    }
}

impl EffectReference {
    /// Reads one authored particle reference; `None` when any part of it is unsupported.
    fn parse(effect: &Value) -> Option<Self> {
        Some(Self {
            alias: name(&effect["effect"])?.into(),
            locator: locator(&effect["locator"])?,
            initialization: match &effect["pre_effect_script"] {
                Value::Null => None,
                Value::String(text) if text.is_empty() => None,
                Value::String(text) => Some(Arc::new(ActorInitialization::compile(text)?)),
                _ => return None,
            },
            bound: effect["bind_to_actor"].as_bool().unwrap_or(true),
        })
    }

    /// Resolves the alias against the entity that plays the effect.
    fn resolve<'a>(&'a self, aliases: &'a EntityAliases) -> Option<ActorEffect<'a>> {
        Some(ActorEffect {
            identifier: aliases.particles.get(&self.alias)?,
            bound: self.bound,
            locator: self.locator.as_deref(),
            initialization: self.initialization.as_ref(),
        })
    }
}

/// Reads an optional locator name; the outer `None` marks an unsupported value.
#[allow(clippy::option_option)]
fn locator(value: &Value) -> Option<Option<Box<str>>> {
    match value {
        Value::Null => Some(None),
        Value::String(text) if text.is_empty() => Some(None),
        value => name(value).map(|name| Some(name.into())),
    }
}

/// Reads a bounded identifier from an authored JSON string.
fn name(value: &Value) -> Option<&str> {
    name_str(value.as_str()?)
}

/// Admits a nonempty identifier within the entity symbol bound.
fn name_str(value: &str) -> Option<&str> {
    (!value.is_empty() && value.len() <= assets::MAX_ENTITY_IDENTIFIER_BYTES).then_some(value)
}

/// A resolved controller occurrence; the host supplies sampled placement and actor queries.
pub struct ActorEffect<'a> {
    pub identifier: &'a str,
    pub bound: bool,
    pub locator: Option<&'a str>,
    pub initialization: Option<&'a Arc<ActorInitialization>>,
}

impl ActorEffectBindings {
    /// Resolves typed placement and initialization references in authored occurrence order.
    pub fn effects_for<'a>(
        &'a self,
        entity: &str,
        controller: &str,
        state: &str,
    ) -> impl Iterator<Item = ActorEffect<'a>> + 'a {
        let effects = self
            .controllers
            .get(controller)
            .and_then(|states| states.get(state));
        // Most active controller states have no particles to resolve.
        let aliases = effects.and_then(|_| self.entities.get(entity));
        effects
            .into_iter()
            .flatten()
            .filter_map(move |effect| effect.resolve(aliases?))
    }
}

use render_model::ActorEmitterTransform;

/// A controller attachment belongs to this exact actor lifetime and authored locator.
#[derive(Clone, Debug)]
pub struct ActorAttachment {
    pub runtime_id: u64,
    pub spawn_revision: u64,
    pub locator: Option<Box<str>>,
    pub queries: Box<[crate::molang::ActorQuery]>,
    pub entered_tick: u64,
    /// Additional world offset for bound child emitter events; each placement is moved by it.
    pub world_offset: [f32; 3],
}

impl ActorAttachment {
    /// Adds the queries an effect's own scripts read to those its host already answers.
    pub(crate) fn require(&mut self, queries: &std::collections::BTreeSet<crate::ActorQuery>) {
        let known: std::collections::BTreeSet<_> = self.queries.iter().collect();
        let missing: Vec<_> = queries
            .iter()
            .filter(|query| !known.contains(query))
            .cloned()
            .collect();
        if !missing.is_empty() {
            self.queries = self.queries.iter().cloned().chain(missing).collect();
        }
    }
}

#[cfg(test)]
mod coverage;

/// Separates temporary placement failure from the end of an attached actor's lifetime.
pub enum ActorAttachmentUpdate {
    /// Retains the previous placement and keeps the emitter alive.
    Pending,
    /// Ends emission because the actor is missing or replaced.
    Removed,
    /// Refreshes placement and numeric queries for the same actor lifetime.
    Placed {
        transform: ActorEmitterTransform,
        /// What 32-bit rounding took from `transform.position`, for drawing only.
        position_remainder: [f32; 3],
        queries: crate::Queries,
    },
}
