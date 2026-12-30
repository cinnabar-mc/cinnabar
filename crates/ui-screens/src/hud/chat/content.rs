//! Message definitions resolve independently of the protected chat shell.

use std::collections::{BTreeMap, BTreeSet};

use json_ui::{Catalog, ControlRef, ControlScope, Factory, RawControl, ResolvedControl};
use serde_json::Value;

use super::Rules;

type MessageFactory = (ControlRef, BTreeMap<String, Value>);

/// Finds a pack's message-row mapping before replacing its chat placement.
pub(super) fn factory_row(
    catalog: &Catalog,
    chat: &BTreeSet<ControlRef>,
) -> Option<MessageFactory> {
    let context = crate::menu_screens::retail_context();
    let default = ControlRef::new("hud", "chat_grid_item");
    let panel = json_ui::resolve(catalog, "hud.chat_panel", &context).control;
    let mapped = |template: &ControlRef, factory: &Factory| {
        factory.control_name.is_none()
            && template != &default
            && catalog
                .lookup(&template.namespace, &template.name)
                .is_some()
    };
    if let Some((template, factory)) = panel.as_ref().and_then(|panel| {
        panel
            .find(&|control| {
                message_factory(control).is_some_and(|(target, factory)| mapped(target, factory))
            })
            .and_then(message_factory)
    }) {
        return Some((template.clone(), factory.variables.clone()));
    }
    let hud = json_ui::resolve(catalog, "hud.hud_screen", &context).control?;
    // An ordinary factory placed by the pack takes priority over notification feeds
    // that also subscribe to chat items. Skip the application's own chat placements.
    if find_pack_factory(&hud, &|target, _| target == &default).is_some() {
        return None;
    }
    let (template, factory) = find_pack_factory(&hud, &|target, factory| {
        mapped(target, factory) && chat.contains(target)
    })
    .or_else(|| {
        find_pack_factory(&hud, &|target, factory| {
            mapped(target, factory)
                && standalone_chat_row(
                    catalog,
                    target,
                    &super::with_vars(context.clone(), &factory.variables),
                )
        })
    })?;
    Some((template.clone(), factory.variables.clone()))
}

fn message_factory(control: &ResolvedControl) -> Option<(&ControlRef, &Factory)> {
    let factory = control.factory.as_ref()?;
    if factory.name.as_deref() != Some("chat_item_factory") {
        return None;
    }
    let target = factory
        .control_name
        .as_ref()
        .or_else(|| factory.control_ids.get("chat_item"))?;
    Some((target, factory))
}

fn find_pack_factory<'a>(
    control: &'a ResolvedControl,
    matches: &impl Fn(&ControlRef, &Factory) -> bool,
) -> Option<(&'a ControlRef, &'a Factory)> {
    if control.base.as_ref().is_some_and(|base| {
        base.namespace == "hud" && matches!(base.name.as_str(), "java_chat" | "top_chat")
    }) {
        return None;
    }
    message_factory(control)
        .filter(|(target, factory)| matches(target, factory))
        .or_else(|| {
            control
                .children
                .iter()
                .find_map(|child| find_pack_factory(child, matches))
        })
}

/// A standalone message template reads the chat collection without per-item visibility rules.
fn standalone_chat_row(
    catalog: &Catalog,
    template: &ControlRef,
    context: &json_ui::Context,
) -> bool {
    let Some(row) = json_ui::resolve(catalog, &template.to_string(), context).control else {
        return false;
    };
    let reads_chat = |binding: &Value| {
        binding["binding_collection_name"] == "chat_text_grid"
            && binding["binding_name"] == "#chat_text"
    };
    let filters_item = |binding: &Value| {
        super::binding_target(binding) == Some("#visible")
            && matches!(
                binding["binding_type"].as_str(),
                Some("view" | "collection" | "collection_details")
            )
    };
    row.find(&|control| has_binding(control, reads_chat))
        .is_some()
        && row
            .find(&|control| has_binding(control, filters_item))
            .is_none()
}

fn has_binding(control: &ResolvedControl, predicate: impl Fn(&Value) -> bool) -> bool {
    control
        .properties
        .get("bindings")
        .and_then(Value::as_array)
        .is_some_and(|bindings| bindings.iter().any(predicate))
}

/// Retargets the built-in factory directly to the scoped row, keeping its namespace and variables.
pub(super) fn remap_factory(
    control: &mut RawControl,
    template: &ControlRef,
    vars: &BTreeMap<String, Value>,
) -> bool {
    if let Some(factory) = control
        .props
        .get_mut("factory")
        .and_then(Value::as_object_mut)
        && factory.get("name").and_then(Value::as_str) == Some("chat_item_factory")
        && let Some(item) = factory
            .get_mut("control_ids")
            .and_then(Value::as_object_mut)
            .and_then(|ids| ids.get_mut("chat_item"))
    {
        *item = Value::String(format!("chat_item@{template}"));
        // These settings come from each HUD factory item and take precedence over pack defaults.
        let captures = vars
            .iter()
            .map(|(name, value)| (name.trim_start_matches('$'), value))
            .filter(|(name, _)| {
                !matches!(
                    *name,
                    "chat_item_lifetime"
                        | "chat_font_type"
                        | "chat_font_scale_factor"
                        | "chat_line_spacing"
                        | "chat_background_opacity"
                )
            })
            .map(|(name, value)| (format!("${name}"), value.clone()))
            .collect::<Vec<_>>();
        if !captures.is_empty() {
            factory.insert(
                "factory_variables".to_owned(),
                Value::Array(
                    captures
                        .iter()
                        .map(|(name, _)| Value::String(name.clone()))
                        .collect(),
                ),
            );
            control.props.extend(captures);
        }
        return true;
    }
    control
        .children
        .iter_mut()
        .any(|child| remap_factory(child, template, vars))
}

/// Snapshots pack definitions before suppression and gives retained message roots
/// that scope. Shared template overrides then affect content without changing the shell.
pub(super) fn isolate(
    catalog: &mut Catalog,
    row: &mut Option<RawControl>,
    messages: &mut Option<RawControl>,
    mapped_row: bool,
) -> Option<ControlScope> {
    if row.is_none() && messages.is_none() && !mapped_row {
        return None;
    }
    let scope = catalog.scope_definitions();
    for control in row.iter_mut().chain(messages.iter_mut()) {
        scope.apply(control);
    }
    Some(scope)
}

/// Keeps filters from replaced placements on a row retaining the built-in child hierarchy.
/// Authored hierarchies and the shared snapshot keep their individual visibility rules.
pub(super) fn retain_fallback_filters(row: &mut RawControl, builtin: &RawControl, rules: &Rules) {
    if same_hierarchy(row, builtin) {
        rules.merge_into(row);
    }
}

/// Updates the mapped row's scoped definitions, including inherited children and grid cells.
pub(super) fn preserve_mapped_settings(
    catalog: &mut Catalog,
    scope: &ControlScope,
    template: &ControlRef,
) {
    let mut pending = vec![template.clone()];
    let mut seen = BTreeSet::new();
    while let Some(reference) = pending.pop() {
        let reference = scope.reference(&reference);
        if scope.contains_namespace(&reference.namespace)
            && seen.insert(reference.clone())
            && let Some(control) = catalog.lookup_mut(&reference.namespace, &reference.name)
        {
            setting_dependencies(control, &mut pending);
            preserve_chat_settings_vars(control, true);
        }
    }
}

fn setting_dependencies(control: &RawControl, pending: &mut Vec<ControlRef>) {
    for reference in [
        control.base.as_deref(),
        control
            .props
            .get("grid_item_template")
            .and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    {
        pending.push(ControlRef::parse(reference, &control.owner_ns));
    }
    for child in &control.children {
        setting_dependencies(child, pending);
    }
}

/// Keeps saved font, spacing and background settings on overridden HUD chat rows.
pub(super) fn preserve_chat_settings_vars(control: &mut RawControl, literals_only: bool) {
    let set = |control: &mut RawControl, name: &str, value: &str| {
        if !literals_only || control.props.get(name).is_some_and(Value::is_number) {
            control
                .props
                .insert(name.to_owned(), Value::String(value.to_owned()));
        }
    };
    if control.name == "chat_background" {
        set(control, "alpha", "$chat_background_opacity");
    }
    if control.name == "chat_text"
        || control.name == "chat_label"
        || control
            .base
            .as_deref()
            .is_some_and(|base| base.ends_with("chat_label"))
    {
        set(control, "font_scale_factor", "$chat_font_scale_factor");
        set(control, "line_padding", "(($chat_line_spacing - 1) - .001)");
    }
    for child in &mut control.children {
        preserve_chat_settings_vars(child, literals_only);
    }
}

/// Whether control names, inheritance and child placement still follow the built-in row.
fn same_hierarchy(control: &RawControl, builtin: &RawControl) -> bool {
    control.name == builtin.name
        && control.base == builtin.base
        && control.has_controls == builtin.has_controls
        && control.children.len() == builtin.children.len()
        && control
            .children
            .iter()
            .zip(&builtin.children)
            .all(|(child, original)| same_hierarchy(child, original))
}
