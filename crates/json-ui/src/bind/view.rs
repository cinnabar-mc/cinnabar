//! `view` bindings as the client's property-bag observers: a view registers
//! on its source control's bag once that control resolves, writes when a
//! property it reads is present, and writes again whenever the value it reads
//! changes.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::Value;

use super::apply::BagScope;
use super::native;
use super::spec::{Binding, Kind, Source, ViewScope};
use super::{Binder, Node, Src};
use crate::predicate::{self, Scalar};

/// Changed-value notifications followed in one refresh, as the client's bag
/// setter bounds its nesting.
pub(super) const VIEW_PASSES: usize = 20;
/// Rounds of settling views then building the subtrees they revealed.
const EXPANSION_ROUNDS: usize = 8;

type Path = Vec<usize>;

/// Reuses resolved view sources while the exact ordered template tree stays unchanged.
#[derive(Clone, Debug, Default)]
pub(super) struct ViewWork {
    list: Vec<(Path, usize)>,
    path: Path,
    sources: Vec<ViewSource>,
    shape: Vec<ViewNode>,
    source_count: usize,
}

/// One immutable source and its position in the ordered expanded tree.
#[derive(Clone)]
struct ViewNode {
    src: Src,
    key: u64,
    children: usize,
}

impl std::fmt::Debug for ViewNode {
    /// Reports source identity without dumping its entire owning template tree.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewNode")
            .field("name", &self.src.name())
            .field("key", &self.key)
            .field("children", &self.children)
            .finish()
    }
}

/// Records the exact current tree in reusable storage and reports any identity or order change.
fn refresh_shape(node: &Node, shape: &mut Vec<ViewNode>, next: &mut usize) -> bool {
    let src = node.track.source(&node.src);
    let mut changed = match shape.get_mut(*next) {
        Some(previous)
            if previous.key == node.key
                && previous.children == node.children.len()
                && previous.src.same(src) =>
        {
            false
        }
        Some(previous) => {
            previous.src.clone_from(src);
            previous.key = node.key;
            previous.children = node.children.len();
            true
        }
        None => {
            shape.push(ViewNode {
                src: src.clone(),
                key: node.key,
                children: node.children.len(),
            });
            true
        }
    };
    *next += 1;
    for child in &node.children {
        changed |= refresh_shape(child, shape, next);
    }
    changed
}

#[derive(Clone, Debug, Default)]
struct ViewSource {
    path: Path,
    found: bool,
}

impl ViewSource {
    /// Borrows only a source resolved against the current tree.
    fn path(&self) -> Option<&[usize]> {
        self.found.then_some(self.path.as_slice())
    }
}

fn node_at<'n>(root: &'n Node, path: &[usize]) -> &'n Node {
    path.iter().fold(root, |node, &index| &node.children[index])
}

fn node_at_mut<'n>(root: &'n mut Node, path: &[usize]) -> &'n mut Node {
    path.iter()
        .fold(root, |node, &index| &mut node.children[index])
}

/// Every view binding, as `(control path, binding index)`, in tree order.
fn views(node: &Node, path: &mut Path, out: &mut Vec<(Path, usize)>, used: &mut usize) {
    if node.track.quiet() && !node.track.views_below {
        return;
    }
    for (index, binding) in node.bindings.iter().enumerate() {
        if matches!(binding.kind, Kind::View { .. }) {
            if let Some((previous, binding)) = out.get_mut(*used) {
                previous.clone_from(path);
                *binding = index;
            } else {
                out.push((path.clone(), index));
            }
            *used += 1;
        }
    }
    for (index, child) in node.children.iter().enumerate() {
        path.push(index);
        views(child, path, out, used);
        path.pop();
    }
}

/// The first control breadth-first from `root` for each of `wanted`.
fn first_by_name(root: &Node, wanted: &HashSet<&str>) -> HashMap<String, Path> {
    let mut names = HashMap::new();
    if wanted.is_empty() {
        return names;
    }
    // Breadth-first over (node, parent slot, child index), paths rebuilt only for hits.
    let mut slots: Vec<(usize, usize)> = vec![(usize::MAX, 0)];
    let mut queue = VecDeque::from([(root, 0usize)]);
    while let Some((node, slot)) = queue.pop_front() {
        let name = node.src.name();
        if wanted.contains(name) && !names.contains_key(name) {
            let mut path = Vec::new();
            let mut at = slot;
            while slots[at].0 != usize::MAX {
                path.push(slots[at].1);
                at = slots[at].0;
            }
            path.reverse();
            names.insert(name.to_owned(), path);
            if names.len() == wanted.len() {
                break;
            }
        }
        for (index, child) in node.children.iter().enumerate() {
            slots.push((slot, index));
            queue.push_back((child, slots.len() - 1));
        }
    }
    names
}

/// Named view sources for one stable tree, searched once per scope. Expansion
/// between settling rounds rebuilds this index before any new source is read.
struct SourceNames {
    global: HashMap<String, Path>,
    siblings: HashMap<Path, HashMap<String, Path>>,
}

impl SourceNames {
    /// Gather only the names this round's bindings request, preserving the
    /// breadth-first winner inside each sibling's parent subtree.
    fn new(root: &Node, list: &[(Path, usize)]) -> Self {
        let mut global = HashSet::new();
        let mut siblings: HashMap<&[usize], HashSet<&str>> = HashMap::new();
        for (path, index) in list {
            let Kind::View { control, scope, .. } = &node_at(root, path).bindings[*index].kind
            else {
                continue;
            };
            match scope {
                ViewScope::Global => {
                    global.insert(control.as_str());
                }
                ViewScope::Sibling => {
                    if let Some((_, parent)) = path.split_last() {
                        siblings.entry(parent).or_default().insert(control.as_str());
                    }
                }
                ViewScope::Own | ViewScope::Ancestor => {}
            }
        }
        Self {
            global: first_by_name(root, &global),
            siblings: siblings
                .into_iter()
                .map(|(parent, wanted)| {
                    (
                        parent.to_vec(),
                        first_by_name(node_at(root, parent), &wanted),
                    )
                })
                .collect(),
        }
    }

    /// Resolve a sibling source relative to its parent, including the parent itself.
    fn sibling(&self, path: &[usize], name: &str, out: &mut Path) -> bool {
        let Some((_, parent)) = path.split_last() else {
            return false;
        };
        let Some(relative) = self.siblings.get(parent).and_then(|names| names.get(name)) else {
            return false;
        };
        out.clear();
        out.extend_from_slice(parent);
        out.extend_from_slice(relative);
        true
    }
}

/// Whether `control`'s authored subtree holds a control named `name`.
fn holds(control: &crate::tree::ResolvedControl, name: &str) -> bool {
    control
        .children
        .iter()
        .any(|child| child.name == name || holds(child, name))
}

/// Whether showing `node`'s ancestors lets a visibility-scheduled binding in its subtree run.
fn awaits_visibility(node: &Node) -> bool {
    (node.native.visible(node.src.get()) && node.bindings.iter().any(Binding::uses_visibility))
        || (node.scope.shows_contents(&node.src, &node.native)
            && node.children.iter().any(awaits_visibility))
}

impl Binder<'_> {
    /// Settle every view until no observed value changes, building subtrees
    /// views reveal and hidden ones holding a control a view names, and rebuilding
    /// the latter once revealed.
    pub(super) fn settle_views(&mut self, root: &mut Node) {
        let mut work = std::mem::take(&mut self.state.view_work);
        let mut tried = HashSet::new();
        let mut settled = false;
        for _ in 0..EXPANSION_ROUNDS {
            let (missed, converged) = self.settle_round(root, &mut work);
            if self.rebuild_revealed(root) {
                // Rebuilding drops the still-hidden subtrees that names had built.
                tried.clear();
                self.pages.missed.clear();
                continue;
            }
            let mut expanded = self.link_pages(root);
            for name in missed {
                if tried.insert(name.clone()) {
                    expanded |= self.expand_named(root, &name, &|| true);
                }
            }
            expanded |= self.expand_deferred(root, false);
            if !expanded {
                settled = converged;
                break;
            }
        }
        self.state.views_settled = settled;
        self.state.view_work = work;
    }

    /// Build the hidden subtrees whose templates hold a control named `name`,
    /// as the client resolves names through hidden controls. `shown` tells whether
    /// `node`'s ancestors show their contents, asked only where a subtree builds.
    pub(super) fn expand_named(
        &mut self,
        node: &mut Node,
        name: &str,
        shown: &dyn Fn() -> bool,
    ) -> bool {
        let mut expanded = false;
        if node.deferred.is_some() && holds(node.src.get(), name) {
            let scope = node.deferred.take().unwrap_or_default();
            let shown = shown() && node.scope.shows_contents(&node.src, &node.native);
            self.build_deferred(node, scope, shown);
            expanded = true;
        }
        let Node {
            src,
            native,
            children,
            scope,
            ..
        } = node;
        let shown_below = || shown() && scope.shows_contents(src, native);
        for child in children {
            expanded |= self.expand_named(child, name, &shown_below);
        }
        node.track.dirty |= expanded;
        expanded
    }

    /// Rebuild subtrees built while hidden that views have since shown, so the bindings that
    /// waited for visibility run in this refresh; `true` when any was rebuilt.
    fn rebuild_revealed(&mut self, node: &mut Node) -> bool {
        if node.track.quiet() && !node.track.hidden_below {
            return false;
        }
        if !node.scope.shows_contents(&node.src, &node.native) {
            return false;
        }
        let mut rebuilt = false;
        // Kept while nothing can run yet: a view may still show a panel further down.
        if node.built_hidden.is_some()
            && node.children.iter().any(awaits_visibility)
            && let Some(scope) = node.built_hidden.take()
        {
            self.build_deferred(node, *scope, true);
            rebuilt = true;
        } else {
            for child in &mut node.children {
                rebuilt |= self.rebuild_revealed(child);
            }
        }
        node.track.dirty |= rebuilt;
        rebuilt
    }

    /// Passes of view notifications; returns the source names that missed and whether no
    /// value changed in the last pass.
    fn settle_round(&mut self, root: &mut Node, work: &mut ViewWork) -> (Vec<String>, bool) {
        let mut used = 0;
        work.path.clear();
        views(root, &mut work.path, &mut work.list, &mut used);
        let list = &work.list[..used];
        let mut missed = Vec::new();
        if list.is_empty() {
            return (missed, true);
        }
        let mut shape_nodes = 0;
        let changed = refresh_shape(root, &mut work.shape, &mut shape_nodes);
        let sources_stand =
            !changed && shape_nodes == work.shape.len() && used == work.source_count;
        work.shape.truncate(shape_nodes);
        if sources_stand {
            for ((path, index), source) in list.iter().zip(&work.sources) {
                if !source.found
                    && let Kind::View { control, .. } = &node_at(root, path).bindings[*index].kind
                {
                    missed.push(control.clone());
                }
            }
        } else {
            let names = SourceNames::new(root, list);
            work.sources.resize_with(used, ViewSource::default);
            for ((path, index), source) in list.iter().zip(&mut work.sources) {
                let resolved = self.source_of(root, &names, path, *index, &mut source.path);
                source.found = resolved.is_ok();
                if let Err(name) = resolved {
                    missed.push(name);
                }
            }
            work.source_count = used;
        }
        let sources = &work.sources;
        self.notify_creation_inputs(root, list, sources);
        // Without a fixed point last bind, every view runs as if new.
        let unchanged = self.state.views_settled;
        for _ in 0..VIEW_PASSES {
            let mut changed = false;
            for ((path, index), source) in list.iter().zip(sources) {
                if unchanged && self.stands(root, path, *index, source.path()) {
                    continue;
                }
                changed |= self.notify(root, path, *index, source.path());
            }
            if !changed {
                return (missed, true);
            }
        }
        (missed, false)
    }

    /// Delivers changed creation inputs to their readers before ordinary settling,
    /// including chains whose declaration order runs opposite their data flow.
    fn notify_creation_inputs(
        &mut self,
        root: &mut Node,
        list: &[(Path, usize)],
        sources: &[ViewSource],
    ) {
        let mut queued = HashSet::new();
        let mut pending = VecDeque::new();
        for (path, _) in list {
            let node = node_at_mut(root, path);
            for name in std::mem::take(&mut node.memory.creation_writes) {
                let input = (node.key, name);
                if queued.insert(input.clone()) {
                    pending.push_back(input);
                }
            }
        }
        if pending.is_empty() {
            return;
        }
        let mut readers = HashMap::<_, Vec<usize>>::new();
        for (slot, ((path, index), source)) in list.iter().zip(sources).enumerate() {
            let Some(source) = source.path() else {
                continue;
            };
            let Kind::View {
                source: expression, ..
            } = &node_at(root, path).bindings[*index].kind
            else {
                continue;
            };
            for name in expression.properties() {
                readers
                    .entry((node_at(root, source).key, name.to_owned()))
                    .or_default()
                    .push(slot);
            }
        }
        let mut remaining = VIEW_PASSES.saturating_mul(list.len());
        while let Some(input) = pending.pop_front() {
            queued.remove(&input);
            for &slot in readers.get(&input).into_iter().flatten() {
                if remaining == 0 {
                    return;
                }
                remaining -= 1;
                let (path, index) = &list[slot];
                if self.notify(root, path, *index, sources[slot].path()) {
                    let node = node_at(root, path);
                    if let Kind::View { target, .. } = &node.bindings[*index].kind {
                        let output = (node.key, target.clone());
                        if queued.insert(output.clone()) {
                            pending.push_back(output);
                        }
                    }
                }
            }
        }
    }

    /// Skips a settled view only when its control, source identity and controller reads stand.
    /// Such a view would observe and write the same values as its last run.
    fn stands(&self, root: &Node, path: &Path, index: usize, source: Option<&[usize]>) -> bool {
        let Some(changes) = &self.changes else {
            return false;
        };
        let node = node_at(root, path);
        let quiet = |node: &Node| !node.track.fresh && !node.track.touched;
        let source_node = source.map(|source| node_at(root, source));
        if !quiet(node)
            || source_node.is_some_and(|source| !quiet(source))
            || node.memory.view_sources.get(&index) != Some(&source_node.map(|source| source.key))
        {
            return false;
        }
        let Kind::View {
            source: expression,
            scope,
            ..
        } = &node.bindings[index].kind
        else {
            return false;
        };
        *scope != ViewScope::Own || !changes.globals(expression.properties())
    }

    /// The control a view reads, or the name that did not resolve.
    fn source_of(
        &self,
        root: &Node,
        names: &SourceNames,
        path: &Path,
        index: usize,
        out: &mut Path,
    ) -> Result<(), String> {
        let node = node_at(root, path);
        let Kind::View { control, scope, .. } = &node.bindings[index].kind else {
            return Err(String::new());
        };
        let source = match scope {
            ViewScope::Own => Some(path.as_slice()),
            ViewScope::Global => names.global.get(control).map(Vec::as_slice),
            ViewScope::Sibling => {
                return names
                    .sibling(path, control, out)
                    .then_some(())
                    .ok_or_else(|| control.clone());
            }
            ViewScope::Ancestor => (0..path.len())
                .rev()
                .map(|depth| &path[..depth])
                .find(|ancestor| node_at(root, ancestor).src.name() == control),
        };
        let source = source.ok_or_else(|| control.clone())?;
        out.clear();
        out.extend_from_slice(source);
        Ok(())
    }

    /// Run one view: its first bind applies the target, registration writes a
    /// present value, and a changed value writes again. `true` on a write.
    fn notify(
        &mut self,
        root: &mut Node,
        path: &Path,
        index: usize,
        source: Option<&[usize]>,
    ) -> bool {
        let observed = source.and_then(|source| {
            let node = node_at(root, path);
            let Kind::View {
                source: expression,
                scope,
                ..
            } = &node.bindings[index].kind
            else {
                return None;
            };
            let bag = &node_at(root, source).own;
            observe(expression, bag, &self.env).or_else(|| {
                // A view on its own control reads a property its bag lacks from the
                // screen controller, as server packs that pick layouts by
                // `#title_text` rely on.
                if *scope != ViewScope::Own {
                    return None;
                }
                let answered = Answered {
                    bag,
                    data: self.data,
                };
                observe_in(expression, &answered, &self.env)
            })
        });
        let source_key = source.map(|source| node_at(root, source).key);
        let node = node_at_mut(root, path);
        let Kind::View { target, .. } = &node.bindings[index].kind else {
            return false;
        };
        node.memory.view_sources.insert(index, source_key);
        self.state.views_run += 1;
        let first = node.memory.once.insert(index);
        let registered = node.memory.views.contains_key(&index);
        let mut wrote = false;
        node.track.touched |= first;
        if source.is_some() {
            let refreshed = observed.is_some() && node.memory.creation_views.remove(&index);
            let fire = observed.is_some()
                && (refreshed || node.memory.views.get(&index) != Some(&observed));
            if !registered || node.memory.views.get(&index) != Some(&observed) {
                node.memory.views.insert(index, observed.clone());
                node.track.touched = true;
            }
            if let (true, Some(value)) = (fire, observed) {
                wrote = node.own.get(target) != Some(&value);
                let applied = value.to_json();
                node.own.insert(target.clone(), value);
                native::apply(
                    target,
                    &applied,
                    node.src.get(),
                    &node.own,
                    &mut node.native,
                );
            }
        }
        if first {
            let applied = node.own.get(target).map_or(Value::Null, Scalar::to_json);
            native::apply(
                target,
                &applied,
                node.src.get(),
                &node.own,
                &mut node.native,
            );
        }
        if wrote || first {
            self.radio_after_view(node);
        }
        wrote
    }
}

/// The value a view reads from `bag`: its property, or its expression when a
/// property it reads is present; nothing when none is.
fn observe(source: &Source, bag: &super::bag::Bag, env: &crate::env::Env) -> Option<Scalar> {
    observe_in(source, &BagScope(bag), env)
}

/// [`observe`] over any property scope.
fn observe_in(
    source: &Source,
    scope: &dyn predicate::Bindings,
    env: &crate::env::Env,
) -> Option<Scalar> {
    let read = |name: &str| {
        scope
            .get(name)
            .filter(|value| value != &Scalar::Json(Value::Null))
    };
    match source {
        Source::Simple(name) => read(name),
        Source::Expression { text, properties } => {
            if !properties.iter().any(|name| read(name).is_some()) {
                return None;
            }
            predicate::eval_scalar(text, env, scope)
        }
    }
}

/// A bag whose missing properties the screen controller answers.
struct Answered<'a> {
    bag: &'a super::bag::Bag,
    data: &'a super::DataSource,
}

impl predicate::Bindings for Answered<'_> {
    fn get(&self, name: &str) -> Option<Scalar> {
        self.bag
            .get(name)
            .or_else(|| {
                self.data
                    .global(super::apply::controller_index(self.bag), name)
            })
            .cloned()
    }
}
