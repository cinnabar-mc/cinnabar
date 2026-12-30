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
    let hud = json_ui::resolve(catalog, "hud.hud_screen", &context).control?;
    // An ordinary factory placed by the pack takes priority over notification feeds
    // that also subscribe to chat items. Skip the application's own chat placements.
    if find_pack_factory(&hud, &|target, _| target == &default).is_some() {
        return None;
    }
    let panel = json_ui::resolve(catalog, "hud.chat_panel", &context).control;
    let mapped = |template: &ControlRef, factory: &Factory| {
        factory.control_name.is_none()
            && template != &default
            && catalog
                .lookup(&template.namespace, &template.name)
                .is_some()
    };
    if let Some(panel) = &panel
        && let Some((template, factory)) = find_pack_factory(panel, &mapped)
    {
        return find_pack_factory(panel, &|target, _| target == &default)
            .is_none()
            .then(|| (template.clone(), factory.variables.clone()));
    }
    // Outside the chat panel, require an inherited chat template. The same collection
    // also drives independent notification feeds, so reading it does not imply ownership.
    let (template, factory) = find_pack_factory(&hud, &|target, factory| {
        mapped(target, factory) && chat.contains(target)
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
            .filter(|(name, _)| !host_chat_setting(name))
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
            && let Some(mut control) = catalog
                .lookup(&reference.namespace, &reference.name)
                .cloned()
        {
            preserve_scoped_settings(catalog, &mut control, &mut pending, false);
            catalog.insert(control);
        }
    }
}

fn preserve_scoped_settings(
    catalog: &Catalog,
    control: &mut RawControl,
    pending: &mut Vec<ControlRef>,
    inline: bool,
) {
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
    keep_host_settings(&mut control.props);
    if let Some(rules) = control
        .props
        .get_mut("variables")
        .and_then(Value::as_array_mut)
    {
        for rule in rules.iter_mut().filter_map(Value::as_object_mut) {
            keep_host_settings(rule);
        }
    }
    apply_settings_vars(control, Some((catalog, inline)));
    for child in &mut control.children {
        preserve_scoped_settings(catalog, child, pending, true);
    }
}

/// Keeps saved font, spacing and background settings on overridden HUD chat rows.
pub(super) fn preserve_chat_settings_vars(control: &mut RawControl) {
    apply_settings_vars(control, None);
    for child in &mut control.children {
        preserve_chat_settings_vars(child);
    }
}

fn apply_settings_vars(control: &mut RawControl, scope: Option<(&Catalog, bool)>) {
    let set = |control: &mut RawControl, name: &str, value: &str| {
        if scope.is_none_or(|(catalog, inline)| {
            inherited_property(catalog, control, name, inline).is_some_and(Value::is_number)
        }) {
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
}

/// Reads the current literal without editing the definition other consumers inherit.
fn inherited_property<'a>(
    catalog: &'a Catalog,
    mut control: &'a RawControl,
    name: &str,
    mut inline: bool,
) -> Option<&'a Value> {
    let mut seen = BTreeSet::new();
    loop {
        if let Some(value) = control.props.get(name)
            && !(inline && value.is_null())
        {
            return Some(value);
        }
        let reference = ControlRef::parse(control.base.as_deref()?, &control.owner_ns);
        let reference = control.definition_scope.as_ref()?.reference(&reference);
        if !seen.insert(reference.clone()) {
            return None;
        }
        control = catalog.lookup(&reference.namespace, &reference.name)?;
        inline = false;
    }
}

fn host_chat_setting(name: &str) -> bool {
    matches!(
        name,
        "chat_item_lifetime"
            | "chat_font_type"
            | "chat_font_scale_factor"
            | "chat_line_spacing"
            | "chat_background_opacity"
    )
}

/// Keep a template declaration as a fallback when no HUD item supplies the setting.
fn keep_host_settings(props: &mut serde_json::Map<String, Value>) {
    let names: Vec<_> = props
        .keys()
        .filter(|key| key.strip_prefix('$').is_some_and(host_chat_setting))
        .cloned()
        .collect();
    for name in names {
        if let Some(value) = props.remove(&name) {
            props.entry(format!("{name}|default")).or_insert(value);
        }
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
