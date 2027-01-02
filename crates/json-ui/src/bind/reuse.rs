//! Incremental refreshes: a control whose source, scope and data reads match
//! the last bind, and whose last bind left its whole subtree at a fixed point,
//! is moved over as it stood instead of rebuilt. Bindings re-run only where an
//! input changed, so the result equals rebuilding every control.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use super::bag::Bag;
use super::data::{DataSource, SharedCollection};
use super::declarations::Declaration;
use super::native::Native;
use super::source::Src;
use super::spec::{Binding, Kind, ViewScope};
use super::state::{KEY_ROOT, KeyMap, Retained, key_hash};
use super::{Binder, Node, Scope, output};
use crate::component::Components;
use crate::tree::{Properties, ResolvedControl};

mod carry;
#[cfg(test)]
mod tests;

/// The data keys a control reads, as sorted distinct hashes.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Reads(Vec<u64>);

/// [`Reads`] across a subtree, exact so a change rebuilds only the subtrees that read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Below(Arc<[u64]>);

/// The keys a refresh changed, as hashes.
#[derive(Clone, Debug, Default)]
pub(super) struct Changes(std::collections::HashSet<u64>);

/// The data a key names.
#[derive(Clone, Copy)]
pub(super) enum Data {
    Global = 1,
    Item,
    Length,
    Roles,
    Defaults,
    Control,
    Feed,
    /// The cells a virtualized grid builds.
    Window,
    /// Global callback answers selected by a collection instance.
    ControllerAnswers,
    Component,
}

fn data_hash(kind: Data, name: &str, index: Option<usize>) -> u64 {
    let hash = key_hash(KEY_ROOT ^ kind as u64, name.as_bytes());
    match index {
        Some(index) => key_hash(hash, &index.to_le_bytes()),
        None => hash,
    }
}

/// The key naming the built cells of the grid at bind key `grid`.
fn window_hash(grid: u64) -> u64 {
    key_hash(KEY_ROOT ^ Data::Window as u64, &grid.to_le_bytes())
}

impl Reads {
    pub(super) fn add(&mut self, kind: Data, name: &str, index: Option<usize>) {
        self.insert(data_hash(kind, name, index));
    }

    /// Reads which cells the grid at bind key `grid` builds.
    pub(super) fn add_window(&mut self, grid: u64) {
        self.insert(window_hash(grid));
    }

    fn insert(&mut self, hash: u64) {
        if let Err(at) = self.0.binary_search(&hash) {
            self.0.insert(at, hash);
        }
    }
}

impl Changes {
    fn add(&mut self, kind: Data, name: &str, index: Option<usize>) {
        self.0.insert(data_hash(kind, name, index));
    }

    /// Notes that the grid at bind key `grid` builds other cells.
    pub(super) fn add_window(&mut self, grid: u64) {
        self.0.insert(window_hash(grid));
    }

    /// Whether any of `names`, read as screen-controller globals, may have changed.
    pub(super) fn globals<'a>(&self, mut names: impl Iterator<Item = &'a str>) -> bool {
        names.any(|name| {
            let hash = data_hash(Data::Global, name, None);
            self.0.contains(&hash)
        })
    }
}

/// Per-control reuse bookkeeping, carried with the retained tree.
#[derive(Clone, Default)]
pub(super) struct Track {
    /// Same-named sibling ordinal in this control's component path.
    pub(super) repeat: usize,
    /// What the control's own creation reads from the data source.
    reads: Reads,
    /// [`Self::reads`] across the subtree.
    below: Below,
    /// Controls in the subtree, counted against the creation budget.
    count: usize,
    observes_scroll: bool,
    /// Whether any control in the subtree reads scroll feedback.
    scroll: bool,
    /// The last bind left this control's state as it found it.
    settled: bool,
    /// Every control in the subtree is settled.
    stable: bool,
    /// Built this bind.
    pub(super) fresh: bool,
    /// An unchanged preparation result may stand once before fixed-point reuse is proven.
    prepared: bool,
    /// Changed after building this bind (a view write or a deferred expansion).
    pub(super) touched: bool,
    /// Something in the subtree was built or changed this bind.
    pub(super) dirty: bool,
    /// The subtree holds a control whose children wait to be built.
    pub(super) deferred_below: bool,
    /// The subtree holds children built while hidden.
    pub(super) hidden_below: bool,
    /// The subtree holds a view binding.
    pub(super) views_below: bool,
    /// A visibility-scheduled binding awaits the next refresh in this subtree.
    pub(super) visibility_pending: bool,
    /// Whether every ancestor showed its contents when the last bind settled.
    shown_above: bool,
    /// Properties of the last bake.
    baked: Option<Properties>,
    /// The source before a bound grid patched it, which a reuse compares.
    origin: Option<Src>,
    /// The replaced control's state, compared once the bind settles.
    prior: Option<Box<Prior>>,
    /// Child keys before a touch expanded a reused control.
    pub(super) touched_children: Option<Vec<u64>>,
    /// A `factory` control whose creations its parent holds.
    pub(super) hoisted: bool,
}

/// What a rebuilt control was before the bind.
#[derive(Clone)]
pub(super) struct Prior {
    src: Src,
    retained: bool,
    own: Bag,
    native: Native,
    memory: Retained,
    deferred: bool,
    children: Vec<u64>,
    baked: Option<Properties>,
}

impl Track {
    pub(super) fn count(&self) -> usize {
        self.count
    }

    /// Marks a detached subtree as replacing the placeholder currently baked at its key.
    pub(super) fn restore(&mut self, prior: Option<Box<Prior>>) {
        self.fresh = true;
        self.prior = prior;
    }

    /// The immutable template before binding patched a grid's layout properties.
    pub(super) fn source<'a>(&'a self, current: &'a Src) -> &'a Src {
        self.origin.as_ref().unwrap_or(current)
    }

    /// Whether the subtree stands as the last bind left it.
    pub(super) fn quiet(&self) -> bool {
        !self.fresh && !self.touched && !self.dirty
    }

    /// A control built this bind from `prior`, its replaced self.
    pub(super) fn built(
        reads: Reads,
        observes_scroll: bool,
        origin: Option<Src>,
        prior: Option<Box<Prior>>,
    ) -> Self {
        Self {
            reads,
            observes_scroll,
            fresh: true,
            origin,
            prior,
            ..Self::default()
        }
    }
}

/// Changed data keys between two data sources; `None` when a change reaches
/// every control (creation values, strictness, the screen factory id or
/// untracked component writes).
pub(super) fn changes(old: &DataSource, new: &DataSource) -> Option<Changes> {
    if old.creation_values != new.creation_values
        || old.limited_grid_collection != new.limited_grid_collection
        || old.strict != new.strict
        || old.factory_id != new.factory_id
        || old.track_components != new.track_components
        || (!new.track_components && (!old.components.is_empty() || !new.components.is_empty()))
    {
        return None;
    }
    let mut reads = Changes::default();
    if new.track_components {
        diff(&old.components.bags, &new.components.bags, |key| {
            reads.add(Data::Component, key, None);
        });
    }
    diff(&old.globals, &new.globals, |name| {
        reads.add(Data::Global, name, None);
    });
    diff(&old.indexed_globals, &new.indexed_globals, |index| {
        let empty = BTreeMap::new();
        let old = old.indexed_globals.get(index).unwrap_or(&empty);
        let new = new.indexed_globals.get(index).unwrap_or(&empty);
        diff(old, new, |name| reads.add(Data::Global, name, None));
    });
    diff(&old.collections, &new.collections, |key| {
        let (old, new) = (old.collections.get(key), new.collections.get(key));
        // An absent list and an empty one bind differently (a factory's literal count).
        if old.is_some() != new.is_some() {
            reads.add(Data::Length, key, None);
            reads.add(Data::Roles, key, None);
        }
        let old_len = old.map_or(0, SharedCollection::len);
        let new_len = new.map_or(0, SharedCollection::len);
        if old_len != new_len {
            reads.add(Data::Length, key, None);
        }
        for index in 0..old_len.max(new_len) {
            let before = old.and_then(|items| items.get(index));
            let after = new.and_then(|items| items.get(index));
            if !SharedCollection::same_item(before, after) {
                reads.add(Data::Item, key, Some(index));
                if before.map(|item| &item.controller_values)
                    != after.map(|item| &item.controller_values)
                {
                    reads.add(Data::ControllerAnswers, key, Some(index));
                }
                if before.map(|item| &item.role) != after.map(|item| &item.role) {
                    reads.add(Data::Roles, key, None);
                }
            }
        }
    });
    diff(&old.collection_defaults, &new.collection_defaults, |key| {
        reads.add(Data::Defaults, key, None);
    });
    diff(&old.controls, &new.controls, |name| {
        reads.add(Data::Control, name, None);
    });
    diff(&old.factories, &new.factories, |name| {
        reads.add(Data::Feed, name, None);
    });
    Some(reads)
}

/// Call `changed` for each key whose value differs or exists on one side only.
fn diff<K: Ord, V: PartialEq>(
    old: &BTreeMap<K, V>,
    new: &BTreeMap<K, V>,
    mut changed: impl FnMut(&K),
) {
    if std::ptr::eq(old, new) {
        return;
    }
    let (mut old, mut new) = (old.iter().peekable(), new.iter().peekable());
    loop {
        match (old.peek(), new.peek()) {
            (None, None) => return,
            (Some((key, _)), None) => {
                changed(key);
                old.next();
            }
            (None, Some((key, _))) => {
                changed(key);
                new.next();
            }
            (Some((a, x)), Some((b, y))) => match a.cmp(b) {
                std::cmp::Ordering::Less => {
                    changed(a);
                    old.next();
                }
                std::cmp::Ordering::Greater => {
                    changed(b);
                    new.next();
                }
                std::cmp::Ordering::Equal => {
                    if x != y {
                        changed(a);
                    }
                    old.next();
                    new.next();
                }
            },
        }
    }
}

impl Scope {
    /// Whether a control created under `self` and `other` sees the same scope.
    fn same(&self, other: &Scope) -> bool {
        (Arc::ptr_eq(&self.cursor, &other.cursor) || self.cursor == other.cursor)
            && self.parent_collection == other.parent_collection
            && self.display_text == other.display_text
            && (Arc::ptr_eq(&self.values, &other.values) || self.values == other.values)
            && (Arc::ptr_eq(&self.for_children, &other.for_children)
                || self.for_children == other.for_children)
            && self.child_inputs == other.child_inputs
            && self.factory_text == other.factory_text
            && self.parent_key == other.parent_key
            && self.retained_parent == other.retained_parent
            && self.retained_incarnation == other.retained_incarnation
            && self.layout_key == other.layout_key
            && (Arc::ptr_eq(&self.shown_names, &other.shown_names)
                || self.shown_names == other.shown_names)
            && self.incarnation == other.incarnation
            && self.shown == other.shown
            && (Arc::ptr_eq(&self.expansions, &other.expansions)
                || self.expansions == other.expansions)
    }
}

impl Binder<'_> {
    /// Returns a control already placed this bind to the pool, so rebuilding it reaches the
    /// same keys and counts against the budget once.
    pub(super) fn recycle(&mut self, node: Node) {
        self.unplace(&node);
        self.pool.insert(node.key, node);
    }

    /// Gives back the keys and budget `node`'s subtree took.
    fn unplace(&mut self, node: &Node) {
        self.created = self.created.saturating_sub(1);
        let key = super::sibling_key(&node.src, node.scope.parent_key);
        self.keys.remove(&key);
        for child in &node.children {
            self.unplace(child);
        }
    }

    /// The memory a rebuilt control continues from, and what it was when the last
    /// bind ended, if it existed; its children wait in the pool for their own
    /// rebuild or reuse.
    pub(super) fn replace(&mut self, previous: Node) -> (Option<Retained>, Option<Box<Prior>>) {
        let Node {
            src,
            own,
            native,
            mut memory,
            children,
            deferred,
            retained,
            track,
            ..
        } = previous;
        let keys = track
            .touched_children
            .unwrap_or_else(|| children.iter().map(|child| child.key).collect());
        self.pool.reserve(children.len());
        for child in children {
            self.pool.insert(child.key, child);
        }
        let prior = if track.fresh {
            // Built earlier this bind: patches still address what that build replaced, and
            // views that fired over its bag fire again over the rebuilt one.
            memory.views = track
                .prior
                .as_ref()
                .map(|prior| prior.memory.views.clone())
                .unwrap_or_default();
            track.prior
        } else {
            Some(Box::new(Prior {
                src,
                retained,
                own: if retained { own.clone() } else { Bag::new() },
                native: if retained {
                    native.clone()
                } else {
                    Native::default()
                },
                memory: if retained {
                    memory.clone()
                } else {
                    Retained::default()
                },
                deferred: deferred.is_some(),
                children: keys,
                baked: track.baked,
            }))
        };
        let continued = retained.then(|| {
            memory.bag = own;
            memory.native = native.props;
            memory.deferred = deferred.is_some();
            memory
        });
        (continued, prior)
    }

    /// The data keys a control's creation reads, beyond its scope.
    pub(super) fn own_reads(
        &self,
        declaration: &Declaration,
        control: &ResolvedControl,
        name: &str,
        scope: &Scope,
    ) -> Reads {
        let mut reads = Reads::default();
        reads.add(Data::Control, name, None);
        if self.data.track_components {
            reads.add(Data::Component, &scope.layout_key, None);
        }
        for binding in declaration.bindings.iter() {
            match &binding.kind {
                Kind::Global { source, .. }
                | Kind::View {
                    source,
                    scope: ViewScope::Own,
                    ..
                } => {
                    for property in source.properties() {
                        reads.add(Data::Global, property, None);
                    }
                    if matches!(&binding.kind, Kind::Global { .. }) {
                        for (collection, index) in &scope.cursor.items {
                            let key = scope
                                .cursor
                                .keys
                                .get(collection)
                                .map_or(collection.as_str(), String::as_str);
                            if let Ok(index) = usize::try_from(*index) {
                                reads.add(Data::ControllerAnswers, key, Some(index));
                            }
                        }
                    }
                }
                Kind::Collection {
                    source, collection, ..
                } => {
                    let fallback = self.collection_key(collection, scope);
                    let key = scope
                        .cursor
                        .keys
                        .get(collection)
                        .map_or(fallback.as_str(), String::as_str);
                    let index = scope.cursor.indices.get(collection).copied().unwrap_or(0);
                    if let Ok(index) = usize::try_from(index) {
                        reads.add(Data::Item, key, Some(index));
                        if let Some(item) =
                            self.data.collections.get(key).and_then(|v| v.get(index))
                        {
                            for property in source.properties() {
                                if let Some(global) = item.global_bindings.get(property) {
                                    reads.add(Data::Global, global, None);
                                }
                            }
                        }
                    }
                    reads.add(Data::Defaults, key, None);
                    if source
                        .properties()
                        .any(|name| name == "#collection_total_items")
                    {
                        reads.add(Data::Length, key, None);
                    }
                }
                Kind::Details { .. } | Kind::View { .. } => {}
            }
        }
        if declaration.radio_group
            && let Some(name) = control
                .properties
                .get("toggle_name")
                .and_then(Value::as_str)
        {
            reads.add(Data::Global, &format!("#radio:{name}"), None);
        }
        if declaration.plain_toggle
            && let Some(name) = super::radio::held_name(control)
        {
            reads.add(Data::Global, &name, None);
        }
        if let Some(feed) = control.factory.as_ref().and_then(|f| f.name.as_deref()) {
            reads.add(Data::Feed, feed, None);
        }
        if let Some(collection) = super::feed::collection_name(control) {
            // The list an item-scoped key would name, whether or not it exists yet.
            let scoped = scope
                .cursor
                .path
                .last()
                .map(|(parent, index)| super::scoped_key(parent, *index, collection));
            for key in scoped.as_deref().into_iter().chain([collection]) {
                reads.add(Data::Length, key, None);
                reads.add(Data::Roles, key, None);
            }
        }
        reads
    }
}

/// Marks queued bag writes' owners and ancestors without expanding every control's read set.
pub(super) fn mark_published(node: &Node, writes: &KeyMap<Bag>, dirty: &mut KeyMap<()>) -> bool {
    let mut changed = writes.contains_key(&node.key);
    for child in &node.children {
        changed |= mark_published(child, writes, dirty);
    }
    if changed {
        dirty.insert(node.key, ());
    }
    changed
}

/// Restarts changed input owners and their descendants while retaining unaffected bindings.
pub(super) fn restart(node: &mut Node, changes: Option<&Changes>, inherited: bool) -> bool {
    // Named sources may resolve differently after expansion, so restart those observers too.
    let affected = inherited
        || changes.is_none_or(|changes| node.track.reads.meets(changes))
        || node.bindings.iter().any(
            |binding| matches!(&binding.kind, Kind::View { scope, .. } if *scope != ViewScope::Own),
        );
    let reset = affected && node.retained;
    let mut changed = affected;
    for child in &mut node.children {
        changed |= restart(child, changes, affected);
    }
    if reset {
        node.retained = false;
        node.memory = Retained::default();
    }
    if changed {
        node.track.stable = false;
        node.track.settled = false;
    }
    node.track.prepared = !changed;
    changed
}

/// Consumes preparation reuse throughout a subtree, leaving its normal settling state intact.
fn finish_preparation(node: &mut Node) {
    node.track.prepared = false;
    for child in &mut node.children {
        finish_preparation(child);
    }
}

/// Settle the bind's bookkeeping bottom-up: counts, reads, fixed points and
/// what changed. `shown_above` is whether every ancestor ended the bind showing
/// its contents. Returns whether the subtree changed.
pub(super) fn finish(node: &mut Node, binder: &Binder<'_>, shown_above: bool) -> bool {
    if node.track.quiet() && node.track.shown_above == shown_above {
        return false;
    }
    let mut dirty = node.track.fresh || node.track.touched;
    let moved = node.track.shown_above != shown_above;
    if dirty || moved {
        node.track.shown_above = shown_above;
        node.memory.hidden = !(shown_above && node.native.visible(node.src.get()));
    }
    let shown_below = shown_above && node.scope.shows_contents(&node.src, &node.native);
    for child in &mut node.children {
        dirty |= finish(child, binder, shown_below);
    }
    node.track.dirty = dirty;
    if !dirty && !moved {
        return false;
    }
    if node.track.fresh {
        node.track.settled = settled(node, binder);
    } else if node.track.touched {
        node.track.settled = false;
    }
    let pending = visibility_pending(node);
    let track = &mut node.track;
    track.count = 1;
    let mut below = track.reads.0.clone();
    track.scroll = track.observes_scroll;
    // A grid whose cell count a view or a cycler sets expands only after views settle,
    // so it rebuilds every bind rather than keep cells for a stale count.
    track.stable = track.settled
        && !super::grid::grid_awaits_views(node.src.get(), &node.bindings)
        && crate::component::page_target(node.src.get()).is_none();
    track.visibility_pending = pending;
    track.stable &= !pending;
    track.deferred_below = node.deferred.is_some();
    track.hidden_below = node.built_hidden.is_some();
    track.views_below = node
        .bindings
        .iter()
        .any(|binding| matches!(binding.kind, Kind::View { .. }));
    for child in &node.children {
        track.count += child.track.count;
        below.extend_from_slice(&child.track.below.0);
        track.scroll |= child.track.scroll;
        track.stable &= child.track.stable;
        track.deferred_below |= child.track.deferred_below;
        track.hidden_below |= child.track.hidden_below;
        track.views_below |= child.track.views_below;
        track.visibility_pending |= child.track.visibility_pending;
    }
    below.sort_unstable();
    below.dedup();
    track.below = Below(below.into());
    dirty
}

/// Whether one of `node`'s own bindings awaits the visibility the last bind left.
fn visibility_pending(node: &Node) -> bool {
    let visible = !node.memory.hidden;
    // Settling can run out of rounds before rebuilding what a view showed.
    let revealed = visible && !node.scope.shown;
    node.memory.seen.values().any(|seen| *seen != visible)
        || (revealed && node.bindings.iter().any(Binding::uses_visibility))
}

/// Whether an ordinary refresh can leave this control's retained state unchanged.
fn settled(node: &Node, binder: &Binder<'_>) -> bool {
    if !node.retained {
        return true;
    }
    let Some(prior) = node.track.prior.as_deref().filter(|prior| prior.retained) else {
        return binder.initially_settled(node);
    };
    node.own == prior.own
        && node.native == prior.native
        && node.memory.once == prior.memory.once
        && node.memory.seen == prior.memory.seen
        && node.memory.hud_inputs == prior.memory.hud_inputs
        && node.memory.views == prior.memory.views
        && node.deferred.is_some() == prior.deferred
}

impl Binder<'_> {
    /// Proves that a new control's next regular bindings leave its retained state unchanged.
    fn initially_settled(&self, node: &Node) -> bool {
        let src = node.track.source(&node.src);
        // These owners can overwrite creation output before regular bindings run.
        if !node.scope.values.is_empty()
            || self.data.controls.contains_key(src.name())
            || src.get().factory.is_some()
            || src.prop("radio_toggle_group") == Some(&Value::Bool(true))
            || node.native.collection_length.is_some()
        {
            return false;
        }
        // Views settle separately; consumed once bindings perform no regular work.
        if node.bindings.iter().enumerate().all(|(index, binding)| {
            matches!(binding.kind, Kind::View { .. })
                || (binding.condition == super::spec::Condition::Once
                    && node.memory.once.contains(&index))
        }) {
            return true;
        }
        let mut scope = node.scope.clone();
        self.attach_item(src, &mut scope);
        let (mut own, mut native, mut memory) =
            (node.own.clone(), node.native.clone(), node.memory.clone());
        self.run_bindings(
            src.get(),
            &super::declarations::get(src),
            &scope,
            &mut own,
            &mut native,
            &mut memory,
        );
        own == node.own
            && native == node.native
            && memory.once == node.memory.once
            && memory.seen == node.memory.seen
            && memory.hud_inputs == node.memory.hud_inputs
    }
}

/// How a refreshed tree differs from the one the last bind produced.
pub(crate) enum Patch {
    Same,
    /// The control's new fields (childless) when they changed, and its children's changes.
    Update(Option<Box<ResolvedControl>>, Children),
    /// A whole new tree.
    Full(Box<ResolvedControl>),
}

pub(crate) enum Children {
    /// The same children in the same order, each patched.
    Each(Vec<Patch>),
    /// A new child list.
    Replace(Vec<ResolvedControl>),
}

/// The tree's changes since the last bind, settling its bake memory.
pub(super) fn patch(node: &mut Node, components: &Components) -> Patch {
    if !node.track.fresh && node.track.prior.is_none() && node.track.baked.is_none() {
        return Patch::Full(Box::new(bake_full(node, components)));
    }
    patch_node(node, components)
}

fn patch_node(node: &mut Node, components: &Components) -> Patch {
    if !node.track.dirty {
        return Patch::Same;
    }
    let (previous, same_source, keys) = match node.track.prior.take() {
        Some(prior) => (
            prior.baked,
            same_template(&prior.src, &node.src),
            prior.children,
        ),
        // A control new to the tree replaces nothing a patch can address.
        None if node.track.fresh => return Patch::Full(Box::new(bake_full(node, components))),
        None => {
            let keys = node
                .track
                .touched_children
                .take()
                .unwrap_or_else(|| node.children.iter().map(|child| child.key).collect());
            (node.track.baked.clone(), true, keys)
        }
    };
    let properties = properties(node, components);
    let own = (!same_source || previous.as_ref() != Some(&properties))
        .then(|| Box::new(shell(node, properties.clone())));
    let same_keys = node.children.iter().map(|child| child.key).eq(keys);
    let patch = if same_keys {
        let children: Vec<Patch> = node
            .children
            .iter_mut()
            .map(|child| patch_node(child, components))
            .collect();
        if own.is_none() && children.iter().all(|child| matches!(child, Patch::Same)) {
            Patch::Same
        } else {
            Patch::Update(own, Children::Each(children))
        }
    } else {
        let children = node
            .children
            .iter_mut()
            .map(|child| bake_full(child, components))
            .collect();
        Patch::Update(own, Children::Replace(children))
    };
    node.track.baked = Some(properties);
    clear(node);
    patch
}

/// The whole baked tree, reusing unchanged controls' last properties.
pub(super) fn bake_full(node: &mut Node, components: &Components) -> ResolvedControl {
    let properties = properties(node, components);
    node.track.baked = Some(properties.clone());
    node.track.prior = None;
    node.track.touched_children = None;
    clear(node);
    let mut control = shell(node, properties);
    control.children = node
        .children
        .iter_mut()
        .map(|child| bake_full(child, components))
        .collect();
    control
}

fn clear(node: &mut Node) {
    let track = &mut node.track;
    track.fresh = false;
    track.touched = false;
    track.dirty = false;
}

/// Bag values and bound component state baked into the control's properties.
fn properties(node: &Node, components: &Components) -> Properties {
    let changed = node.track.fresh || node.track.touched;
    if !changed && let Some(baked) = &node.track.baked {
        return baked.clone();
    }
    if components.is_empty()
        && let Some(properties) = output::get(node)
    {
        return properties;
    }
    let properties = super::bake_output(node, components);
    if components.is_empty() {
        output::put(node, properties.clone());
    }
    properties
}

/// The control without children.
fn shell(node: &Node, properties: Properties) -> ResolvedControl {
    let control = node.src.get();
    ResolvedControl {
        name: node.src.name().to_owned(),
        control_type: control.control_type.clone(),
        base: control.base.clone(),
        unresolved_base: control.unresolved_base.clone(),
        properties,
        children: Vec::new(),
        factory: control.factory.clone(),
    }
}

/// Whether two sources bake the same name, type, bases and factory.
fn same_template(old: &Src, new: &Src) -> bool {
    if old.same(new) {
        return true;
    }
    let (a, b) = (old.get(), new.get());
    old.name() == new.name()
        && a.control_type == b.control_type
        && a.base == b.base
        && a.unresolved_base == b.unresolved_base
        && a.factory == b.factory
}

/// The retained memory of `node`'s subtree, for controls dropped from the tree.
pub(super) fn dormant(node: Node, generation: u64, out: &mut KeyMap<Retained>) {
    let Node {
        src,
        scope,
        key,
        own,
        native,
        mut memory,
        children,
        deferred,
        retained,
        ..
    } = node;
    for child in children {
        dormant(child, generation, out);
    }
    if retained {
        memory.bag = own;
        memory.native = native.props;
        memory.generation = generation;
        memory.deferred = deferred.is_some();
        memory.hidden = true;
        memory.declare(src.get(), &scope);
        out.insert(key, memory);
    }
}

/// Fills each key in `out` that a retained live control has with whether its subtree waits hidden
/// and its incarnation.
pub(super) fn live(node: &Node, out: &mut KeyMap<Option<(bool, Option<u64>)>>) {
    if node.retained
        && let Some(found) = out.get_mut(&node.key)
    {
        *found = Some((node.deferred.is_some(), node.scope.incarnation));
    }
    for child in &node.children {
        live(child, out);
    }
}

/// Find the live control at `key`.
pub(super) fn find(node: &Node, key: u64) -> Option<&Node> {
    if node.key == key {
        return Some(node);
    }
    node.children.iter().find_map(|child| find(child, key))
}

/// The name paths of the controls the last bind built.
pub(super) fn rebuilt_paths(node: &Node, built: &[u64], path: &str, out: &mut Vec<String>) {
    let path = format!("{path}/{}", node.src.name());
    if built.contains(&node.key) {
        out.push(path.clone());
    }
    for child in &node.children {
        rebuilt_paths(child, built, &path, out);
    }
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Node")
            .field("name", &self.src.name())
            .field("children", &self.children.len())
            .finish()
    }
}
