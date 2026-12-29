//! Traces controller values through a tree's bindings.

use std::collections::{HashMap, HashSet};

use super::BindState;
use super::spec::{self, Kind};
use super::state::{KEY_ROOT, key_hash};
use crate::{predicate::Scalar, tree::ResolvedControl};

/// One binding: the properties it reads, the named control whose bag holds them when not its
/// own, and the properties it writes.
struct Flow {
    owner: usize,
    reads: Vec<String>,
    from: Option<String>,
    writes: Vec<String>,
}

/// For each control under `root`, itself first and then each child's subtree in order, whether
/// its bindings compute `target` from any of the controller's global `inputs`, directly or
/// through other properties and controls.
pub fn derives_from(root: &ResolvedControl, target: &str, inputs: &[&str]) -> Vec<bool> {
    let mut names = HashMap::new();
    let mut flows = Vec::new();
    let mut count = 0;
    collect(root, &mut count, &mut names, &mut flows);
    let mut derived: HashSet<(usize, &str)> = HashSet::new();
    loop {
        let before = derived.len();
        for flow in &flows {
            let holders = match &flow.from {
                None => std::slice::from_ref(&flow.owner),
                Some(name) => names.get(name.as_str()).map_or(&[][..], Vec::as_slice),
            };
            // A control's own bindings ask the controller for what its bag lacks.
            let reads = flow.reads.iter().any(|name| {
                flow.from.is_none() && inputs.contains(&name.as_str())
                    || holders
                        .iter()
                        .any(|holder| derived.contains(&(*holder, name.as_str())))
            });
            if reads {
                derived.extend(flow.writes.iter().map(|name| (flow.owner, name.as_str())));
            }
        }
        if derived.len() == before {
            break;
        }
    }
    (0..count)
        .map(|control| derived.contains(&(control, target)))
        .collect()
}

/// Walk back from the label to the nearest bag defining its property. A literal
/// definition shadows any sources from more distant ancestors, even with identical text.
fn label_source(node: &super::Node, key: u64) -> Option<(&super::Node, Option<u64>)> {
    if node.key == key {
        let bits = node
            .src
            .prop(crate::hud::TEXT_SOURCE)
            .and_then(serde_json::Value::as_u64);
        let name = node.src.prop("text").and_then(serde_json::Value::as_str);
        let inherited = name.is_some_and(|name| {
            name.starts_with('#')
                && node
                    .src
                    .prop("property_bag")
                    .and_then(|bag| bag.get(name))
                    .is_none()
        });
        return Some((node, bits.or((!inherited).then_some(0))));
    }
    let (label, bits) = node
        .children
        .iter()
        .find_map(|child| label_source(child, key))?;
    let bits = bits.or_else(|| {
        let name = label.src.prop("text")?.as_str()?;
        node.src.prop("property_bag_for_children")?.get(name)?;
        Some(
            node.src
                .prop(crate::hud::CHILD_TEXT_SOURCES)
                .and_then(|sources| sources.get(name))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        )
    });
    Some((label, bits))
}

impl BindState {
    /// Match draw indices to their enclosing collection rows in one pass over the bound tree.
    pub fn collection_draws(
        &self,
        collection: &str,
        draws: &[crate::DrawNode],
    ) -> Vec<(usize, usize)> {
        fn collect_rows(node: &super::Node, collection: &str, rows: &mut HashMap<u64, usize>) {
            // The saved scope precedes this control's own collection attachment.
            let scope = &node.scope;
            let index = scope
                .parent_collection
                .as_ref()
                .filter(|(name, _)| name == collection)
                .and_then(|(_, grid)| super::attached_index(&node.src, *grid))
                .or_else(|| scope.cursor.indices.get(collection).copied())
                // Without a collection parent a standalone binding reads the first row.
                .or_else(|| node.bindings.iter().any(|binding| matches!(
                    &binding.kind, Kind::Collection { collection: source, .. } if source == collection
                )).then_some(0));
            if let Some(row) = index.and_then(|i| usize::try_from(i).ok()) {
                rows.insert(node.key, row);
            }
            for child in &node.children {
                collect_rows(child, collection, rows);
            }
        }
        let mut rows = HashMap::new();
        if let Some(tree) = self.tree.as_deref() {
            collect_rows(tree, collection, &mut rows);
        }
        draws
            .iter()
            .enumerate()
            .filter_map(|(index, draw)| {
                let key = key_hash(KEY_ROOT, draw.key.as_bytes());
                rows.get(&key).map(|row| (index, *row))
            })
            .collect()
    }

    /// Whether this label uses the current HUD value, directly or through other controls.
    pub fn text_derives_from(&self, key: &str, kind: crate::HudText, current: &str) -> bool {
        let Some(tree) = self.tree.as_deref() else {
            return false;
        };
        let hash = key_hash(KEY_ROOT, key.as_bytes());
        let Some((label, bits)) = label_source(tree, hash) else {
            return false;
        };
        if bits.unwrap_or(0) & u64::from(kind.source_bit()) != 0 && kind.holds(key) {
            return true;
        }
        let Some(input) = kind.binding() else {
            return false;
        };
        let Some(text) = label.src.prop("text").and_then(serde_json::Value::as_str) else {
            return false;
        };
        // Each property to explain, with the control whose bag holds it.
        let mut traced = vec![(hash, text)];
        let mut next = 0;
        while let Some(&(owner, property)) = traced.get(next) {
            next += 1;
            let Some(node) = super::reuse::find(tree, owner) else {
                continue;
            };
            for (index, binding) in node.bindings.iter().enumerate() {
                let (source, target, holder) = match &binding.kind {
                    Kind::Global { source, rename } => (source, rename, owner),
                    Kind::View { source, target, .. } => {
                        match node.memory.view_sources.get(&index) {
                            Some(Some(holder)) => (source, target, *holder),
                            _ => continue,
                        }
                    }
                    // Collection items answer these, not the controller's globals.
                    Kind::Collection { .. } | Kind::Details { .. } => continue,
                };
                // Without a target each property is written under its own name.
                let writes = match target.is_empty() {
                    true => source.properties().any(|name| name == property),
                    false => target == property,
                };
                if !writes {
                    continue;
                }
                // A global binding reads the controller directly. A latched target can still
                // hold an older value even when another binding has read the current title.
                if matches!(&binding.kind, Kind::Global { .. }) {
                    let applied = match source {
                        spec::Source::Simple(_) => node
                            .memory
                            .hud_inputs
                            .get(&index)
                            .is_some_and(|value| value == current),
                        spec::Source::Expression { .. } => matches!(node.own.get(property),
                            Some(Scalar::Text(value) | Scalar::LiteralText(value)) if value == current),
                    };
                    if applied && source.properties().any(|name| name == input) {
                        return true;
                    }
                    continue;
                }
                for name in source.properties() {
                    // An own view asks the controller only when the bag lacks this input.
                    if holder == owner && name == input && !node.own.contains_key(name) {
                        return true;
                    }
                    if !traced.contains(&(holder, name)) {
                        traced.push((holder, name));
                    }
                }
            }
        }
        false
    }
}

/// Numbers `control`'s subtree in tree order, gathering its names and bindings.
fn collect<'a>(
    control: &'a ResolvedControl,
    count: &mut usize,
    names: &mut HashMap<&'a str, Vec<usize>>,
    flows: &mut Vec<Flow>,
) {
    let owner = *count;
    *count += 1;
    names.entry(&control.name).or_default().push(owner);
    for binding in spec::parse(control, &mut Vec::new()) {
        let (source, from, target) = match binding.kind {
            Kind::Global { source, rename } => (source, String::new(), rename),
            Kind::View {
                source,
                target,
                control,
                ..
            } => (source, control, target),
            // Collection items answer these, not the controller's globals.
            Kind::Collection { .. } | Kind::Details { .. } => continue,
        };
        let reads: Vec<String> = source.properties().map(str::to_owned).collect();
        flows.push(Flow {
            owner,
            writes: if target.is_empty() {
                reads.clone()
            } else {
                vec![target]
            },
            reads,
            from: Some(from).filter(|name| !name.is_empty()),
        });
    }
    for child in &control.children {
        collect(child, count, names, flows);
    }
}
