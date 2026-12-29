//! Named-factory feeds: the controls a screen controller creates through a
//! factory by name (chat lines, titles, the action bar), each resolved with its
//! property-bag `$vars` in the factory's scope, and the scope grids and
//! collection factories create their controls in.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use super::bag::Bag;
use super::data::SharedCollection;
use super::spec::{Binding, Kind};
use super::{Binder, Node, Scope, Src, with_index};
use crate::predicate::Scalar;
use crate::tree::{ControlRef, Factory, ResolvedControl};

/// One control a screen controller asked a named factory to create: the
/// `control_ids` entry, the instance name, the `$vars` it resolves with, the `#`
/// values of its property bag, and when it was created (seconds, the caller's
/// animation clock).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FactoryItem {
    pub control_id: String,
    pub name: Option<String>,
    pub vars: BTreeMap<String, Value>,
    pub values: BTreeMap<String, Scalar>,
    /// Literal text for labels bound to `#text`. Expressions and edit boxes keep the bag value.
    pub display_text: Option<Arc<str>>,
    pub born: f64,
    /// The collection cursor the created control's bindings read (a chat line
    /// reads its text from `chat_text_grid` at its own index).
    pub cursor: Option<(String, usize)>,
    /// A caller clock holding the creation time instead of `born`, so the
    /// control can restart its fade without the screen re-binding.
    pub clock: Option<String>,
    /// Distinguishes a replacement control from an update to its property bag.
    pub instance_id: Option<u64>,
}

impl FactoryItem {
    pub fn new(control_id: impl Into<String>, born: f64) -> Self {
        Self {
            control_id: control_id.into(),
            born,
            ..Self::default()
        }
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Keep this creation's bindings until the caller supplies another identity.
    pub fn identified(mut self, instance_id: u64) -> Self {
        self.instance_id = Some(instance_id);
        self
    }

    /// Set a `$var` (keyed without the `$`).
    pub fn var(mut self, name: impl Into<String>, value: Value) -> Self {
        self.vars.insert(name.into(), value);
        self
    }

    /// Read the creation time from the caller clock `name` at paint time.
    pub fn clocked(mut self, name: impl Into<String>) -> Self {
        self.clock = Some(name.into());
        self
    }

    /// Point the created control's collection bindings at `collection[index]`.
    pub fn at(mut self, collection: impl Into<String>, index: usize) -> Self {
        self.cursor = Some((collection.into(), index));
        self
    }

    /// Overrides a label's text before measurement without writing to bindings.
    pub fn display_text(mut self, text: Option<Arc<str>>) -> Self {
        self.display_text = text;
        self
    }

    /// Set a `#` property-bag value (keyed with the `#`).
    pub fn value(mut self, name: impl Into<String>, value: Scalar) -> Self {
        self.values.insert(name.into(), value);
        self
    }
}

/// Only direct labels presenting the factory value qualify. Packs can compute their own captions.
pub(super) fn label_text(node: &Node) -> Option<&Arc<str>> {
    let text = node.scope.display_text.as_ref()?;
    let original = node.scope.values.get("#text")?;
    (node.src.get().control_type.as_deref() == Some("label")
        && node.src.prop("text").and_then(Value::as_str) == Some("#text")
        && node.own.get("#text") == Some(original))
    .then_some(text)
}

/// Apply the literal after binding without overwriting a component's own text.
pub(super) fn display_label(node: &Node, properties: &mut BTreeMap<String, Value>) {
    if let Some(text) = label_text(node)
        && properties.get("text") == properties.get("#text")
    {
        properties.insert("text".into(), Value::from(text.as_ref()));
        properties.insert("localize".into(), Value::Bool(false));
    }
}

/// The scope and tree a factory creates its items from.
type Creation = (Scope, Arc<ResolvedControl>);

/// What one expansion found for each control it creates from; `None` cannot be created.
type Creations<'c> = BTreeMap<&'c ControlRef, Option<Creation>>;

impl<'a> Binder<'a> {
    /// The items a screen fed to this control's named factory.
    pub(super) fn feed(
        &self,
        control: &ResolvedControl,
    ) -> Option<&'a SharedCollection<FactoryItem>> {
        let name = control.factory.as_ref()?.name.as_deref()?;
        self.data.factories.get(name)
    }

    /// One control per fed item, oldest first: a `control_name` template as
    /// declared, else the item's `control_ids` entry with its own and the
    /// captured variables; an id the factory lacks creates nothing.
    #[inline(never)]
    pub(super) fn expand_feed(
        &mut self,
        control: &ResolvedControl,
        items: &SharedCollection<FactoryItem>,
        scope: &Scope,
    ) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut siblings = crate::layout::SiblingKeys::default();
        for item in (0..items.len()).filter_map(|index| items.get(index)) {
            if !self.can_create() {
                break;
            }
            nodes.extend(self.create_fed(control, item, scope, &mut siblings));
        }
        nodes
    }

    /// A step slider's marks, in runs sharing a control id. A mark that cannot be created
    /// ends its run, so a huge step count never retries it.
    #[inline(never)]
    pub(super) fn expand_step_marks(
        &mut self,
        control: &ResolvedControl,
        runs: impl IntoIterator<Item = impl Iterator<Item = FactoryItem>>,
        scope: &Scope,
    ) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut siblings = crate::layout::SiblingKeys::default();
        for run in runs {
            for item in run {
                if !self.can_create() {
                    return nodes;
                }
                let Some(node) = self.create_fed(control, &item, scope, &mut siblings) else {
                    break;
                };
                nodes.push(node);
            }
        }
        nodes
    }

    /// The control `item` creates; `None` when its id is unlisted, unresolved or recursive.
    fn create_fed(
        &mut self,
        control: &ResolvedControl,
        item: &FactoryItem,
        scope: &Scope,
        siblings: &mut crate::layout::SiblingKeys,
    ) -> Option<Node> {
        let factory = control.factory.as_ref()?;
        let (reference, vars) = match &factory.control_name {
            Some(template) => (template, BTreeMap::new()),
            None => (
                factory.control_ids.get(&item.control_id)?,
                factory.creation_vars(&item.vars),
            ),
        };
        let inner = self.expansion_scope(scope, reference)?;
        let resolved = self.resolve_scoped(reference, control, &vars)?;
        let name = item
            .name
            .clone()
            .or_else(|| factory.instance_names.get(&item.control_id).cloned());
        let instance = Src::root(resolved).patched(|patch| {
            patch.name.clone_from(&name);
            patch
                .properties
                .insert(crate::anim::BORN_KEY.to_owned(), Value::from(item.born));
            if let Some(clock) = &item.clock {
                patch.properties.insert(
                    crate::anim::CLOCK_KEY.to_owned(),
                    Value::from(clock.clone()),
                );
            }
        });
        // The item's property bag is readable throughout the created subtree.
        let mut item_scope = inner;
        item_scope.display_text.clone_from(&item.display_text);
        item_scope.capture_factory_text(item, factory);
        item_scope.incarnation = Some(super::state::key_hash(
            item_scope.incarnation.unwrap_or(super::state::KEY_ROOT),
            &item
                .instance_id
                .unwrap_or(item.born.to_bits())
                .to_le_bytes(),
        ));
        if let Some((collection, index)) = &item.cursor {
            std::sync::Arc::make_mut(&mut item_scope.cursor)
                .indices
                .insert(collection.clone(), *index as i64);
        }
        let mut values = (*item_scope.values).clone();
        values.extend(
            item.values
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        item_scope.values = std::sync::Arc::new(values);
        let repeat = siblings.repeat(
            instance.name(),
            instance.prop("collection_index").and_then(Value::as_u64),
        );
        Some(self.build(instance, &item_scope, repeat))
    }

    /// One control per collection item: a bound `#collection_length` decides
    /// the count, else the screen's collection, else the literal length.
    #[inline(never)]
    pub(super) fn expand_factory(
        &mut self,
        control: &ResolvedControl,
        node: &Node,
        scope: &Scope,
    ) -> Vec<Node> {
        let Some(factory) = &control.factory else {
            return Vec::new();
        };
        let collection = collection_name(control);
        let key = collection.map(|collection| self.collection_key(collection, scope));
        let data = self.data;
        let supplied = key.as_ref().and_then(|key| data.collections.get(key));
        let roles = match (&node.native.collection_length, supplied) {
            // A bound count takes each instance's role from its supplied item.
            (Some(length), _) => Roles::bound(length, supplied),
            (None, Some(items)) => Roles::supplied(Some(items)),
            (None, None) => Roles::unsupplied(factory, &node.own),
        };
        let mut made = Creations::new();
        // Items past the listed ones share one control: when it cannot be created, a huge
        // count must not retry it for each of them.
        let listed = roles.listed();
        let count = if roles.count > listed
            && self
                .item_control(control, factory, None, scope, &mut made)
                .is_none()
        {
            listed
        } else {
            roles.count
        };
        // A capped factory starts at its oldest surviving item. Only items that can be
        // created count toward the cap.
        let mut start = 0;
        if let Some(cap) = factory.max_children_size {
            let mut surviving = 0;
            start = count;
            while start > 0 && surviving < cap && self.can_create_after(surviving) {
                start -= 1;
                let role = roles.get(start);
                let found = self.item_control(control, factory, role, scope, &mut made);
                surviving += usize::from(found.is_some());
            }
        }
        // Not reserved: a list whose items all fail would keep the space.
        let mut nodes = Vec::new();
        // Bind in creation order; placement still owns front/back insertion and literal children.
        for index in start..count {
            if !self.can_create() {
                break;
            }
            let role = roles.get(index);
            let Some((inner, resolved)) =
                self.item_control(control, factory, role, scope, &mut made)
            else {
                continue;
            };
            let child_scope = match (collection, &key) {
                (Some(collection), Some(key)) => inner.enter(collection, key.clone(), index),
                _ => inner.clone(),
            };
            let instance = Src::root(Arc::clone(resolved)).patched(|patch| {
                patch.name = role.and_then(|role| factory.instance_names.get(role).cloned());
            });
            nodes.push(self.build(with_index(instance, index), &child_scope, 0));
        }
        nodes
    }

    /// What `factory` creates an item of `role` from, looked up once per control in `made`;
    /// `None` when the role has no control, or its control is unresolved or recursive.
    fn item_control<'c, 'm>(
        &mut self,
        control: &ResolvedControl,
        factory: &'c Factory,
        role: Option<&str>,
        scope: &Scope,
        made: &'m mut Creations<'c>,
    ) -> Option<&'m Creation> {
        let Some(reference) = select_control(factory, role) else {
            self.note(format!(
                "{}: factory has no control for role {role:?}",
                control.name
            ));
            return None;
        };
        made.entry(reference)
            .or_insert_with(|| {
                let vars = match factory.control_name {
                    Some(_) => BTreeMap::new(),
                    None => factory.creation_vars(&BTreeMap::new()),
                };
                let inner = self.expansion_scope(scope, reference)?;
                let Some(resolved) = self.resolve_scoped(reference, control, &vars) else {
                    self.note(format!(
                        "{}: factory control {reference} unresolved",
                        control.name
                    ));
                    return None;
                };
                Some((inner, resolved))
            })
            .as_ref()
    }

    /// Resolve `reference` in `scope`'s factory scope plus `extra` vars.
    pub(super) fn resolve_scoped(
        &mut self,
        reference: &ControlRef,
        scope: &ResolvedControl,
        extra: &BTreeMap<String, Value>,
    ) -> Option<Arc<ResolvedControl>> {
        let scope_key = scope
            .properties
            .get(crate::resolve::FACTORY_SCOPE_KEY)
            .and_then(Value::as_str)
            .unwrap_or("");
        if scope_key.is_empty() && extra.is_empty() {
            return self.resolve(reference);
        }
        let key = format!(
            "{scope_key}|{}",
            serde_json::to_string(extra).unwrap_or_default()
        );
        let cache_key = (reference.clone(), key);
        if let Some(resolved) = self.resolved_with.get(&cache_key) {
            return resolved.clone();
        }
        let vars = || {
            let mut vars = factory_scope(scope);
            vars.extend(extra, scope.factory.as_ref());
            vars
        };
        let resolved = self.lib.resolve_shared(reference, &cache_key.1, &vars);
        self.resolved_with.insert(cache_key, resolved.clone());
        resolved
    }
}

/// The `$vars` a factory or grid's created controls resolve with.
pub(crate) fn factory_scope(control: &ResolvedControl) -> crate::FactoryVars {
    let values = match control.properties.get(crate::resolve::FACTORY_SCOPE) {
        Some(Value::Object(vars)) => vars
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
        _ => BTreeMap::new(),
    };
    let channels = control
        .properties
        .get(crate::resolve::FACTORY_CHANNELS)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    crate::FactoryVars { values, channels }
}

/// A collection factory's instance count and the role each takes. Counts come from packs
/// and servers, so they are never materialized; the node budget bounds what is created.
struct Roles<'a> {
    /// Control ids an array `#collection_length` lists.
    ids: &'a [Value],
    /// Supplied items, whose roles fill in where `ids` has none.
    items: Option<&'a SharedCollection>,
    count: usize,
}

impl<'a> Roles<'a> {
    /// One instance per supplied item.
    fn supplied(items: Option<&'a SharedCollection>) -> Self {
        Self {
            ids: &[],
            items,
            count: items.map_or(0, SharedCollection::len),
        }
    }

    /// One instance per listed control id.
    fn ids(ids: &'a [Value], items: Option<&'a SharedCollection>) -> Self {
        Self {
            ids,
            items,
            count: ids.len(),
        }
    }

    /// Roles for a bound `#collection_length`: one per control id, or that many instances.
    fn bound(length: &'a Value, items: Option<&'a SharedCollection>) -> Self {
        match length {
            Value::Array(ids) => Self::ids(ids, items),
            other => Self {
                ids: &[],
                items,
                count: usize::try_from(other.as_i64().unwrap_or(0).max(0)).unwrap_or(usize::MAX),
            },
        }
    }

    /// Roles for a collection the screen does not supply, from a literal
    /// `#collection_length`: an array of control ids makes one instance per id; a
    /// number makes that many only for a `control_name` template.
    fn unsupplied(factory: &Factory, own: &'a Bag) -> Self {
        match own.get("#collection_length") {
            Some(Scalar::Json(Value::Array(ids))) => Self::ids(ids, None),
            Some(length) if factory.control_name.is_some() => Self {
                ids: &[],
                items: None,
                count: length.as_number().unwrap_or(0.0).max(0.0) as usize,
            },
            _ => Self::supplied(None),
        }
    }

    /// Instances whose role can differ; every later one has none.
    fn listed(&self) -> usize {
        self.ids
            .len()
            .max(self.items.map_or(0, SharedCollection::len))
            .min(self.count)
    }

    fn get(&self, index: usize) -> Option<&'a str> {
        let item = self.items.and_then(|items| items.get(index));
        self.ids
            .get(index)
            .and_then(Value::as_str)
            .or_else(|| item?.role.as_deref())
    }
}

/// A control's `collection_name`; an empty one declares no collection.
pub(super) fn collection_name(control: &ResolvedControl) -> Option<&str> {
    let name = control.properties.get("collection_name")?.as_str()?;
    (!name.is_empty()).then_some(name)
}

/// Classifies a resolved control before its bound nodes exist.
pub(crate) fn has_collection_factory(control: &ResolvedControl) -> bool {
    let bindings = super::spec::parse(control, &mut Vec::new());
    is_collection_factory(control, &bindings)
}

pub(super) fn is_collection_factory(control: &ResolvedControl, bindings: &[Binding]) -> bool {
    control.factory.is_some()
        && (collection_name(control).is_some()
            || control.control_type.as_deref() == Some("collection_panel")
            || control
                .properties
                .get("property_bag")
                .and_then(|bag| bag.get("#collection_length"))
                .is_some()
            || bindings
                .iter()
                .any(|binding| binding.writes("#collection_length")))
}

/// A collection factory whose roles must wait for a view's property-bag write.
pub(super) fn factory_awaits_views(control: &ResolvedControl, bindings: &[Binding]) -> bool {
    is_collection_factory(control, bindings)
        && bindings.iter().any(|binding| {
            matches!(&binding.kind, Kind::View { target, .. } if target == "#collection_length")
        })
}

/// The control a collection item creates: the template, else its role's entry
/// (an item without a role takes the first); a role the factory lacks creates nothing.
fn select_control<'a>(factory: &'a Factory, role: Option<&str>) -> Option<&'a ControlRef> {
    if let Some(template) = &factory.control_name {
        return Some(template);
    }
    match role {
        Some(role) => factory.control_ids.get(role),
        None => factory.control_ids.values().next(),
    }
}
