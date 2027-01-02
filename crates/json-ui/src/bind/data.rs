//! The screen data source a form binds against: globals, collections and
//! named-factory feeds a screen controller supplies.

use std::{collections::BTreeMap, sync::Arc};

use super::FactoryItem;
use crate::predicate::Scalar;

/// One entry of a bound collection: the factory role that selects which control to
/// instantiate for this index, plus the `#name` values readable at it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CollectionItem {
    /// The `factory.control_ids` key for this index (e.g. `"button"`, `"toggle"`).
    /// `None` falls back to a single-target `control_name` or the sole control id.
    pub role: Option<String>,
    /// `#name` → value at this index, keyed with the leading `#`.
    pub values: BTreeMap<String, Scalar>,
    /// Collection answers that read a live global instead of copying its current value.
    pub(super) global_bindings: BTreeMap<String, String>,
    /// Controller callbacks selected by this enclosing collection instance.
    pub(super) controller_values: BTreeMap<String, Scalar>,
}

impl CollectionItem {
    /// Supplies a global controller answer for controls inside this collection item.
    pub fn with_controller_value(mut self, name: impl Into<String>, value: Scalar) -> Self {
        self.controller_values.insert(name.into(), value);
        self
    }

    pub fn new(role: impl Into<String>) -> Self {
        Self {
            role: Some(role.into()),
            values: BTreeMap::new(),
            global_bindings: BTreeMap::new(),
            controller_values: BTreeMap::new(),
        }
    }

    pub fn with(mut self, name: impl Into<String>, value: Scalar) -> Self {
        self.values.insert(name.into(), value);
        self
    }

    /// Reads `global` whenever this item's `name` is bound, retaining the immutable item bag.
    pub fn with_global_binding(
        mut self,
        name: impl Into<String>,
        global: impl Into<String>,
    ) -> Self {
        self.global_bindings.insert(name.into(), global.into());
        self
    }
}

/// An immutable collection whose unchanged publications compare in constant time.
#[derive(Clone, Debug)]
pub(crate) enum SharedCollection<T = CollectionItem> {
    Whole(Arc<[T]>),
    Rows(Arc<[Arc<T>]>),
}

impl<T: PartialEq> SharedCollection<T> {
    pub(crate) fn row(&self, index: usize) -> Option<&Arc<T>> {
        match self {
            Self::Rows(rows) => rows.get(index),
            Self::Whole(_) => None,
        }
    }

    /// Whether both publications share the entire backing array.
    pub(crate) fn shares(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Whole(a), Self::Whole(b)) => Arc::ptr_eq(a, b),
            (Self::Rows(a), Self::Rows(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Reused rows can skip the property map comparison even after a neighbour changes.
    pub(super) fn same_item(left: Option<&T>, right: Option<&T>) -> bool {
        left.zip(right).is_some_and(|(a, b)| std::ptr::eq(a, b)) || left == right
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Whole(items) => items.len(),
            Self::Rows(items) => items.len(),
        }
    }

    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        match self {
            Self::Whole(items) => items.get(index),
            Self::Rows(items) => items.get(index).map(AsRef::as_ref),
        }
    }
}

impl<T: PartialEq> PartialEq for SharedCollection<T> {
    fn eq(&self, other: &Self) -> bool {
        self.shares(other)
            || (self.len() == other.len()
                && (0..self.len()).all(|index| Self::same_item(self.get(index), other.get(index))))
    }
}

/// The screen data source a form binds against: `global` values and named
/// collections.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DataSource {
    /// Native creation values inherited by the screen's created subtree.
    pub(super) creation_values: Arc<BTreeMap<String, Scalar>>,
    pub(crate) globals: Arc<BTreeMap<String, Scalar>>,
    /// Controller answers selected by the originating control's `#index` bag value.
    pub(super) indexed_globals: BTreeMap<usize, BTreeMap<String, Scalar>>,
    pub(crate) collections: Arc<BTreeMap<String, SharedCollection>>,
    pub(super) limited_grid_collection: Option<String>,
    /// Values the controller writes straight into named controls' bags.
    pub(super) controls: BTreeMap<String, BTreeMap<String, Scalar>>,
    pub(crate) collection_defaults: Arc<BTreeMap<String, BTreeMap<String, Scalar>>>,
    /// Controls created through named factories (`chat_item_factory`, …).
    pub(crate) factories: Arc<BTreeMap<String, SharedCollection<FactoryItem>>>,
    /// Screen-controller semantics: an unbound `#name` reads as `false` rather
    /// than leaving the template's literal in place.
    pub(super) strict: bool,
    /// The control id a screen's collection-less `factory` instantiates.
    pub(super) factory_id: Option<String>,
    /// What the screen's components wrote into their controls' bags.
    pub(crate) components: crate::component::Components,
    /// Track control paths before the first component write so edits can rebind in isolation.
    pub(crate) track_components: bool,
}

impl DataSource {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether this controller supplies named factory instances or a screen factory role.
    pub fn has_factory_inputs(&self) -> bool {
        !self.factories.is_empty() || self.factory_id.is_some()
    }

    /// Bind over what the screen's components wrote into their bags.
    pub fn set_components(&mut self, components: crate::component::Components) {
        self.components = components;
    }

    /// Set a `global` binding value, keyed with its leading `#`.
    pub fn set_global(&mut self, name: impl Into<String>, value: Scalar) {
        Arc::make_mut(&mut self.globals).insert(name.into(), value);
    }

    /// Removes a `global` binding value, so bindings read `name` as unbound again, exactly as
    /// before it was set. Returns the removed value.
    pub fn remove_global(&mut self, name: &str) -> Option<Scalar> {
        Arc::make_mut(&mut self.globals).remove(name)
    }

    /// Reads an ordinary global value so native adapters can share its formatted representation.
    pub fn global_value(&self, name: &str) -> Option<&Scalar> {
        self.globals.get(name)
    }

    /// Answer a global binding on controls whose own property bag has `#index`.
    /// Missing indexed answers fall back to the ordinary screen-wide global.
    pub fn set_indexed_global(&mut self, index: usize, name: impl Into<String>, value: Scalar) {
        self.indexed_globals
            .entry(index)
            .or_default()
            .insert(name.into(), value);
    }

    pub(super) fn global(&self, index: Option<usize>, name: &str) -> Option<&Scalar> {
        index
            .and_then(|index| self.indexed_globals.get(&index)?.get(name))
            .or_else(|| self.globals.get(name))
    }

    /// Fill the native creation bag read throughout the created screen subtree.
    pub fn set_creation_value(&mut self, name: impl Into<String>, value: Scalar) {
        Arc::make_mut(&mut self.creation_values).insert(name.into(), value);
    }

    /// Write `name` into the bag of every control named `control` on each
    /// refresh, as a screen controller fills a dialog's source panel.
    pub fn set_control_value(&mut self, control: &str, name: impl Into<String>, value: Scalar) {
        self.controls
            .entry(control.to_owned())
            .or_default()
            .insert(name.into(), value);
    }

    /// Read unbound globals as `false`, as a screen controller answers bindings
    /// it does not provide. Menu screens bind this way; forms stay lenient.
    pub fn set_strict(&mut self, strict: bool) {
        self.strict = strict;
    }

    /// Select `index` in the radio toggle group named `toggle_name`: the toggle
    /// whose `toggle_group_forced_index` matches reads as checked.
    pub fn select_radio(&mut self, toggle_name: &str, index: usize) {
        Arc::make_mut(&mut self.globals)
            .insert(format!("#radio:{toggle_name}"), Scalar::Num(index as f64));
    }

    /// Hold the plain toggles named `toggle_name` checked or not, over what their bindings answer.
    pub fn set_toggle(&mut self, toggle_name: &str, checked: bool) {
        Arc::make_mut(&mut self.globals)
            .insert(super::radio::held_key(toggle_name), Scalar::Bool(checked));
    }

    /// Publish `values` in the bag of controls named `name`, as their components
    /// do (a scroll view's `#scrolled_to_end`), for `view` bindings to read.
    pub fn set_control_values(
        &mut self,
        name: impl Into<String>,
        values: BTreeMap<String, Scalar>,
    ) {
        self.controls.entry(name.into()).or_default().extend(values);
    }

    /// Select the `control_ids` entry a collection-less factory instantiates, as a
    /// screen controller picks its content (`long_form`, `custom_form`).
    pub fn set_factory_id(&mut self, id: impl Into<String>) {
        self.factory_id = Some(id.into());
    }

    /// Replace a named collection's per-index items.
    pub fn set_collection(&mut self, name: impl Into<String>, items: Vec<CollectionItem>) {
        self.set_shared_collection(name, items.into());
    }

    /// Reuse an unchanged collection without copying its item bags.
    pub fn set_shared_collection(&mut self, name: impl Into<String>, items: Arc<[CollectionItem]>) {
        Arc::make_mut(&mut self.collections).insert(name.into(), SharedCollection::Whole(items));
    }

    /// A change to one row shares every other row's property bags with the previous bind.
    pub fn set_shared_rows(&mut self, name: impl Into<String>, items: Arc<[Arc<CollectionItem>]>) {
        Arc::make_mut(&mut self.collections).insert(name.into(), SharedCollection::Rows(items));
    }

    /// Answer collection bindings when their indexed item is absent, without creating a row.
    pub fn set_collection_defaults(
        &mut self,
        name: impl Into<String>,
        values: BTreeMap<String, Scalar>,
    ) {
        Arc::make_mut(&mut self.collection_defaults).insert(name.into(), values);
    }

    /// The controls the factory named `name` holds, oldest first.
    pub fn set_factory(&mut self, name: impl Into<String>, items: Vec<FactoryItem>) {
        Arc::make_mut(&mut self.factories)
            .insert(name.into(), SharedCollection::Whole(items.into()));
    }

    /// Publishes immutable factory rows shared with earlier frames, oldest first.
    pub fn set_shared_factory(&mut self, name: impl Into<String>, items: Arc<[Arc<FactoryItem>]>) {
        Arc::make_mut(&mut self.factories).insert(name.into(), SharedCollection::Rows(items));
    }

    /// Answer the global a `grid_dimension_binding` named `name` (with its `#`)
    /// binds, as vanilla's screen controller does: a `[columns, rows]` array.
    pub fn set_grid_dimensions(&mut self, name: impl Into<String>, dimensions: [u32; 2]) {
        let [columns, rows] = dimensions;
        Arc::make_mut(&mut self.globals).insert(
            name.into(),
            Scalar::Json(serde_json::json!([columns, rows])),
        );
    }

    /// Replace the list a collection named `name` reads while inside item `index` of the enclosing
    /// list stored at `parent_key` (a plain name, or another scoped key).
    pub fn set_scoped_collection(
        &mut self,
        parent_key: &str,
        index: usize,
        name: &str,
        items: Vec<CollectionItem>,
    ) {
        Arc::make_mut(&mut self.collections).insert(
            scoped_key(parent_key, index, name),
            SharedCollection::Whole(items.into()),
        );
    }

    /// Leaves unused cells in the named fixed-dimension collection grid uninstantiated.
    pub fn limit_grid_to_collection(&mut self, name: impl Into<String>) {
        self.limited_grid_collection = Some(name.into());
    }

    /// Every item of every collection.
    pub fn items(&self) -> impl Iterator<Item = &CollectionItem> {
        self.collections
            .values()
            .flat_map(|items| (0..items.len()).filter_map(|index| items.get(index)))
    }

    /// What the collection item `region` is in answers for `name`, read from the same list its
    /// bindings read: an enclosing item's own list before the shared one.
    pub fn region_value(&self, region: &crate::HitRegion, name: &str) -> Option<&Scalar> {
        // A widget may edit another list than the one it is laid out in.
        let named = region.collection.clone().zip(region.collection_index);
        let items = match &named {
            Some(named) if region.collections.last() != Some(named) => std::slice::from_ref(named),
            _ => &region.collections,
        };
        let mut items = items.iter();
        let (mut entered, mut index) = items.next().map(|(name, at)| (name, at))?;
        let mut key = entered.clone();
        for (collection, at) in items {
            // A control naming the item it is already in enters nothing.
            if collection != entered {
                let scoped = scoped_key(&key, *index, collection);
                key = if self.collections.contains_key(&scoped) {
                    scoped
                } else {
                    collection.clone()
                };
            }
            (entered, index) = (collection, at);
        }
        self.collections.get(&key)?.get(*index)?.values.get(name)
    }

    pub(super) fn collection_len(&self, name: &str) -> usize {
        self.collections.get(name).map_or(0, SharedCollection::len)
    }
}

/// The data key of collection `name` inside item `index` of the list at `parent_key`.
pub fn scoped_key(parent_key: &str, index: usize, name: &str) -> String {
    format!("{parent_key}[{index}].{name}")
}
