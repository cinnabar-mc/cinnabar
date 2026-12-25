//! Traces controller values through a tree's bindings, without binding it.

use std::collections::{HashMap, HashSet};

use super::spec::{self, Kind};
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
