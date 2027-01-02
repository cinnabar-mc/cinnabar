//! Client entity definitions of a stack, layered over vanilla's by identifier.

use std::cell::OnceCell;

use pack_entity_compiler::{EngineVersion, minimum_engine_version, target_engine_version};

use super::*;

const PLAYER: &str = assets::facts::VanillaEntity::Player.identifier();

/// Vanilla's own client entity definitions as they load under a stack: the carried ones, else
/// those of an installed pack.
pub(super) struct VanillaEntities<'a> {
    view: &'a LayeredPackView,
    carried: Option<&'a VanillaEntityRefs>,
    root: Option<&'a Path>,
    installed: OnceCell<BTreeMap<Box<str>, Vec<Value>>>,
    ceiling: OnceCell<Option<EngineVersion>>,
}

impl<'a> VanillaEntities<'a> {
    pub(super) fn new(
        view: &'a LayeredPackView,
        carried: Option<&'a VanillaEntityRefs>,
        root: Option<&'a Path>,
    ) -> Self {
        Self {
            view,
            carried: carried.filter(|refs| !refs.entities.is_empty()),
            root,
            installed: OnceCell::new(),
            ceiling: OnceCell::new(),
        }
    }

    /// The definition vanilla's versions of `identifier` load into under the stack's ceiling.
    pub(super) fn get(&self, identifier: &str) -> Option<Value> {
        let versions = match self.carried {
            Some(refs) => refs.entities.get(identifier)?,
            None => self.installed().get(identifier)?,
        };
        let (first, later) = versions.split_first()?;
        Some(later.iter().fold(first.clone(), |loaded, version| {
            layered(loaded.clone(), version.clone(), self.ceiling()).unwrap_or(loaded)
        }))
    }

    /// References the vanilla animations that no entity but vanilla's player names, such as zombie
    /// arms. A worn skin can ask for them, so a stack needs them once it compiles the player itself.
    pub(super) fn reference_skin_animations(&self, identifier: &str, references: &mut References) {
        let Some(refs) = self.carried.filter(|_| identifier == PLAYER) else {
            return;
        };
        let mut named = References::default();
        // The stack's player may drop names vanilla's own had, such as the upside-down head's.
        let others = refs.entities.iter().filter(|(name, _)| *name != PLAYER);
        for document in others.flat_map(|(_, versions)| versions) {
            named.read(document);
        }
        references.animations.extend(
            refs.animations
                .keys()
                .filter(|name| !named.animations.contains(*name))
                .cloned(),
        );
    }

    /// The newest minimum engine that loads over another definition, for vanilla's too: the
    /// highest pack's manifest minimum, else the game's version. Reading it makes every manifest
    /// a reload dependency, so only an entity with several definitions asks.
    fn ceiling(&self) -> Option<&EngineVersion> {
        self.ceiling
            .get_or_init(|| {
                let game = target_engine_version().ok()?;
                let declared = self
                    .view
                    .layers()
                    .next_back()
                    .and_then(|top| top.engine_version())
                    .map(EngineVersion::release);
                Some(declared.filter(|version| *version < game).unwrap_or(game))
            })
            .as_ref()
    }

    /// Whether any vanilla definition is known, so an absent one is not vanilla's.
    fn known(&self) -> bool {
        self.carried.is_some() || !self.installed().is_empty()
    }

    fn installed(&self) -> &BTreeMap<Box<str>, Vec<Value>> {
        self.installed.get_or_init(|| {
            self.root
                .and_then(|root| pack_entity_compiler::load_vanilla_entity_definitions(root).ok())
                .unwrap_or_default()
        })
    }
}

/// One entity file read from a layer.
struct LayerEntity {
    identifier: String,
    path: Box<str>,
    bytes: Vec<u8>,
    references: References,
}

/// Each identifier's definition after every layer loaded, lowest first, over vanilla's.
fn merged_entities(
    view: &LayeredPackView,
    vanilla: &VanillaEntities<'_>,
) -> BTreeMap<String, LayerEntity> {
    let mut owners = BTreeMap::<String, LayerEntity>::new();
    for layer in view.layers() {
        let paths = layer.files_under("entity/");
        for batch in bounded_batches(&paths, |path| json_size(path, layer.file_size(path))) {
            let entities = batch
                .par_iter()
                .copied()
                .map(|path| {
                    if !path.ends_with(".json") {
                        return None;
                    }
                    let document = parse_pack_json(&layer.read_shared(path).ok()??)?;
                    LayerEntity::new(path.into(), &document)
                })
                .collect::<Vec<_>>();
            #[cfg(test)]
            PEAK_ENTITY_PAYLOAD_BYTES.update(|peak| {
                peak.max(
                    entities
                        .iter()
                        .flatten()
                        .chain(owners.values())
                        .map(|entity| entity.bytes.len())
                        .sum::<usize>(),
                )
            });
            for entity in entities.into_iter().flatten() {
                let base = match owners.get(&entity.identifier) {
                    Some(owner) => parse_pack_json(&owner.bytes),
                    None => vanilla.get(&entity.identifier),
                };
                let entity = match base {
                    Some(base) => parse_pack_json(&entity.bytes)
                        .and_then(|upper| layered(base, upper, vanilla.ceiling()))
                        .and_then(|merged| LayerEntity::new(entity.path, &merged)),
                    None => Some(entity),
                };
                if let Some(entity) = entity {
                    owners.insert(entity.identifier.clone(), entity);
                }
            }
        }
    }
    owners
}

/// Every merged definition as a document, for fields the compiled rig does not carry.
pub(super) fn entity_documents(
    view: &LayeredPackView,
    vanilla: &VanillaEntities<'_>,
) -> Vec<Value> {
    merged_entities(view, vanilla)
        .into_values()
        .filter_map(|entity| parse_pack_json(&entity.bytes))
        .collect()
}

/// The merged definitions the entity compiler reads, one per file. When the stack adds
/// animations, vanilla's player joins it so a server-selected clip can reach players too.
pub(super) fn layered_entities(
    view: &LayeredPackView,
    vanilla: &VanillaEntities<'_>,
    pack_adds_animations: bool,
) -> CollectedEntities {
    let mut owners = merged_entities(view, vanilla);
    if pack_adds_animations
        && !owners.contains_key(PLAYER)
        && let Some(document) = vanilla.get(PLAYER)
    {
        let path = unused_entity_path(&owners, "entity/vanilla/player.entity.json");
        if let Some(entity) = LayerEntity::new(path, &document) {
            owners.insert(PLAYER.to_owned(), entity);
        }
    }
    if !vanilla.known() {
        // The compiled vanilla definition stays in use rather than one that cannot animate.
        owners.retain(|identifier, entity| {
            !identifier.starts_with("minecraft:")
                || parse_pack_json(&entity.bytes).is_some_and(|document| animates(&document))
        });
    }
    let mut seen = BTreeSet::new();
    let mut references = References::default();
    let files = owners
        .into_values()
        .filter_map(|entity| {
            if !seen.insert(entity.path.clone()) {
                return None;
            }
            vanilla.reference_skin_animations(&entity.identifier, &mut references);
            references.extend(entity.references);
            Some((entity.path, entity.bytes))
        })
        .collect();
    CollectedEntities { files, references }
}

impl LayerEntity {
    fn new(path: Box<str>, document: &Value) -> Option<Self> {
        let identifier = description(document)?["identifier"].as_str()?.to_owned();
        let mut references = References::default();
        references.read(document);
        Some(Self {
            identifier,
            path,
            bytes: serde_json::to_vec(document).ok()?,
            references,
        })
    }
}

/// `upper` loaded after `base`, or `None` when `base` stays. A vanilla client skips a definition
/// it cannot upgrade before comparing anything. It then skips one whose minimum engine is above
/// `ceiling`, replaces a loaded one above it, and otherwise skips a lower minimum, replaces for a
/// greater one and merges an equal one field by field. An absent minimum is the lowest one, so it
/// loses to any declared minimum and equals another absent one.
fn layered(mut base: Value, mut upper: Value, ceiling: Option<&EngineVersion>) -> Option<Value> {
    if !pack_entity_compiler::upgrade_legacy_entity(&mut upper) {
        return None;
    }
    if !pack_entity_compiler::upgrade_legacy_entity(&mut base) {
        return Some(upper);
    }
    let loaded = minimum_engine_version(&base);
    let minimum = minimum_engine_version(&upper);
    if minimum.as_ref() > ceiling {
        return None;
    }
    if loaded.as_ref() > ceiling {
        return Some(upper);
    }
    match minimum.cmp(&loaded) {
        std::cmp::Ordering::Less => None,
        std::cmp::Ordering::Greater => Some(upper),
        std::cmp::Ordering::Equal => {
            let overlay = upper["minecraft:client_entity"]["description"].take();
            overlay_description(&mut base["minecraft:client_entity"]["description"], overlay);
            Some(base)
        }
    }
}

/// A path no other collected entity already uses, so the synthesized file is not dropped as a
/// duplicate of an authored one.
fn unused_entity_path(owners: &BTreeMap<String, LayerEntity>, base: &str) -> Box<str> {
    if !owners.values().any(|entity| entity.path.as_ref() == base) {
        return base.into();
    }
    let (stem, extension) = base.rsplit_once('.').unwrap_or((base, ""));
    (1..)
        .map(|index| {
            if extension.is_empty() {
                format!("{stem}_{index}")
            } else {
                format!("{stem}_{index}.{extension}")
            }
        })
        .find(|path| !owners.values().any(|entity| entity.path.as_ref() == path))
        .unwrap_or_else(|| base.into())
        .into()
}

fn animates(document: &Value) -> bool {
    !description(document).is_none_or(|description| description["scripts"]["animate"].is_null())
        || pack_entity_compiler::has_entity_animation_roots(document)
}

fn description(document: &Value) -> Option<&Value> {
    document.pointer("/minecraft:client_entity/description")
}
