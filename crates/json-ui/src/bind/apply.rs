//! Data binding for one control, as vanilla runs it: each binding runs when its
//! condition allows, the controller writes its properties into the bag, and
//! the written target reaches its component.

use serde_json::{Map, Value};

use super::bag::Bag;
use super::hud_inputs::Inputs;
use super::native::{self, Native};
use super::spec::{Binding, Condition, Kind, Source};
use super::state::Retained;
use super::{Binder, Scope};
use crate::predicate::{self, Scalar};
use crate::tree::ResolvedControl;

impl Binder<'_> {
    /// Run `control`'s non-view bindings on their schedules.
    pub(super) fn run_bindings(
        &self,
        control: &ResolvedControl,
        declaration: &super::declarations::Declaration,
        scope: &Scope,
        own: &mut Bag,
        native: &mut Native,
        memory: &mut Retained,
    ) {
        // Its own flag as it stood before this refresh, under its ancestors' visibility.
        let visible = declaration.uses_visibility && scope.shown && native.visible(control);
        // Bindings may not have run while ancestors hid it, so `seen` can miss that transition.
        let reopened = visible && memory.hidden;
        for (index, binding) in declaration.bindings.iter().enumerate() {
            if matches!(binding.kind, Kind::View { .. }) {
                continue;
            }
            let due = match binding.condition {
                Condition::None | Condition::Always => true,
                Condition::Visible | Condition::AlwaysWhenVisible => visible,
                Condition::VisibilityChanged => {
                    let changed =
                        reopened || memory.seen.get(&index).copied().unwrap_or(false) != visible;
                    memory.seen.insert(index, visible);
                    changed
                }
                Condition::Once if host_owned_text(control, binding) => true,
                Condition::Once => {
                    let waiting = binding
                        .collection()
                        .is_some_and(|name| scope.cursor.indices.get(name) == Some(&-1));
                    let due = !memory.once.contains(&index) && !waiting;
                    if due {
                        memory.once.insert(index);
                    }
                    due
                }
            };
            if due {
                self.run(control, binding, scope, own, native, memory);
            }
        }
    }

    fn run(
        &self,
        control: &ResolvedControl,
        binding: &Binding,
        scope: &Scope,
        own: &mut Bag,
        native: &mut Native,
        memory: &mut Retained,
    ) {
        match &binding.kind {
            Kind::Global { source, rename } => {
                let data = self.data;
                let index = controller_index(own);
                self.query(control, source, rename, (own, native, memory), |name| {
                    scope
                        .cursor
                        .items
                        .iter()
                        .rev()
                        .find_map(|(collection, index)| {
                            let key = scope
                                .cursor
                                .keys
                                .get(collection)
                                .map_or(collection.as_str(), String::as_str);
                            let item = data
                                .collections
                                .get(key)?
                                .get(usize::try_from(*index).ok()?)?;
                            item.controller_values
                                .get(name)
                                .cloned()
                                .map(|v| (v, Inputs::default()))
                        })
                        .or_else(|| {
                            data.global(index, name)
                                .map(|v| (v.clone(), Inputs::global(name, v)))
                        })
                });
            }
            Kind::Collection {
                source,
                rename,
                collection,
            } => {
                if collection.is_empty() {
                    return;
                }
                // Outside any item of that collection a control reads item 0.
                let index = scope.cursor.indices.get(collection).copied().unwrap_or(0);
                if index < 0 {
                    return;
                }
                let fallback = self.collection_key(collection, scope);
                let key = scope
                    .cursor
                    .keys
                    .get(collection)
                    .map_or(fallback.as_str(), String::as_str);
                let items = self.data.collections.get(key);
                let item = items.and_then(|items| items.get(index as usize));
                self.query(control, source, rename, (own, native, memory), |name| {
                    // The controller answers a collection's size itself.
                    if name == "#collection_total_items" {
                        return items
                            .map(|items| (Scalar::Int(items.len() as i64), Inputs::default()));
                    }
                    if let Some(global) = item.and_then(|item| item.global_bindings.get(name)) {
                        return self
                            .data
                            .global(None, global)
                            .map(|v| (v.clone(), Inputs::global(global, v)));
                    }
                    if let Some(item) = item {
                        return item
                            .values
                            .get(name)
                            .cloned()
                            .or_else(|| shows_item(name, item))
                            .map(|v| (v, Inputs::collection(collection, index as usize)));
                    }
                    self.data
                        .collection_defaults
                        .get(key)?
                        .get(name)
                        .map(|v| (v.clone(), Inputs::default()))
                });
                // The host draws a cell's own icon, which a stack key alone cannot name.
                if let Some(icon) = item.and_then(|item| item.values.get(ITEM_RENDERER_DATA))
                    && names_item_icon(control, source, rename)
                {
                    own.insert(ITEM_RENDERER_DATA.to_owned(), icon.clone());
                }
            }
            Kind::Details { collection, prefix } => details(collection, prefix, scope, own),
            Kind::View { .. } => {}
        }
    }

    /// Ask the controller for each property `source` reads, writing answers
    /// under the target, then apply the target through the binding's
    /// expression rewritten to read it.
    fn query(
        &self,
        control: &ResolvedControl,
        source: &Source,
        rename: &str,
        (own, native, memory): (&mut Bag, &mut Native, &mut Retained),
        answer: impl Fn(&str) -> Option<(Scalar, Inputs)>,
    ) {
        let strict = self.data.strict;
        for (rank, property) in source.properties().enumerate() {
            let target = if rename.is_empty() { property } else { rename };
            match answer(property) {
                Some((value, inputs)) => {
                    memory.write_inputs(target, inputs);
                    own.insert(target.to_owned(), value);
                }
                // A controller answers a visibility or checked flag, or an
                // expression operand, it does not know with `false`.
                None if strict
                    && (matches!(target, "#visible" | "#toggle_state")
                        || matches!(source, Source::Expression { .. })) =>
                {
                    // An unanswered toggle keeps its state, initially the authored default.
                    let checked = target == "#toggle_state"
                        && control.properties.get("toggle_default_state")
                            == Some(&Value::Bool(true));
                    memory.hud_inputs.remove(target);
                    own.insert(target.to_owned(), Scalar::Bool(checked));
                }
                None => {}
            }
            let value = match source {
                Source::Simple(_) => own.get(target).map_or(Value::Null, Scalar::to_json),
                Source::Expression { text, .. } => {
                    predicate::eval_rewritten(text, rank + 1, rename, &self.env, &BagScope(own))
                        .map_or(Value::Null, |value| value.to_json())
                }
            };
            native::apply(target, &value, control, own, native);
        }
    }
}

const ITEM_ID_AUX: &str = crate::vanilla::Binding::ItemIdAux.as_str();
const ITEM_RENDERER_DATA: &str = crate::vanilla::Binding::ItemRendererData.as_str();

/// The flag vanilla's item renderer bound to its visibility until it read `#item_renderer_data`.
/// An item cell always shows it: an empty one draws nothing, and hiding it would leave a binding
/// that runs only while visible unable to show the next item.
fn shows_item(name: &str, item: &super::CollectionItem) -> Option<Scalar> {
    (name == "#show_item" && item.values.contains_key(ITEM_ID_AUX)).then_some(Scalar::Bool(true))
}

/// Whether a binding tells an item renderer which stack to draw by its older key.
fn names_item_icon(control: &ResolvedControl, source: &Source, rename: &str) -> bool {
    matches!(source, Source::Simple(name) if name == ITEM_ID_AUX)
        && (rename.is_empty() || rename == ITEM_ID_AUX)
        && control.properties.get("renderer").and_then(Value::as_str)
            == Some(crate::vanilla::Renderer::InventoryItemRenderer.as_str())
}

/// A bag read as an expression's property scope.
pub(super) struct BagScope<'a>(pub(super) &'a Bag);

/// Native controller callbacks read an unsigned integral `#index` from the bag.
pub(super) fn controller_index(bag: &Bag) -> Option<usize> {
    bag.get("#index")?
        .as_number()
        .filter(|index| {
            index.is_finite()
                && *index >= 0.0
                && *index <= f64::from(u32::MAX)
                && index.fract() == 0.0
        })
        .map(|index| index as usize)
}

impl predicate::Bindings for BagScope<'_> {
    fn get(&self, name: &str) -> Option<Scalar> {
        self.0.get(name).cloned()
    }
}

/// `collection_details`: the named collection's item index and name, or every
/// enclosing collection's index as one object, under `#<prefix>_`.
fn details(collection: &str, prefix: &str, scope: &Scope, own: &mut Bag) {
    let prefix = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}_")
    };
    if collection.is_empty() {
        let mut map = Map::new();
        for (name, index) in &scope.cursor.items {
            map.entry(format!("{prefix}{name}"))
                .or_insert_with(|| Value::from(*index));
        }
        own.insert(
            format!("#{prefix}collections"),
            Scalar::Json(Value::Object(map)),
        );
        return;
    }
    let index = scope.cursor.indices.get(collection).copied().unwrap_or(0);
    own.insert(
        format!("#{prefix}collection_name"),
        Scalar::Text(collection.to_owned()),
    );
    own.insert(format!("#{prefix}collection_index"), Scalar::Int(index));
}

/// Bag values a widget component publishes when created, before any binding.
pub(super) fn widget_defaults(control: &ResolvedControl, own: &mut Bag) {
    if control.control_type.as_deref() == Some("selection_wheel") {
        // The native component's constructor publishes no hovered slice,
        // replacing the template's initial literal before controller writes.
        own.insert("#hover_slice".to_owned(), Scalar::Int(-1));
    }
    if control.control_type.as_deref() == Some("scroll_view") {
        own.entry("#scrollbar_hit_bottom".to_owned())
            .or_insert(Scalar::Bool(false));
        own.entry("#scrolled_to_end".to_owned())
            .or_insert(Scalar::Bool(true));
    }
    if control.control_type.as_deref() == Some("scrollbar_box") {
        own.insert("#is_scroll_bar_box".to_owned(), Scalar::Bool(true));
    }
    if control.control_type.as_deref() == Some("toggle") {
        // An authored `#toggle_state` is the toggle's starting state.
        let checked = control
            .properties
            .get("#toggle_state")
            .or_else(|| control.properties.get("toggle_default_state"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        own.entry("#toggle_state".to_owned())
            .or_insert(Scalar::Bool(checked));
    }
}

/// An edit box's content binding seeds the text vanilla's edit box then owns;
/// here the host owns that text, so the binding reads it every refresh. Vanilla's
/// `common.text_edit_box` binds it on the child label that draws `#item_name`.
fn host_owned_text(control: &ResolvedControl, binding: &Binding) -> bool {
    (control.control_type.as_deref() == Some("edit_box") || crate::label::is_editable(control))
        && matches!(&binding.kind, Kind::Global { rename, .. } | Kind::Collection { rename, .. } if rename == "#item_name")
}
