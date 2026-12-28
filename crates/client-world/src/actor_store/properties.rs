use hashbrown::HashMap;
use std::sync::Arc;

use protocol::{ActorKind, ActorProperty, ActorPropertySyncEvent};
use world::{BlockEntityNbt, NbtCompound, NbtValue};

use super::{ActorSnapshot, ActorStore};
use actor_animation::{PropertyDefinition, PropertyKind};

/// A property default from a pack's behavior definition of an entity type.
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyDefault {
    pub name: Arc<str>,
    /// Enum value names; `None` for int, float, and bool properties.
    pub values: Option<Arc<[Arc<str>]>>,
    /// The stored number: the number itself, 0/1 for bool, the value index for enums.
    pub default: f32,
}

/// Property definitions of every entity type, in wire index order.
#[derive(Debug, Default)]
pub(crate) struct PropertyRegistry {
    by_type: HashMap<Arc<str>, Schema>,
}

/// Query definitions and the matching validation rules, absent for pack-only defaults.
#[derive(Debug)]
struct Schema {
    definitions: Arc<[PropertyDefinition]>,
    rules: Option<Box<[Rule]>>,
}

#[derive(Debug)]
enum Rule {
    Int(i32, i32),
    Float(f32, f32),
    Bool,
    Enum(usize),
}

impl Rule {
    /// Both update lists address the same definition array. Invalid values leave the old value intact.
    fn normalize(&self, property: &ActorProperty) -> Option<ActorProperty> {
        use ActorProperty::{Float, Int};
        match (self, property) {
            (Self::Int(min, max), &Int { index, value }) => Some(Int {
                index,
                value: value.clamp(*min, *max),
            }),
            (Self::Float(min, max), &Float { index, value }) => Some(Float {
                index,
                value: value.clamp(*min, *max),
            }),
            (Self::Bool, Int { value: 0 | 1, .. }) => Some(property.clone()),
            (Self::Enum(count), Int { value, .. }) if (*value as usize) < *count => {
                Some(property.clone())
            }
            _ => None,
        }
    }
}

impl PropertyRegistry {
    /// Resolves both player and ordinary actor identities through the same registry.
    fn schema(&self, kind: &ActorKind) -> Option<&Schema> {
        let name = match kind {
            ActorKind::Entity { identifier } => identifier.as_ref(),
            ActorKind::Player { .. } => assets::facts::entity::NativeEntityClass::Player
                .identifier()
                .expect("pinned player identity"),
        };
        self.by_type.get(name)
    }

    /// Definitions in the shared index space used by property queries.
    pub(crate) fn for_kind(&self, kind: &ActorKind) -> Option<Arc<[PropertyDefinition]>> {
        Some(Arc::clone(&self.schema(kind)?.definitions))
    }

    /// Applies a sparse update without discarding other indices. Unregistered actors retain
    /// their raw values until the server provides a schema.
    pub(super) fn apply_values(&self, actor: &mut ActorSnapshot, values: &[ActorProperty]) -> bool {
        if values.is_empty() {
            return false;
        }
        let Some(rules) = self
            .schema(&actor.kind)
            .and_then(|schema| schema.rules.as_deref())
        else {
            return actor.apply_properties(values);
        };
        let mut rejected = false;
        for value in values {
            let index = match value {
                ActorProperty::Int { index, .. } | ActorProperty::Float { index, .. } => *index,
            };
            if let Some(value) = rules
                .get(index as usize)
                .and_then(|rule| rule.normalize(value))
            {
                rejected |= actor.apply_properties(std::slice::from_ref(&value));
            }
        }
        rejected
    }

    /// Seeds one type's definitions from pack defaults, in the given order, unless the
    /// server has already synced that type.
    pub(crate) fn seed(&mut self, entity_type: Arc<str>, defaults: &[PropertyDefault]) {
        if self.by_type.contains_key(&entity_type) || defaults.is_empty() {
            return;
        }
        let definitions = defaults
            .iter()
            .map(|default| PropertyDefinition {
                name: Arc::clone(&default.name),
                kind: default
                    .values
                    .as_ref()
                    .map_or(PropertyKind::Number, |values| {
                        PropertyKind::Enum(Arc::clone(values))
                    }),
                default: default.default,
            })
            .collect::<Vec<_>>();
        self.by_type.insert(
            entity_type,
            Schema {
                definitions: definitions.into(),
                rules: None,
            },
        );
    }

    /// A malformed replacement must not corrupt an already usable index mapping.
    pub(crate) fn apply(&mut self, event: &ActorPropertySyncEvent) -> bool {
        let Some((entity_type, schema)) = parse(&event.data) else {
            return false;
        };
        self.by_type.insert(entity_type, schema);
        true
    }
}

/// Decode the complete list before publishing any of its wire indices.
fn parse(data: &[u8]) -> Option<(Arc<str>, Schema)> {
    let (nbt, _) = BlockEntityNbt::decode_prefix(data).ok()?;
    let root = nbt.parse()?;
    let entity_type = root.string("type")?;
    let entries = root.list("properties")?;
    let mut definitions = Vec::with_capacity(entries.len());
    let mut rules = Vec::with_capacity(entries.len());
    for entry in entries {
        let NbtValue::Compound(entry) = entry else {
            return None;
        };
        let (definition, rule) = parse_entry(entry)?;
        definitions.push(definition);
        rules.push(rule);
    }
    Some((
        Arc::from(entity_type),
        Schema {
            definitions: definitions.into(),
            rules: Some(rules.into_boxed_slice()),
        },
    ))
}

/// Network schemas normally carry bounds or enum labels. Accept explicit server defaults
/// as well, keeping the numeric representation used by property queries.
fn parse_entry(entry: &NbtCompound) -> Option<(PropertyDefinition, Rule)> {
    let name = Arc::from(entry.string("name")?);
    let (kind, default, rule) = match entry.get("type")? {
        NbtValue::Int(0) => {
            let (&NbtValue::Int(min), &NbtValue::Int(max)) = (entry.get("min")?, entry.get("max")?)
            else {
                return None;
            };
            if min > max {
                return None;
            }
            let default = entry
                .integer("default")
                .unwrap_or(i64::from(min))
                .clamp(i64::from(min), i64::from(max));
            (PropertyKind::Number, default as f32, Rule::Int(min, max))
        }
        NbtValue::Int(1) => {
            let (&NbtValue::Float(min), &NbtValue::Float(max)) =
                (entry.get("min")?, entry.get("max")?)
            else {
                return None;
            };
            if !min.is_finite() || !max.is_finite() || min > max {
                return None;
            }
            // The initial float passes through a signed integer, unlike subsequent updates.
            let default = entry
                .float("default")
                .filter(|v| v.is_finite())
                .map_or((min as i32) as f32, |v| v.clamp(min, max));
            (PropertyKind::Number, default, Rule::Float(min, max))
        }
        NbtValue::Int(2) => (
            PropertyKind::Number,
            f32::from(entry.boolean("default").unwrap_or(false)),
            Rule::Bool,
        ),
        NbtValue::Int(3) => {
            let values = entry
                .list("enum")?
                .iter()
                .map(|value| match value {
                    NbtValue::String(name) => Some(Arc::<str>::from(name.as_ref())),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            let default = match entry.string("default") {
                Some(name) => values.iter().position(|value| &**value == name),
                None => entry
                    .integer("default")
                    .and_then(|i| usize::try_from(i).ok()),
            }
            .filter(|&i| i < values.len())
            .unwrap_or(0);
            let rule = Rule::Enum(values.len());
            (PropertyKind::Enum(values.into()), default as f32, rule)
        }
        _ => return None,
    };
    Some((
        PropertyDefinition {
            name,
            kind,
            default,
        },
        rule,
    ))
}

impl ActorStore {
    pub(crate) fn seed_property_defaults(&mut self, types: &[(Arc<str>, Vec<PropertyDefault>)]) {
        for (entity_type, defaults) in types {
            self.facts
                .property_registry
                .seed(Arc::clone(entity_type), defaults);
        }
    }

    pub(crate) fn apply_property_sync(&mut self, event: &ActorPropertySyncEvent) -> bool {
        self.facts.property_registry.apply(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, text: &str) {
        out.push(text.len() as u8);
        out.extend_from_slice(text.as_bytes());
    }

    fn sync(entries: &[(&str, i32, &[&str])]) -> ActorPropertySyncEvent {
        let mut nbt = vec![10, 0, 8];
        string(&mut nbt, "type");
        string(&mut nbt, "minecraft:wolf");
        nbt.extend_from_slice(&[9]);
        string(&mut nbt, "properties");
        nbt.push(10);
        nbt.push((entries.len() as u8) << 1);
        for (name, kind, values) in entries {
            nbt.push(8);
            string(&mut nbt, "name");
            string(&mut nbt, name);
            nbt.push(3);
            string(&mut nbt, "type");
            nbt.push((*kind as u8) << 1);
            if !values.is_empty() {
                nbt.push(9);
                string(&mut nbt, "enum");
                nbt.push(8);
                nbt.push((values.len() as u8) << 1);
                for value in *values {
                    string(&mut nbt, value);
                }
            }
            nbt.push(0);
        }
        nbt.push(0);
        ActorPropertySyncEvent { data: nbt.into() }
    }

    /// Builds a player schema with mixed types in their shared index space.
    fn player_sync_with(defaults: &[NbtValue]) -> ActorPropertySyncEvent {
        use world::{NbtCompound, NbtValue::*};
        let mut root = NbtCompound::default();
        root.insert("type", String("minecraft:player".into()));
        let mut entries = Vec::new();
        for (name, kind, extra) in [
            ("test:count", 0, vec![("min", Int(-4)), ("max", Int(9))]),
            (
                "test:ratio",
                1,
                vec![("min", Float(-1.5)), ("max", Float(1.5))],
            ),
            ("test:active", 2, vec![]),
            (
                "test:state",
                3,
                vec![(
                    "enum",
                    List(vec![String("off".into()), String("on".into())]),
                )],
            ),
        ] {
            let mut entry = NbtCompound::default();
            entry.insert("name", String(name.into()));
            entry.insert("type", Int(kind));
            for (key, value) in extra {
                entry.insert(key, value);
            }
            if let Some(default) = defaults.get(entries.len()) {
                entry.insert("default", default.clone());
            }
            entries.push(Compound(entry));
        }
        root.insert("properties", List(entries));
        ActorPropertySyncEvent {
            data: root.encode_root().unwrap().into(),
        }
    }

    #[test]
    fn player_schema_supplies_defaults_and_validates_sparse_updates() {
        use protocol::{ActorEvent, ActorKind, ActorMetadataUpdateEvent, ActorProperty::*};
        let mut store = ActorStore::new(1, 0);
        assert!(store.apply_property_sync(&player_sync_with(&[])));
        let ActorEvent::Spawn(mut spawn) = super::super::tests::spawn(42, 42) else {
            unreachable!()
        };
        spawn.kind = ActorKind::Player {
            uuid: [1; 16],
            username: "test".into(),
        };
        let defs = store.facts.property_registry.for_kind(&spawn.kind).unwrap();
        assert_eq!(
            defs.iter().map(|d| d.default).collect::<Vec<_>>(),
            [-4.0, -1.0, 0.0, 0.0]
        );
        assert_eq!(&*defs[3].name, "test:state");
        spawn.properties = Arc::from([
            Int {
                index: 0,
                value: 12,
            },
            Float {
                index: 1,
                value: -2.0,
            },
            Int { index: 2, value: 1 },
            Int { index: 3, value: 1 },
        ]);
        store.apply(
            1,
            1,
            ActorEvent::PlayerSpawn {
                spawn,
                game_mode: protocol::GameModeUpdate::WorldDefault,
            },
        );
        let actor = store.get(42).unwrap();
        assert_eq!(actor.int_properties[&0], 9);
        assert_eq!(actor.float_properties[&1], -1.5);
        store.apply(
            1,
            2,
            ActorEvent::Metadata(ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 42,
                metadata: Arc::from([]),
                properties: Arc::from([
                    Int {
                        index: 0,
                        value: -10,
                    },
                    Int { index: 1, value: 1 },
                    Int {
                        index: 2,
                        value: -1,
                    },
                    Int { index: 3, value: 2 },
                    Float {
                        index: 4,
                        value: 1.0,
                    },
                ]),
                tick: 1,
            }),
        );
        let actor = store.get(42).unwrap();
        assert_eq!(actor.int_properties[&0], -4);
        assert_eq!(actor.float_properties[&1], -1.5);
        assert_eq!(actor.int_properties[&2], 1);
        assert_eq!(actor.int_properties[&3], 1);
        assert!(!actor.float_properties.contains_key(&4));
    }

    #[test]
    fn early_local_updates_survive_player_creation_and_a_repeated_schema() {
        use protocol::{ActorEvent, ActorMetadataUpdateEvent};
        use world::NbtValue::*;
        let mut store = ActorStore::new(1, 0);
        store.exclude_remote_state_for(7);
        let schema = player_sync_with(&[Int(6), Float(0.75), Byte(1), String("on".into())]);
        assert!(store.apply_property_sync(&schema));
        store.apply(
            1,
            1,
            ActorEvent::Metadata(ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 7,
                metadata: Arc::from([]),
                properties: Arc::from([ActorProperty::Int {
                    index: 0,
                    value: 12,
                }]),
                tick: 0,
            }),
        );
        assert!(store.apply_property_sync(&schema));
        store.sync_local_player(7, 70, &super::super::local_tests::local_feed(0.0, 0.0));
        let actor = store.get(7).unwrap();
        let defs = store.facts.property_registry.for_kind(&actor.kind).unwrap();
        assert_eq!(
            defs.iter().map(|d| d.default).collect::<Vec<_>>(),
            [6.0, 0.75, 1.0, 1.0]
        );
        assert_eq!(actor.int_properties[&0], 9);
        assert!(actor.float_properties.is_empty());
        store.begin_session(2, 0);
        assert!(store.facts.property_registry.by_type.is_empty());
    }

    #[test]
    fn malformed_replacement_preserves_the_previous_schema() {
        let mut registry = PropertyRegistry::default();
        assert!(registry.apply(&sync(&[("test:active", 2, &[])])));
        for kind in [0, 1, 3, 4] {
            assert!(!registry.apply(&sync(&[("test:bad", kind, &[])])));
        }
        assert_eq!(
            &*registry.by_type["minecraft:wolf"].definitions[0].name,
            "test:active"
        );
    }

    #[test]
    fn large_registries_keep_late_types_and_indices() {
        let mut registry = PropertyRegistry::default();
        let default = PropertyDefault {
            name: "test:active".into(),
            values: None,
            default: 0.0,
        };
        for i in 0..1024 {
            registry.seed(
                format!("test:mob_{i}").into(),
                std::slice::from_ref(&default),
            );
        }
        assert!(registry.apply(&player_sync_with(&[])));
        let mut root = NbtCompound::default();
        root.insert("type", NbtValue::String("test:mob_0".into()));
        let entries = (0..=256)
            .map(|i| {
                let mut entry = NbtCompound::default();
                entry.insert("name", NbtValue::String(format!("test:flag_{i}").into()));
                entry.insert("type", NbtValue::Int(2));
                NbtValue::Compound(entry)
            })
            .collect();
        root.insert("properties", NbtValue::List(entries));
        assert!(registry.apply(&ActorPropertySyncEvent {
            data: root.encode_root().unwrap().into()
        }));
        assert_eq!(
            &*registry.by_type["test:mob_0"].definitions[256].name,
            "test:flag_256"
        );
    }

    // Pack defaults seed an unsynced type and never replace a server sync.
    #[test]
    fn pack_defaults_seed_only_unsynced_types() {
        let mut registry = PropertyRegistry::default();
        let default = |name: &str, value: f32| PropertyDefault {
            name: name.into(),
            values: None,
            default: value,
        };
        registry.seed("pack:mob".into(), &[default("pack:level", 3.0)]);
        assert_eq!(registry.by_type["pack:mob"].definitions[0].default, 3.0);
        assert!(registry.apply(&sync(&[("minecraft:angry", 2, &[])])));
        registry.seed("minecraft:wolf".into(), &[default("x", 1.0)]);
        assert_eq!(
            &*registry.by_type["minecraft:wolf"].definitions[0].name,
            "minecraft:angry"
        );
    }

    #[test]
    fn registry_keeps_wire_order_and_enum_values() {
        let mut registry = PropertyRegistry::default();
        assert!(registry.apply(&sync(&[
            ("minecraft:angry", 2, &[]),
            ("minecraft:variant", 3, &["pale", "ashen"]),
        ])));
        let definitions = &registry.by_type["minecraft:wolf"].definitions;
        assert_eq!(definitions[0].name.as_ref(), "minecraft:angry");
        assert_eq!(definitions[0].kind, PropertyKind::Number);
        let PropertyKind::Enum(values) = &definitions[1].kind else {
            panic!("enum property");
        };
        assert_eq!(values[1].as_ref(), "ashen");
    }

    #[test]
    fn malformed_sync_is_dropped() {
        let mut registry = PropertyRegistry::default();
        assert!(!registry.apply(&ActorPropertySyncEvent {
            data: Arc::from([10u8, 0, 8].as_slice()),
        }));
    }
}
