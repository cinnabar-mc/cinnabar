//! Carrying the last bind's controls over in place: a subtree no change reaches stands whole, and
//! a settled control above a change stands itself while only the children that change reaches are
//! rebuilt. Rebuilding either would leave it as it stood.

use super::super::{feed, grid};
use super::{Below, Binder, Changes, Node, Reads, Scope, Src};

impl Reads {
    /// Whether any changed key is among these reads.
    pub(super) fn meets(&self, changes: &Changes) -> bool {
        meets(&self.0, changes)
    }
}

impl Below {
    /// Whether any control in the subtree reads a changed key.
    fn meets(&self, changes: &Changes) -> bool {
        meets(&self.0, changes)
    }
}

/// Whether sorted `reads` hold any of `changes`.
fn meets(reads: &[u64], changes: &Changes) -> bool {
    if changes.0.len() <= 4 && changes.0.len() < reads.len() {
        changes
            .0
            .iter()
            .any(|hash| reads.binary_search(hash).is_ok())
    } else {
        reads.iter().any(|hash| changes.0.contains(hash))
    }
}

/// A `factory` control's creations join its parent, so only the parent can rebuild it.
fn is_factory(node: &Node) -> bool {
    node.src.get().control_type.as_deref() == Some("factory")
}

impl Binder<'_> {
    /// The control `src` makes under `scope`: the last bind's carried over where it stands, else
    /// created anew.
    pub(in crate::bind) fn build(&mut self, src: Src, scope: &Scope, repeat: usize) -> Node {
        let key = self.control_key(&src, scope.parent_key);
        let mut previous = self.pool.remove(&key);
        let carried = previous.take_if(|node| {
            // A factory's creations are hoisted to its parent, which rebuilds them.
            !node.track.hoisted
                && node.track.source(&node.src).same(&src)
                && node.track.repeat == repeat
                && node.scope.same(scope)
                && self.carry(node)
        });
        match carried {
            Some(node) => node,
            None => self.create(key, src, scope, repeat, previous),
        }
    }

    /// Creates a control and, unless it is hidden, its subtree. Its own locals stay in
    /// [`Self::create_own`], so they never pile up once per tree level.
    fn create(
        &mut self,
        key: u64,
        src: Src,
        scope: &Scope,
        repeat: usize,
        previous: Option<Node>,
    ) -> Node {
        let (mut node, children) = self.create_own(key, src, scope, repeat, previous);
        if let Some(scope) = children {
            node.children = self.children_of(&node, &scope);
            node.update_collection_size();
        }
        node
    }

    /// Keeps `node`, whose source and scope are unchanged, rebuilding only what a change reaches
    /// below it; `false` when `node` itself must be rebuilt.
    fn carry(&mut self, node: &mut Node) -> bool {
        if self.stands_whole(node) {
            self.keep(node);
        } else if self.stands_alone(node) {
            self.descend(node);
        } else {
            return false;
        }
        true
    }

    /// Whether no change reaches `node`'s subtree, which the last bind left at a fixed point.
    fn stands_whole(&self, node: &Node) -> bool {
        let track = &node.track;
        self.changes.as_ref().is_some_and(|changes| {
            (track.stable || track.prepared)
                && !self.published_dirty.contains_key(&node.key)
                && !track.below.meets(changes)
        }) && self.created + track.count <= self.state.node_limit()
    }

    /// Whether rebuilding `node` would leave its own state and its children's sources and scopes
    /// as they are, whatever changes below it.
    fn stands_alone(&self, node: &Node) -> bool {
        let control = node.src.get();
        self.changes
            .as_ref()
            .is_some_and(|changes| !node.track.reads.meets(changes))
            && node.track.settled
            && !node.track.touched
            && !self.state.published.contains_key(&node.key)
            // Children waiting to be built, or built while hidden, follow the visibility settling
            // leaves.
            && node.deferred.is_none()
            && node.built_hidden.is_none()
            && node.scope.shown
            && !node.memory.hidden
            && !super::visibility_pending(node)
            && !is_factory(node)
            && crate::component::page_target(control).is_none()
            && !grid::grid_awaits_views(control, &node.bindings)
            && !feed::factory_awaits_views(control, &node.bindings)
            && !(control.is_grid() && self.state.virtualizes(feed::collection_name(control)))
            && node
                .children
                .iter()
                .all(|child| !is_factory(child) || self.stands_whole(child))
    }

    /// Moves `previous` over unchanged, as rebuilding it would leave it.
    pub(in crate::bind) fn reuse(&mut self, mut previous: Node) -> Node {
        self.keep(&mut previous);
        previous
    }

    /// Counts `node`'s unchanged subtree into this bind.
    fn keep(&mut self, node: &mut Node) {
        if node.track.prepared {
            super::finish_preparation(node);
        }
        self.created += node.track.count;
        self.state.scroll_observed |= node.track.scroll;
    }

    /// Keeps `node` itself and carries or rebuilds each child where it sits.
    fn descend(&mut self, node: &mut Node) {
        node.track.prepared = false;
        self.created += 1;
        self.state.scroll_observed |= node.track.observes_scroll;
        for index in 0..node.children.len() {
            let child = &node.children[index];
            if !self.can_create() || (is_factory(child) && !self.stands_whole(child)) {
                self.cut(node, index);
                return;
            }
            if self.carry(&mut node.children[index]) {
                node.track.dirty |= !node.children[index].track.quiet();
                continue;
            }
            let previous = node.children.swap_remove(index);
            let rebuilt = self.rebuild(previous);
            node.children.push(rebuilt);
            let last = node.children.len() - 1;
            node.children.swap(index, last);
            node.track.dirty = true;
        }
    }

    /// Drops `node`'s children from `index` on, as creating them past the node budget would.
    fn cut(&mut self, node: &mut Node, index: usize) {
        self.state.node_budget_exceeded = true;
        if node.track.touched_children.is_none() {
            node.track.touched_children = Some(node.children.iter().map(|c| c.key).collect());
        }
        node.track.touched = true;
        for child in node.children.split_off(index) {
            self.pool.insert(child.key, child);
        }
        node.update_collection_size();
    }

    /// `previous` created again under its own key, source and scope.
    fn rebuild(&mut self, previous: Node) -> Node {
        let src = previous.track.source(&previous.src).clone();
        let scope = previous.scope.clone();
        self.create(
            previous.key,
            src,
            &scope,
            previous.track.repeat,
            Some(previous),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_keys_match_independently_of_order_and_duplicates() {
        let mut changes = Changes::default();
        let reads: Vec<u64> = (0..4096).map(|i| i * 2).collect();
        for key in (0..1024).rev() {
            changes.0.insert(key * 2 + 1);
        }
        assert!(!meets(&reads, &changes));
        changes.0.insert(8190);
        changes.0.insert(8190);
        assert!(meets(&reads, &changes));
    }
}
