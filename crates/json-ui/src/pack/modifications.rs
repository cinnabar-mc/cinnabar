//! Array modifications accumulated across resource-pack layers.
//!
//! A higher pack replacing an array must not discard operations lower packs applied to it.
//! Operations are retained per canonical control path and array in pack order, replayed when
//! the array is replaced, and invalidated when the control they targeted is reset or replaced.

use serde_json::{Map, Value};

use super::canonical_target_key;
use crate::catalog::{AccumulatedModification, Catalog, RawControl, child_controls, split_key};

/// Invalidates saved modifications aimed at descendants of `target`.
pub(super) fn invalidate_descendants(catalog: &mut Catalog, namespace: &str, target: &str) {
    catalog.remove_accumulated_modifications(namespace, target, None, false);
}

/// Invalidates saved modifications for a reset definition and its descendants.
pub(super) fn invalidate_target(catalog: &mut Catalog, namespace: &str, target: &str) {
    catalog.remove_accumulated_modifications(namespace, target, None, true);
}

/// Invalidates saved static `controls` edits when `controls` becomes a variable reference.
pub(super) fn invalidate_variable_controls(catalog: &mut Catalog, namespace: &str, target: &str) {
    catalog.remove_accumulated_modifications(namespace, target, Some("controls"), true);
}

/// Invalidates saved modifications for children a parent operation removed or replaced.
pub(super) fn invalidate_children(
    catalog: &mut Catalog,
    namespace: &str,
    target: &str,
    children: &[String],
) {
    for child in children {
        let path = format!("{target}/{child}");
        catalog.remove_accumulated_modifications(namespace, &path, None, true);
    }
}

/// The array names a valid modification list targets, in first-seen order.
pub(super) fn target_arrays(items: &[Value]) -> Vec<String> {
    let mut arrays = Vec::new();
    for item in items.iter().filter_map(Value::as_object) {
        if let Some(array) = modification_array(item)
            && !arrays.contains(&array)
        {
            arrays.push(array);
        }
    }
    arrays
}

/// Replays modifications earlier layers applied to one array a higher layer just replaced.
pub(super) fn replay_replaced_modifications(
    catalog: &mut Catalog,
    namespace: &str,
    target: &str,
    array: &str,
) {
    let matching: Vec<Vec<Value>> = catalog
        .accumulated_modifications()
        .iter()
        .filter(|modification| {
            modification.namespace == namespace
                && modification.target == target
                && modification.array == array
        })
        .map(|modification| modification.items.clone())
        .collect();
    if matching.is_empty() {
        return;
    }
    let Some(control) = catalog.overlay_target(namespace, target) else {
        return;
    };
    let mut ignored = Vec::new();
    let mut affected = Vec::new();
    for items in matching {
        let (children, _) = apply_modifications(control, &items, &mut ignored);
        affected.extend(children);
    }
    invalidate_children(catalog, namespace, target, &affected);
}

fn modification_array(item: &Map<String, Value>) -> Option<String> {
    let mut array = native_string(item.get("array_name"));
    if array.is_empty() && item.get("control_name").and_then(Value::as_str).is_some() {
        array = "controls".to_owned();
    }
    let operation = native_string(item.get("operation"));
    (!array.is_empty() && OPERATIONS.contains(&operation.as_str())).then_some(array)
}

/// Records one layer's operations on each array, in order, for a later replacement to replay.
pub(super) fn record_modifications(
    catalog: &mut Catalog,
    namespace: &str,
    key: &str,
    items: &[Value],
) {
    let target = canonical_target_key(key);
    let mut arrays: Vec<(String, Vec<Value>)> = Vec::new();
    for item in items.iter().filter_map(Value::as_object) {
        let Some(array) = modification_array(item) else {
            continue;
        };
        let value = Value::Object(item.clone());
        if let Some(index) = arrays.iter().position(|(name, _)| *name == array) {
            arrays[index].1.push(value);
        } else {
            arrays.push((array, vec![value]));
        }
    }
    for (array, items) in arrays {
        catalog.push_accumulated_modification(AccumulatedModification {
            namespace: namespace.to_owned(),
            target: target.clone(),
            array,
            items,
        });
    }
}

/// An array a modification edits: its elements as they were before any
/// modification, and the current order of kept originals and inserted values.
struct Target {
    original: Vec<Value>,
    slots: Vec<Slot>,
}

#[derive(Clone)]
enum Slot {
    Original(usize),
    Inserted(Value),
}

/// Which element a modification names: a `control_name`, else a `where`/`target` value.
struct Condition<'a> {
    name: Option<&'a str>,
    value: Option<&'a Value>,
}

pub(super) fn apply_modifications(
    control: &mut RawControl,
    items: &[Value],
    diagnostics: &mut Vec<String>,
) -> (Vec<String>, Vec<Value>) {
    let label = control.name.clone();
    let mut targets: Vec<(String, Target)> = Vec::new();
    let mut affected = Vec::new();
    let mut applied = Vec::new();
    for item in items.iter().filter_map(Value::as_object) {
        let name = item.get("control_name").and_then(Value::as_str);
        let mut array = native_string(item.get("array_name"));
        if array.is_empty() && name.is_some() {
            array = "controls".to_owned();
        }
        let operation = native_string(item.get("operation"));
        let message = if array.is_empty() {
            Some("missing `array_name`".to_owned())
        } else if operation.is_empty() {
            Some("missing `operation`".to_owned())
        } else if !OPERATIONS.contains(&operation.as_str()) {
            Some(format!("invalid operation `{operation}`"))
        } else {
            None
        };
        if let Some(message) = message {
            diagnostics.push(format!("{label}: modification {message}"));
            continue;
        }
        let index = match targets.iter().position(|(key, _)| *key == array) {
            Some(index) => index,
            None => {
                let original = current_array(control, &array);
                let slots = (0..original.len()).map(Slot::Original).collect();
                targets.push((array.clone(), Target { original, slots }));
                targets.len() - 1
            }
        };
        let selected = Condition {
            name,
            value: item.get("where"),
        };
        let target = &mut targets[index].1;
        let mut notes = Vec::new();
        if let Err(message) = target.apply(
            &operation,
            &selected,
            item,
            &mut notes,
            array == "controls",
            &mut affected,
        ) {
            notes.push(message);
        } else {
            applied.push(Value::Object(item.clone()));
        }
        for message in notes {
            diagnostics.push(format!(
                "{label}: modification `{operation}` on `{array}`: {message}"
            ));
        }
    }
    for (array, target) in targets {
        let values: Vec<Value> = target
            .slots
            .into_iter()
            .map(|slot| match slot {
                Slot::Original(index) => target.original[index].clone(),
                Slot::Inserted(value) => value,
            })
            .collect();
        if array == "controls" {
            control.props.remove("controls");
            control.has_controls = true;
            control.children =
                child_controls(&control.owner_ns, &Value::Array(values), diagnostics);
        } else if values.is_empty() {
            control.props.insert(array, Value::Null);
        } else {
            control.props.insert(array, Value::Array(values));
        }
    }
    (affected, applied)
}

const OPERATIONS: [&str; 11] = [
    "insert_back",
    "insert_front",
    "insert_after",
    "insert_before",
    "move_back",
    "move_front",
    "move_after",
    "move_before",
    "swap",
    "remove",
    "replace",
];

/// Vanilla's JSON string read: text as is, bools and numbers spelled out, null empty.
fn native_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// A control's array before modifications; a non-array has no elements.
fn current_array(control: &RawControl, array: &str) -> Vec<Value> {
    if array == "controls" {
        if control.props.get("controls").is_some_and(Value::is_string) {
            return Vec::new();
        }
        return control.children.iter().map(RawControl::to_entry).collect();
    }
    match control.props.get(array) {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

impl Target {
    fn apply(
        &mut self,
        operation: &str,
        selected: &Condition,
        item: &Map<String, Value>,
        notes: &mut Vec<String>,
        is_controls: bool,
        affected: &mut Vec<String>,
    ) -> Result<(), String> {
        let value = item.get("value").filter(|value| !value.is_null());
        let values = || -> Result<Vec<Slot>, String> {
            match value {
                Some(Value::Array(items)) => {
                    Ok(items.iter().cloned().map(Slot::Inserted).collect())
                }
                Some(value) => Ok(vec![Slot::Inserted(value.clone())]),
                None => Err("missing `value`".to_owned()),
            }
        };
        match operation {
            "insert_back" => self.slots.extend(values()?),
            "insert_front" => {
                self.slots.splice(0..0, values()?);
            }
            "replace" => {
                let added = values()?;
                let at = self.slot_of(selected, notes)?;
                if is_controls {
                    self.note_affected(at, affected);
                }
                self.slots.splice(at..=at, added);
            }
            "insert_after" | "insert_before" => {
                let added = values()?;
                let at = self.slot_of(selected, notes)? + usize::from(operation == "insert_after");
                self.slots.splice(at..at, added);
            }
            "remove" => {
                let at = self.slot_of(selected, notes)?;
                if is_controls {
                    self.note_affected(at, affected);
                }
                self.slots.remove(at);
            }
            "move_front" | "move_back" => {
                let at = self.slot_of(selected, notes)?;
                let moved = self.slots.remove(at);
                let to = if operation == "move_front" {
                    0
                } else {
                    self.slots.len()
                };
                self.slots.insert(to, moved);
            }
            "move_after" | "move_before" | "swap" => {
                let target = match item.get("target_control").and_then(Value::as_str) {
                    Some(name) => Condition {
                        name: Some(name),
                        value: None,
                    },
                    None => Condition {
                        name: None,
                        value: item.get("target"),
                    },
                };
                let at = self.slot_of(selected, notes)?;
                let other = self.slot_of(&target, notes)?;
                if at == other {
                    return Ok(());
                }
                if operation == "swap" {
                    self.slots.swap(at, other);
                } else {
                    let moved = self.slots.remove(at);
                    let other = if other > at { other - 1 } else { other };
                    let to = other + usize::from(operation == "move_after");
                    self.slots.insert(to, moved);
                }
            }
            _ => return Err("invalid operation".to_owned()),
        }
        Ok(())
    }

    /// The current slot of the original element `condition` selects.
    fn slot_of(&self, condition: &Condition, notes: &mut Vec<String>) -> Result<usize, String> {
        let index = find_index(&self.original, condition, notes)?;
        self.slots
            .iter()
            .position(|slot| matches!(slot, Slot::Original(original) if *original == index))
            .ok_or_else(|| "selected element was already removed".to_owned())
    }

    /// The child name of a control entry about to be removed or replaced.
    fn note_affected(&self, at: usize, affected: &mut Vec<String>) {
        let value = match &self.slots[at] {
            Slot::Original(index) => self.original.get(*index),
            Slot::Inserted(value) => Some(value),
        };
        let Some(Value::Object(entry)) = value else {
            return;
        };
        if let Some((key, _)) = entry.iter().next() {
            affected.push(split_key(key).0);
        }
    }
}

/// A modification's target lookup over the original elements: a name matches an
/// object's first member key before `@`; an object condition matches when any
/// member is equal; an array condition when it contains the element; a missing
/// condition falls back to the first element, as does a scalar one.
fn find_index(
    original: &[Value],
    condition: &Condition,
    notes: &mut Vec<String>,
) -> Result<usize, String> {
    let found = if let Some(name) = condition.name.filter(|name| !name.is_empty()) {
        let found = original.iter().position(|element| {
            element
                .as_object()
                .and_then(|entry| entry.keys().next())
                .is_some_and(|key| key.split_once('@').map_or(key.as_str(), |(key, _)| key) == name)
        });
        return found.ok_or_else(|| format!("no element named `{name}`"));
    } else {
        match condition.value {
            None | Some(Value::Null) => {
                notes.push("missing condition; the first element is used".to_owned());
                (!original.is_empty()).then_some(0)
            }
            Some(Value::Array(candidates)) => original
                .iter()
                .position(|element| !element.is_null() && candidates.contains(element)),
            Some(Value::Object(pattern)) => original.iter().position(|element| {
                element.as_object().is_some_and(|entry| {
                    pattern
                        .iter()
                        .any(|(key, expected)| entry.get(key) == Some(expected))
                })
            }),
            Some(_) => (!original.is_empty()).then_some(0),
        }
    };
    found.ok_or_else(|| "condition matched nothing".to_owned())
}
