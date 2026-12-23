//! Page indicators: each takes its cell count and current page from the cycler it names,
//! which may be built after it or sit in a hidden subtree.

use std::collections::{HashMap, HashSet};

use serde_json::json;

use super::{Binder, Node};
use crate::component::{PAGE_PROPERTY, page_count, page_target};
use crate::predicate::Scalar;

/// The indicators of one bind.
#[derive(Default)]
pub(super) struct Pages {
    /// Whether this bind built an indicator.
    pub(super) built: bool,
    /// Cyclers looked for and not found yet.
    pub(super) missed: HashSet<String>,
    /// Missed cyclers whose indicators wait one more round for them.
    awaited: HashSet<String>,
}

impl Pages {
    /// Whether `node` is an indicator whose cycler may still appear.
    pub(super) fn awaits(&self, node: &Node) -> bool {
        page_target(node.src.get()).is_some_and(|name| self.awaited.contains(name))
    }
}

/// A cycler's page count and current page; `None` when the named control is no cycler.
type Link = Option<(usize, usize)>;

impl Binder<'_> {
    /// Give every indicator under `root` its cycler's pages, building hidden subtrees that
    /// hold one. Returns whether the tree grew or an indicator waits another round.
    pub(super) fn link_pages(&mut self, root: &mut Node) -> bool {
        if !self.pages.built {
            return false;
        }
        let mut names = HashSet::new();
        targets(root, &mut names);
        let mut changed = false;
        let mut links: HashMap<String, Link> = HashMap::new();
        for name in names {
            let mut link = find(root, &name).map(link_of);
            while link.is_none() && self.expand_named(root, &name, &|| true, false) {
                changed = true;
                link = find(root, &name).map(link_of);
            }
            if link.is_none() && self.pages.missed.insert(name.clone()) {
                self.pages.awaited.insert(name.clone());
                changed = true;
            } else {
                self.pages.awaited.remove(&name);
            }
            links.insert(name, link.flatten());
        }
        apply(root, &links);
        changed
    }
}

fn targets(node: &Node, names: &mut HashSet<String>) {
    names.extend(page_target(node.src.get()).map(str::to_owned));
    for child in &node.children {
        targets(child, names);
    }
}

/// The first built control named `name`, breadth first.
fn find<'n>(root: &'n Node, name: &str) -> Option<&'n Node> {
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(node) = queue.pop_front() {
        if node.src.name() == name {
            return Some(node);
        }
        queue.extend(&node.children);
    }
    None
}

fn link_of(cycler: &Node) -> Link {
    let pages = page_count(cycler.src.get())?;
    let page = match cycler.own.get(PAGE_PROPERTY) {
        Some(Scalar::Num(page)) => page.max(0.0) as usize,
        Some(Scalar::Int(page)) => usize::try_from(*page).unwrap_or(0),
        _ => 0,
    };
    Some((pages, page.min(pages.saturating_sub(1))))
}

fn apply(node: &mut Node, links: &HashMap<String, Link>) {
    let link = page_target(node.src.get())
        .and_then(|name| links.get(name).copied())
        .flatten();
    if let Some((pages, page)) = link {
        node.native
            .props
            .insert("grid_dimensions".to_owned(), json!([pages, 1]));
        node.own
            .insert(PAGE_PROPERTY.to_owned(), Scalar::Int(page as i64));
    }
    for child in &mut node.children {
        apply(child, links);
    }
}
