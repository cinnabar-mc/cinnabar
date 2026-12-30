//! Traces controller values through a tree's bindings.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use super::BindState;
use super::spec::{self, Kind};
use super::state::{KEY_ROOT, key_hash};
use crate::tree::ResolvedControl;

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

impl BindState {
    /// Match draws to boss rows, including labels fed by a view outside the collection.
    pub fn boss_bar_draws(&self, draws: &[crate::DrawNode]) -> Vec<(usize, usize)> {
        struct Rows<'a> {
            enclosing: Option<usize>,
            text: &'a [usize],
        }
        fn collect_rows<'a>(node: &'a super::Node, rows: &mut HashMap<u64, Rows<'a>>) {
            // The saved scope precedes this control's own collection attachment.
            let scope = &node.scope;
            let enclosing = scope
                .parent_collection
                .as_ref()
                .filter(|(name, _)| name == "boss_bars")
                .and_then(|(_, grid)| super::attached_index(&node.src, *grid))
                .or_else(|| scope.cursor.indices.get("boss_bars").copied())
                // A standalone binding reads row zero, even on a literal label.
                // Specific text sources take precedence when matching draws below.
                .or_else(|| {
                    node.bindings.iter().any(|binding| {
                        matches!(&binding.kind, Kind::Collection { collection, .. } if collection == "boss_bars")
                    }).then_some(0)
                })
                .and_then(|i| usize::try_from(i).ok());
            let sources = node
                .src
                .prop("text")
                .and_then(serde_json::Value::as_str)
                .and_then(|name| node.memory.hud_inputs.get(name))
                .map_or(&[][..], |inputs| inputs.boss_rows.as_slice());
            if enclosing.is_some() || !sources.is_empty() {
                rows.insert(
                    node.key,
                    Rows {
                        enclosing,
                        text: sources,
                    },
                );
            }
            for child in &node.children {
                collect_rows(child, rows);
            }
        }
        let mut rows = HashMap::new();
        if let Some(tree) = self.tree.as_deref() {
            collect_rows(tree, &mut rows);
        }
        let mut result = Vec::new();
        for (index, draw) in draws.iter().enumerate() {
            let key = key_hash(KEY_ROOT, draw.key.as_bytes());
            if let Some(&Rows {
                enclosing,
                text: sources,
            }) = rows.get(&key)
            {
                if !sources.is_empty() && matches!(draw.draw, crate::Draw::Text { .. }) {
                    result.extend(sources.iter().map(|&row| (index, row)));
                } else if let Some(row) = enclosing {
                    result.push((index, row));
                }
            }
        }
        result
    }

    /// Join the draws to their text sources with one walk of the bound controls.
    pub fn hud_text_draws(
        &self,
        draws: &[crate::DrawNode],
        kind: crate::HudText,
        current: &str,
    ) -> Vec<usize> {
        fn collect(
            node: &super::Node,
            kind: crate::HudText,
            current: &str,
            keys: &mut HashSet<u64>,
        ) {
            if label_inputs(node, kind)
                .is_some_and(|inputs| inputs.texts(kind).any(|text| text.as_ref() == current))
            {
                keys.insert(node.key);
            }
            for child in &node.children {
                collect(child, kind, current, keys);
            }
        }
        let mut keys = HashSet::new();
        if let Some(tree) = self.tree.as_deref() {
            collect(tree, kind, current, &mut keys);
        }
        draws
            .iter()
            .enumerate()
            .filter_map(|(index, draw)| {
                (matches!(&draw.draw, crate::Draw::Text { text, .. } if !text.is_empty())
                    && keys.contains(&key_hash(KEY_ROOT, draw.key.as_bytes())))
                .then_some(index)
            })
            .collect()
    }

    /// The nonempty texts that labels hold from the channel `kind`, in tree order. A binding can
    /// keep one after the controller moves to another.
    pub fn hud_texts(&self, kind: crate::HudText) -> Vec<Arc<str>> {
        fn collect(node: &super::Node, kind: crate::HudText, texts: &mut Vec<Arc<str>>) {
            for text in label_inputs(node, kind)
                .into_iter()
                .flat_map(|inputs| inputs.texts(kind))
            {
                if !texts.contains(text) {
                    texts.push(Arc::clone(text));
                }
            }
            for child in &node.children {
                collect(child, kind, texts);
            }
        }
        let mut texts = Vec::new();
        if let Some(tree) = self.tree.as_deref() {
            collect(tree, kind, &mut texts);
        }
        texts
    }
}

/// The sources of the text `label` draws, when the channel `kind` is among them.
fn label_inputs(label: &super::Node, kind: crate::HudText) -> Option<&super::hud_inputs::Inputs> {
    let text = label.src.prop("text").and_then(serde_json::Value::as_str)?;
    if text.starts_with('#') {
        return label.memory.hud_inputs.get(text);
    }
    label.scope.factory_text.as_deref().filter(|_| {
        label
            .src
            .prop(crate::hud::TEXT_SOURCE)
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|bits| bits & u64::from(kind.source_bit()) != 0)
    })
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
