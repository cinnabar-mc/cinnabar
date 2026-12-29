//! A control evaluates `ignored` in the enclosing scope before applying its own `$` values
//! and `variables`. Properties, factories, children and base references on child keys
//! resolve in the resulting scope.

use serde_json::{Map, Value};

use crate::anim;
use crate::catalog::{Catalog, RawControl, child_controls, split_key};
use crate::env::{Env, evaluate, expand_key, substitute};
use crate::merge::{Layering, flatten_def, flatten_properties, inherit};
use crate::pack::texture;
use crate::tree::{ControlRef, Factory, ResolvedControl};

pub(crate) const MAX_DEPTH: usize = 256;
/// Property recording the `$vars` a factory's or grid's created controls see.
pub(crate) const FACTORY_SCOPE: &str = "factory_scope";
/// Captured aliases whose source cannot be inferred from the name.
pub(crate) const FACTORY_CHANNELS: &str = "__factory_text_channels";
/// A digest of [`FACTORY_SCOPE`], so equal scopes are recognised without comparing.
pub(crate) const FACTORY_SCOPE_KEY: &str = "factory_scope_key";
pub(crate) const MAX_NODES: usize = 200_000;

/// Drives resolution over one [`Catalog`], accumulating diagnostics.
pub struct Resolver<'a> {
    catalog: &'a Catalog,
    diagnostics: Vec<String>,
    nodes: usize,
    max_depth: usize,
    max_nodes: usize,
    /// The scope resolution started in; a factory records what it adds to it.
    root: Option<Env>,
}

impl<'a> Resolver<'a> {
    pub fn new(catalog: &'a Catalog) -> Self {
        Self {
            catalog,
            diagnostics: Vec::new(),
            nodes: 0,
            max_depth: MAX_DEPTH,
            max_nodes: MAX_NODES,
            root: None,
        }
    }

    /// Restricts resolution to a caller's smaller retained presentation budget.
    pub fn with_limits(mut self, depth: usize, nodes: usize) -> Self {
        self.max_depth = depth.clamp(1, MAX_DEPTH);
        self.max_nodes = nodes.clamp(1, MAX_NODES);
        self
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    /// Record a caller-level diagnostic.
    pub fn note(&mut self, message: String) {
        self.diagnostics.push(message);
    }

    pub fn into_diagnostics(self) -> Vec<String> {
        self.diagnostics
    }

    /// Resolve `namespace.name` under `root_env` (globals plus context flags).
    pub fn resolve(
        &mut self,
        namespace: &str,
        name: &str,
        root_env: &Env,
    ) -> Option<ResolvedControl> {
        if self.root.is_none() {
            self.root = Some(root_env.clone());
        }
        let (control, provenance) =
            flatten_def(self.catalog, namespace, name, &mut self.diagnostics)?;
        // An ignored definition creates nothing, whether a screen or a
        // factory's instance (a pack's title overlay gated on one title).
        if self.is_ignored(&control, root_env) {
            return None;
        }
        let env = self.build_env(root_env, &control.props);
        Some(self.resolve_with_env(&control, provenance, None, &env, 0))
    }

    /// Resolves a control reference held in an owner's variable, retaining that owner's scope.
    pub(crate) fn resolve_variable_content(
        &mut self,
        namespace: &str,
        name: &str,
        variable: &str,
        root_env: &Env,
    ) -> Option<ResolvedControl> {
        let (owner, _) = flatten_def(self.catalog, namespace, name, &mut self.diagnostics)?;
        if self.is_ignored(&owner, root_env) {
            return None;
        }
        self.root = Some(root_env.clone());
        let env = self.build_env(root_env, &owner.props);
        let content = evaluate(&Value::String(variable.to_owned()), &env);
        let reference = owner.reference(content.as_str()?);
        self.resolve(&reference.namespace, &reference.name, &env)
    }

    /// The root's `type` and substituted properties without resolving its
    /// children; `None` when the reference is unknown or ignored.
    pub(crate) fn resolve_root_properties(
        &mut self,
        namespace: &str,
        name: &str,
        root_env: &Env,
    ) -> Option<(Option<String>, std::collections::BTreeMap<String, Value>)> {
        let control = flatten_properties(self.catalog, namespace, name, &mut self.diagnostics)?;
        // As in `resolve_root`, `ignored` reads the scope before the control's own `$` values.
        if self.is_ignored(&control, root_env) {
            return None;
        }
        let env = self.build_env(root_env, &control.props);
        let mut missing = Vec::new();
        let control_type = control
            .props
            .get("type")
            .map(|value| substitute(value, &env, &mut missing))
            .and_then(value_string);
        let properties = build_properties(&control, &env, false, &mut missing, self.catalog);
        Some((control_type, properties))
    }

    fn resolve_with_env(
        &mut self,
        control: &RawControl,
        provenance: Option<ControlRef>,
        unresolved_base: Option<String>,
        env: &Env,
        depth: usize,
    ) -> ResolvedControl {
        self.nodes += 1;
        let mut missing = Vec::new();
        let control_type = control
            .props
            .get("type")
            .map(|value| evaluate(value, env))
            .and_then(value_string);
        let (factory, control_ids_consumed) =
            self.extract_factory(control, control_type.as_deref(), env);
        let mut properties = build_properties(
            control,
            env,
            control_ids_consumed,
            &mut missing,
            self.catalog,
        );
        self.resolve_anims(&mut properties, env, control);
        // A grid's items and a `control_name` template resolve in this scope;
        // `control_ids` creations see only their own and captured variables.
        let template = factory
            .as_ref()
            .is_some_and(|factory| factory.control_name.is_some());
        let inherit = template || properties.contains_key("grid_item_template");
        let mut captured = if inherit {
            env.above(&self.root.clone().unwrap_or_default())
        } else {
            crate::FactoryVars::default()
        };
        if let Some(factory) = factory.as_ref().filter(|f| f.control_name.is_none()) {
            env.capture_channels(&mut captured, factory);
        }
        if inherit || !captured.channels.is_empty() {
            let scope = Value::Object(captured.values.into_iter().collect());
            let key = scope_key(&scope, &captured.channels);
            if !captured.channels.is_empty() {
                properties.insert(
                    FACTORY_CHANNELS.to_owned(),
                    Value::Object(captured.channels),
                );
            }
            properties.insert(FACTORY_SCOPE.to_owned(), scope);
            properties.insert(FACTORY_SCOPE_KEY.to_owned(), Value::String(key));
        }
        if !missing.is_empty() {
            missing.sort();
            missing.dedup();
            self.diagnostics.push(format!(
                "{}.{}: unresolved $vars: {}",
                control.owner_ns,
                control.name,
                missing.join(", ")
            ));
        }
        let children = self.resolve_children(control, env, depth);
        ResolvedControl {
            name: control.name.clone(),
            control_type,
            base: provenance,
            unresolved_base,
            properties: properties.into(),
            children,
            factory,
        }
    }

    /// Link the control's animation references (named or inline, in the
    /// animated properties and `anims`) into its graph; a referencing property
    /// takes the animation's initial value, as the factory sets it.
    fn resolve_anims(
        &self,
        properties: &mut std::collections::BTreeMap<String, Value>,
        env: &Env,
        control: &RawControl,
    ) {
        properties.remove(anim::GRAPH_KEY);
        let catalog = self.catalog;
        let owner_ns = &control.owner_ns;
        let mut load = |target: &ControlRef| {
            let (def, _) = flatten_def(catalog, &target.namespace, &target.name, &mut Vec::new())?;
            // A referenced animation's own `$` declarations scope its values.
            let scope = Resolver::new(catalog).build_env(env, &def.props);
            match substitute(&Value::Object(def.props), &scope, &mut Vec::new()) {
                Value::Object(props) => Some((props, def.owner_ns)),
                _ => None,
            }
        };
        let reference = |text: &str, namespace: &str| control.reference_in(text, namespace);
        let mut builder = anim::GraphBuilder::new(&mut load, &reference);
        for key in anim::ANIMATED_PROPERTIES {
            let Some(value) = properties.get(key).cloned() else {
                continue;
            };
            match builder.add_head(&value, owner_ns) {
                Some(Some(initial)) => {
                    properties.insert(key.to_owned(), initial);
                }
                Some(None) => {
                    properties.remove(key);
                }
                // An unknown reference leaves the property at its default.
                None if value.as_str().is_some_and(|text| text.starts_with('@')) => {
                    properties.remove(key);
                }
                None => {}
            }
        }
        let anims = match properties.remove("anims") {
            Some(Value::Array(items)) => items,
            Some(single @ (Value::String(_) | Value::Object(_))) => vec![single],
            _ => Vec::new(),
        };
        for item in &anims {
            builder.add_head(item, owner_ns);
        }
        if let Some(graph) = builder.finish()
            && let Ok(value) = serde_json::to_value(graph)
        {
            properties.insert(anim::GRAPH_KEY.to_owned(), value);
        }
    }

    fn resolve_children(
        &mut self,
        control: &RawControl,
        env: &Env,
        depth: usize,
    ) -> Vec<ResolvedControl> {
        if depth >= self.max_depth || self.nodes >= self.max_nodes {
            if depth >= self.max_depth {
                self.diagnostics.push(format!(
                    "{}.{}: max depth reached",
                    control.owner_ns, control.name
                ));
            }
            return Vec::new();
        }
        // A `$var` child list (`"controls": "$button_contents"`) is read here, its
        // entries left for each child's own scope; it replaces the static list
        // even when it resolves to nothing.
        let dynamic = match control.props.get("controls") {
            Some(reference @ Value::String(_)) => Some(match evaluate(reference, env) {
                value @ Value::Array(_) => {
                    child_controls(&control.owner_ns, &value, &mut self.diagnostics)
                }
                _ => Vec::new(),
            }),
            _ => None,
        };
        let children = dynamic.as_ref().unwrap_or(&control.children);
        let mut resolved = Vec::new();
        for child in children {
            if self.nodes >= self.max_nodes {
                self.diagnostics.push(format!(
                    "{}.{}: node budget exhausted",
                    control.owner_ns, control.name
                ));
                break;
            }
            let mut scoped_child;
            let child = if child.definition_scope.is_none() && control.definition_scope.is_some() {
                scoped_child = child.clone();
                scoped_child.definition_scope = control.definition_scope.clone();
                &scoped_child
            } else {
                child
            };
            let expanded = expand_child_key(child, env);
            let child = expanded.as_ref().unwrap_or(child);
            let (mut working, provenance, unresolved) = self.resolve_child_base(child);
            if child.base.is_none() {
                working.name = crate::catalog::unqualified(&child.name).to_owned();
            }
            // `ignored` reads the enclosing scope only: the vanilla client
            // evaluates it before the control's own `$` declarations apply.
            if self.is_ignored(&working, env) {
                continue;
            }
            let child_env = self.build_env(env, &working.props);
            resolved.push(self.resolve_with_env(
                &working,
                provenance,
                unresolved,
                &child_env,
                depth + 1,
            ));
        }
        resolved
    }

    /// `ignored`, evaluated in the enclosing scope: a bool or integer decides; a
    /// string (an unset `$var`, literal text) keeps the control, as does an
    /// expression that needs runtime bindings.
    fn is_ignored(&mut self, control: &RawControl, env: &Env) -> bool {
        let Some(raw) = control.props.get("ignored") else {
            return false;
        };
        match evaluate(raw, env) {
            Value::Bool(flag) => flag,
            Value::Number(number) => {
                number.as_i64().is_some_and(|value| value != 0)
                    || number.as_u64().is_some_and(|value| value != 0)
            }
            Value::String(expression) if expression.starts_with('(') => {
                self.diagnostics.push(format!(
                    "{}.{}: undecidable `ignored` `{}` ({} bytes); keeping",
                    control.owner_ns,
                    control.name,
                    clipped(&expression),
                    expression.len()
                ));
                false
            }
            _ => false,
        }
    }

    /// Resolve an expanded child's `@base` and merge it under the child.
    fn resolve_child_base(
        &mut self,
        child: &RawControl,
    ) -> (RawControl, Option<ControlRef>, Option<String>) {
        let Some(reference) = &child.base else {
            return (child.clone(), None, None);
        };
        // The base's leading variable is unset.
        if reference.starts_with('$') {
            let mut cleared = child.clone();
            cleared.base = None;
            return (cleared, None, Some(reference.clone()));
        }
        let base_ref = child.reference(reference);
        match flatten_def(
            self.catalog,
            &base_ref.namespace,
            &base_ref.name,
            &mut self.diagnostics,
        ) {
            Some((base_control, _)) => {
                let mut working = inherit(&base_control, child, Layering::Inline);
                working.base = None;
                (working, Some(base_ref), None)
            }
            None => {
                self.diagnostics.push(format!(
                    "{}.{}: base {base_ref} not found",
                    child.owner_ns, child.name
                ));
                let mut cleared = child.clone();
                cleared.base = None;
                (cleared, Some(base_ref), Some(reference.clone()))
            }
        }
    }

    /// The control's frame over `parent`: its `$` declarations in name order,
    /// each evaluated as it is declared, then its selected `variables` blocks.
    fn build_env(&mut self, parent: &Env, props: &Map<String, Value>) -> Env {
        let mut env = parent.child();
        for (key, value) in props {
            if let Some(name) = key.strip_prefix('$') {
                let channels = env.text_channels(value);
                env.declare(name.to_owned(), evaluate(value, &env), channels);
            }
        }
        if let Some(blocks) = props.get("variables") {
            match evaluate(blocks, &env) {
                Value::Array(blocks) => {
                    for block in blocks.iter().filter_map(Value::as_object) {
                        self.apply_block(block, &mut env);
                    }
                }
                Value::Object(block) => self.apply_block(&block, &mut env),
                _ => {}
            }
        }
        env.settle()
    }

    /// One `variables` block: `requires` selects it by the vanilla typed rules
    /// (a nonzero number, a nonempty string, a nonempty array or object; missing
    /// or null never), and its `$` members then follow `$` references.
    fn apply_block(&mut self, block: &Map<String, Value>, env: &mut Env) {
        let raw = block.get("requires").unwrap_or(&Value::Null);
        let selected = match evaluate(raw, env) {
            Value::Null => false,
            Value::Bool(flag) => flag,
            Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
            // Lenient: a condition that needs runtime bindings selects nothing.
            Value::String(text) if text.starts_with('(') => false,
            Value::String(text) => !text.is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Object(map) => !map.is_empty(),
        };
        if !selected {
            return;
        }
        for (key, value) in block {
            let Some(name) = key.strip_prefix('$') else {
                continue;
            };
            let mut channels = env.text_channels(value);
            let mut value = value.clone();
            for _ in 0..MAX_BLOCK_HOPS {
                if !value.as_str().is_some_and(|text| text.starts_with('$')) {
                    break;
                }
                let next = evaluate(&value, env);
                if next == value {
                    break;
                }
                channels |= env.text_channels(&next);
                value = next;
            }
            env.declare(name.to_owned(), value, channels);
        }
    }

    /// The factory a control declares: a `type: "factory"` control naming a
    /// `control_name` or `control_ids` is its own factory, else an object-valued
    /// `factory` (possibly a `$var`) is. `true` when the control's own
    /// `control_ids` were consumed.
    fn extract_factory(
        &mut self,
        control: &RawControl,
        control_type: Option<&str>,
        env: &Env,
    ) -> (Option<Factory>, bool) {
        if control_type == Some("factory") {
            let names = |key: &str| {
                control
                    .props
                    .get(key)
                    .is_some_and(|value| !evaluate(value, env).is_null())
            };
            if names("control_name") || names("control_ids") {
                let name = Some(control.name.clone());
                let factory = self.factory_from(&control.props, name, control, env);
                return (Some(factory), true);
            }
        }
        if let Some(spec) = control.props.get("factory")
            && let Value::Object(spec) = evaluate(spec, env)
        {
            return (Some(self.factory_from(&spec, None, control, env)), false);
        }
        (None, false)
    }

    /// A factory's declaration, each field evaluated in the declaring scope.
    fn factory_from(
        &mut self,
        fields: &Map<String, Value>,
        name: Option<String>,
        control: &RawControl,
        env: &Env,
    ) -> Factory {
        let owner = &control.owner_ns;
        let field = |key: &str| fields.get(key).map(|value| evaluate(value, env));
        let name = name.or_else(|| field("name").and_then(value_string));
        if name.as_deref().is_none_or(str::is_empty) {
            self.diagnostics
                .push(format!("{owner}: factory name should not be empty"));
        }
        let mut factory = Factory {
            name: name.filter(|name| !name.is_empty()),
            ..Factory::default()
        };
        // A `control_name` template takes priority; `control_ids` then go unread.
        match field("control_name").and_then(value_string) {
            Some(reference) if !reference.is_empty() => {
                factory.control_name = Some(control.reference(&reference));
            }
            _ => {
                if let Some(Value::Object(entries)) = field("control_ids") {
                    for (role, reference) in entries {
                        let Some(reference) = value_string(evaluate(&reference, env)) else {
                            continue;
                        };
                        if let Some((instance, _)) = reference.split_once('@')
                            && !instance.is_empty()
                        {
                            factory
                                .instance_names
                                .insert(role.clone(), instance.to_owned());
                        }
                        factory
                            .control_ids
                            .insert(role, control.reference(&reference));
                    }
                }
            }
        }
        if let Some(Value::Array(names)) = field("factory_variables") {
            for name in names.iter().filter_map(Value::as_str) {
                let key = name.strip_prefix('$').unwrap_or(name).to_owned();
                factory
                    .variables
                    .insert(key, evaluate(&Value::from(name), env));
            }
        }
        match field("max_children_size").as_ref().and_then(Value::as_i64) {
            Some(max) if max < 0 => self
                .diagnostics
                .push(format!("{owner}: negative factory max_children_size {max}")),
            // Zero means unlimited.
            Some(max) if max > 0 => factory.max_children_size = usize::try_from(max).ok(),
            _ => {}
        }
        factory.insert_front =
            field("insert_location").and_then(value_string).as_deref() == Some("front");
        factory
    }
}

/// Most times a `variables` block value may follow a `$` reference.
const MAX_BLOCK_HOPS: usize = 8;

/// A stable digest of a scope's serialized vars.
fn scope_key(scope: &Value, channels: &Map<String, Value>) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&(scope, channels))
        .unwrap_or_default()
        .hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The control's substituted properties; a paint transform survives only in catalogs that
/// opt into it.
fn build_properties(
    control: &RawControl,
    env: &Env,
    control_ids_consumed: bool,
    missing: &mut Vec<String>,
    catalog: &Catalog,
) -> std::collections::BTreeMap<String, Value> {
    let mut properties = std::collections::BTreeMap::new();
    for (key, value) in &control.props {
        if key.starts_with('$') || is_reserved(key) || texture::is_layer_key(key) {
            continue;
        }
        if control_ids_consumed && key == "control_ids" {
            continue;
        }
        if matches!(
            key.as_str(),
            FACTORY_CHANNELS
                | crate::hud::TEXT_SOURCE
                | crate::hud::CHILD_TEXT_SOURCES
                | crate::hud::BAG_TEXT_SOURCES
        ) {
            continue;
        }
        if matches!(key.as_str(), "property_bag" | "property_bag_for_children")
            && let Some(bag) = value.as_object().or_else(|| {
                // Structured variables are evaluated member by member during substitution.
                env.get(value.as_str()?.strip_prefix('$')?)?.as_object()
            })
        {
            let sources: serde_json::Map<_, _> = bag
                .iter()
                .filter_map(|(name, raw)| {
                    let bits = env.text_channels(raw);
                    (bits != 0).then(|| (name.clone(), Value::from(bits)))
                })
                .collect();
            if !sources.is_empty() {
                properties.insert(
                    if key == "property_bag" {
                        crate::hud::BAG_TEXT_SOURCES
                    } else {
                        crate::hud::CHILD_TEXT_SOURCES
                    }
                    .to_owned(),
                    Value::Object(sources),
                );
            }
        }
        if key == "text" {
            let channels = env.text_channels(value);
            if channels != 0 {
                properties.insert(crate::hud::TEXT_SOURCE.to_owned(), Value::from(channels));
            }
        }
        properties.insert(key.clone(), substitute(value, env, missing));
    }
    if let Some(value) = texture::selected(&control.props) {
        let value = substitute(value, env, missing);
        properties.insert(texture::PROPERTY.to_owned(), value);
    }
    if control.definition_scope.is_some()
        && let Some(template) = properties.get("grid_item_template").and_then(Value::as_str)
        && !template.is_empty()
    {
        let template = control.reference(template).to_string();
        properties.insert("grid_item_template".to_owned(), Value::String(template));
    }
    if !catalog.paint_transforms() {
        properties.remove(crate::transform::TRANSFORM_PROPERTY);
        properties.remove(crate::position::PROPERTY);
        properties.remove(crate::filter::FILTER_PROPERTY);
        for property in crate::scrollbar::PROPERTIES {
            properties.remove(property);
        }
    }
    properties
}

fn is_reserved(key: &str) -> bool {
    matches!(
        key,
        "type" | "ignored" | "variables" | "factory" | "controls"
    )
}

/// A diagnostic-sized prefix of server-supplied text.
fn clipped(text: &str) -> &str {
    let mut end = text.len().min(80);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn value_string(value: Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

/// `child` with the `$vars` in its key read from the enclosing scope and the result split
/// into name and base again; `None` when the key has none.
fn expand_child_key(child: &RawControl, env: &Env) -> Option<RawControl> {
    let has_variable = |text: &str| text.contains('$');
    if !has_variable(&child.name) && !child.base.as_deref().is_some_and(has_variable) {
        return None;
    }
    let (name, base) = split_key(&expand_key(&child.key(), env));
    let mut expanded = child.clone();
    expanded.name = name;
    expanded.base = base.filter(|base| !base.is_empty());
    // A variable holding a whole `@ns.control` key names its instance after the control.
    if child.base.is_none()
        && expanded.name.is_empty()
        && let Some(base) = &expanded.base
    {
        expanded.name = child.reference(base).name;
    }
    Some(expanded)
}

#[cfg(test)]
mod tests {
    use crate::{Catalog, Context, resolve};

    #[test]
    fn variable_child_key_keeps_named_inheritance_and_inline_overrides() {
        let mut catalog = Catalog::default();
        catalog.overlay_text(
            "ui/a.json",
            r##"{ "namespace": "a",
                "button": { "type": "button", "size": [36, 36],
                    "$caption|default": "Base",
                    "controls": [
                        { "border": { "type": "image", "texture": "blue" } },
                        { "label": { "type": "label", "text": "$caption" } } ] },
                "root": { "type": "panel", "$button_control": "chosen@a.button",
                    "controls": [
                        { "$button_control": { "size": [50, 60], "$caption": "Join" } } ] } }"##,
        );
        let resolved = resolve(&catalog, "a.root", &Context::empty());
        assert!(
            resolved.diagnostics.is_empty(),
            "{:?}",
            resolved.diagnostics
        );
        let root = resolved.control.unwrap();
        let button = root.child("chosen").expect("the authored instance name");
        assert_eq!(button.control_type.as_deref(), Some("button"));
        assert_eq!(button.properties["size"], serde_json::json!([50, 60]));
        assert_eq!(
            button.child("border").unwrap().properties["texture"],
            "blue"
        );
        assert_eq!(button.child("label").unwrap().properties["text"], "Join");
    }

    // A control's own `$` declarations do not decide its `ignored`.
    #[test]
    fn ignored_reads_the_enclosing_scope() {
        let mut catalog = Catalog::default();
        catalog.overlay_text(
            "ui/a.json",
            r#"{ "namespace": "n", "root": { "type": "panel", "$touch_mode|default": false,
                "controls": [
                    { "touch": { "type": "panel", "ignored": "(not $touch_mode)", "$touch_mode": true } },
                    { "mouse": { "type": "panel", "ignored": "$touch_mode" } } ] } }"#,
        );
        let root = resolve(&catalog, "n.root", &Context::empty())
            .control
            .unwrap();
        let names: Vec<_> = root
            .children
            .iter()
            .map(|child| child.name.as_str())
            .collect();
        assert_eq!(names, ["mouse"]);
    }

    fn names(catalog: &Catalog, reference: &str) -> Vec<String> {
        let root = resolve(catalog, reference, &Context::empty())
            .control
            .unwrap();
        root.children
            .iter()
            .map(|child| child.name.clone())
            .collect()
    }

    // A derived `controls`, even an empty dynamic one, replaces the base's children.
    #[test]
    fn derived_controls_replace_the_base_children() {
        let mut catalog = Catalog::default();
        catalog.overlay_text(
            "ui/a.json",
            r#"{ "namespace": "a",
                "base": { "type": "panel", "controls": [ { "old": { "type": "panel" } } ] },
                "derived@a.base": { "controls": [ { "new": { "type": "panel" } } ] },
                "dynamic@a.base": { "$children": [], "controls": "$children" },
                "inline": { "type": "panel", "controls": [ { "x@a.base": { "controls": [] } } ] } }"#,
        );
        assert_eq!(names(&catalog, "a.derived"), ["new"]);
        assert!(names(&catalog, "a.dynamic").is_empty());
        let inline = resolve(&catalog, "a.inline", &Context::empty())
            .control
            .unwrap();
        assert!(inline.children[0].children.is_empty());
    }
    #[test]
    fn wide_sibling_lists_obey_the_shared_node_budget() {
        use super::{Env, MAX_NODES, RawControl, Resolver};
        let catalog = Catalog::default();
        let mut resolver = Resolver::new(&catalog);
        let leaf = RawControl {
            owner_ns: "a".into(),
            definition_scope: None,
            name: "leaf".into(),
            base: None,
            props: serde_json::Map::new(),
            children: Vec::new(),
            has_controls: false,
        };
        let root = RawControl {
            name: "root".into(),
            children: vec![leaf.clone(); MAX_NODES + 1],
            ..leaf
        };
        let resolved = resolver.resolve_with_env(&root, None, None, &Env::new(), 0);
        assert_eq!(resolved.children.len(), MAX_NODES - 1);
        assert!(
            resolver
                .diagnostics()
                .iter()
                .any(|note| note.contains("node budget"))
        );
    }
}
