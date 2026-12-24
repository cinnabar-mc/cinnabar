//! Client entity definitions of a stack, layered over vanilla's by identifier.

use std::cell::OnceCell;

use pack_entity_compiler::{minimum_engine_version, target_engine_version};

use super::*;

/// Vanilla's own client entity definitions: the carried ones, else those of an installed pack.
pub(super) struct VanillaEntities<'a> {
    carried: Option<&'a VanillaEntityRefs>,
    root: Option<&'a Path>,
    installed: OnceCell<BTreeMap<Box<str>, Value>>,
}

impl<'a> VanillaEntities<'a> {
    pub(super) fn new(carried: Option<&'a VanillaEntityRefs>, root: Option<&'a Path>) -> Self {
        Self {
            carried: carried.filter(|refs| !refs.entities.is_empty()),
            root,
            installed: OnceCell::new(),
        }
    }

    pub(super) fn get(&self, identifier: &str) -> Option<&Value> {
        match self.carried {
            Some(refs) => refs.entities.get(identifier),
            None => self.installed().get(identifier),
        }
    }

    /// Whether any vanilla definition is known, so an absent one is not vanilla's.
    fn known(&self) -> bool {
        self.carried.is_some() || !self.installed().is_empty()
    }

    fn installed(&self) -> &BTreeMap<Box<str>, Value> {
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
pub(super) fn layered_entities(
    view: &LayeredPackView,
    vanilla: &VanillaEntities<'_>,
) -> CollectedEntities {
    let engine = target_engine_version().ok();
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
                    let document = parse_pack_json(&layer.read_file(path).ok()??)?;
                    if minimum_engine_version(&document) > engine {
                        return None;
                    }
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
                    None => vanilla.get(&entity.identifier).cloned(),
                };
                let entity = match base {
                    Some(base) => parse_pack_json(&entity.bytes)
                        .and_then(|upper| layered(base, upper))
                        .and_then(|merged| LayerEntity::new(entity.path, &merged)),
                    None => Some(entity),
                };
                if let Some(entity) = entity {
                    owners.insert(entity.identifier.clone(), entity);
                }
            }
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

/// `upper` loaded after `base`, or `None` when `base` stays: a vanilla client skips a definition
/// with a lower minimum engine than the loaded one, replaces it for a greater minimum, and
/// otherwise merges the two field by field. An absent minimum is the lowest one, so it loses to
/// any declared minimum and equals another absent one.
fn layered(mut base: Value, mut upper: Value) -> Option<Value> {
    match minimum_engine_version(&upper).cmp(&minimum_engine_version(&base)) {
        std::cmp::Ordering::Less => None,
        std::cmp::Ordering::Greater => Some(upper),
        std::cmp::Ordering::Equal => {
            if !pack_entity_compiler::upgrade_legacy_entity(&mut upper)
                || !pack_entity_compiler::upgrade_legacy_entity(&mut base)
            {
                return Some(upper);
            }
            let overlay = upper["minecraft:client_entity"]["description"].take();
            overlay_json(&mut base["minecraft:client_entity"]["description"], overlay);
            Some(base)
        }
    }
}

fn animates(document: &Value) -> bool {
    !description(document).is_none_or(|description| description["scripts"]["animate"].is_null())
        || pack_entity_compiler::has_entity_animation_roots(document)
}

fn description(document: &Value) -> Option<&Value> {
    document.pointer("/minecraft:client_entity/description")
}
