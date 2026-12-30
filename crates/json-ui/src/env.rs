//! Variable scopes and value evaluation as the vanilla client performs them.
//! Each control pushes a
//! frame of its `$` declarations over its parent's; names are exact, with the
//! `$` dropped. A lookup takes the nearest frame holding the name, and only when
//! no frame does, the nearest holding `name|default`.

use std::{borrow::Cow, collections::BTreeMap, sync::Arc};

use serde_json::Value;

use crate::{hud::HudText, predicate::Operand};

/// A stack of variable frames, cheap to clone and extend.
#[derive(Clone, Debug, Default)]
pub struct Env {
    top: Option<Arc<Frame>>,
}

#[derive(Clone, Debug, Default)]
struct Frame {
    vars: BTreeMap<String, Variable>,
    parent: Option<Arc<Frame>>,
}

/// A factory text keeps its channel when a pack passes it through local variables.
#[derive(Clone, Debug)]
struct Variable {
    value: Value,
    channels: u8,
}

/// Values supplied to a factory prototype, with the channels of captured aliases.
#[derive(Clone, Debug, Default)]
pub struct FactoryVars {
    pub values: BTreeMap<String, Value>,
    pub(crate) channels: serde_json::Map<String, Value>,
}

impl FactoryVars {
    /// An item's own variable replaces inherited metadata. A whitelisted capture
    /// overrides the item and keeps the channels of its declaration.
    pub(crate) fn extend(
        &mut self,
        extra: &BTreeMap<String, Value>,
        factory: Option<&crate::tree::Factory>,
    ) {
        for (name, value) in extra {
            let key = name.trim_start_matches('$');
            if !factory.is_some_and(|f| f.variables.contains_key(key)) {
                self.channels.remove(key);
            }
            self.values.insert(name.clone(), value.clone());
        }
    }

    pub(crate) fn install(self, env: &mut Env) {
        for (name, value) in self.values {
            let name = name.trim_start_matches('$');
            if let Some(bits) = self
                .channels
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|bits| u8::try_from(bits).ok())
            {
                env.declare(name.to_owned(), value, bits);
            } else {
                env.set(name, value);
            }
        }
    }
}

impl Env {
    pub fn new() -> Self {
        Self::default()
    }

    /// The nearest concrete `name`, else the nearest `name|default`; a `null`
    /// value counts as unset.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.variable(name).map(|var| &var.value)
    }

    fn variable(&self, name: &str) -> Option<&Variable> {
        self.find(name, |value| !value.is_null())
            .or_else(|| self.find_default(name))
    }

    /// Keep the channels used by a label even after resolution folds its expression.
    pub(crate) fn text_channels(&self, raw: &Value) -> u8 {
        let Some(text) = raw.as_str() else { return 0 };
        let channels = |name: &str| self.variable(name).map_or(0, |var| var.channels);
        if let Some(name) = text.strip_prefix('$') {
            return channels(name);
        }
        let mut bits = 0;
        if text.starts_with('(') && text.contains('$') {
            crate::predicate::visit_variables(text, |name| bits |= channels(name));
        }
        bits
    }

    /// The text `$name` contributes to a control key: the nearest concrete string (other
    /// concrete types are passed over), else the nearest default, where a bool is spelled
    /// out and a number or structure is empty.
    fn key_text(&self, name: &str) -> Option<&str> {
        self.find(name, Value::is_string)
            .or_else(|| self.find_default(name))
            .map(|var| match &var.value {
                Value::String(text) => text.as_str(),
                Value::Bool(true) => "true",
                Value::Bool(false) => "false",
                _ => "",
            })
    }

    fn find_default(&self, name: &str) -> Option<&Variable> {
        self.find(&format!("{name}|default"), |value| !value.is_null())
    }

    fn find(&self, key: &str, accept: impl Fn(&Value) -> bool) -> Option<&Variable> {
        let mut frame = self.top.as_deref();
        while let Some(current) = frame {
            if let Some(value) = current.vars.get(key).filter(|var| accept(&var.value)) {
                return Some(value);
            }
            frame = current.parent.as_deref();
        }
        None
    }

    /// Set `name` (without `$`, any `|default` suffix kept) in the top frame.
    pub fn set(&mut self, name: impl Into<String>, value: Value) {
        let name = name.into();
        let channels = Self::implicit_channels(&name);
        self.declare(name, value, channels);
    }

    fn implicit_channels(name: &str) -> u8 {
        match name {
            "title_text" => HudText::Title.source_bit(),
            "subtitle_text" => HudText::Subtitle.source_bit(),
            "actionbar_text" => HudText::ActionBar.source_bit(),
            _ => 0,
        }
    }

    pub(crate) fn declare(&mut self, name: String, value: Value, channels: u8) {
        let top = self.top.get_or_insert_with(Arc::default);
        Arc::make_mut(top)
            .vars
            .insert(name, Variable { value, channels });
    }

    /// A new, empty frame over this scope, for one control's declarations.
    pub(crate) fn child(&self) -> Env {
        Env {
            top: Some(Arc::new(Frame {
                vars: BTreeMap::new(),
                parent: self.top.clone(),
            })),
        }
    }

    /// Drop the top frame when it declared nothing, sharing the parent's.
    pub(crate) fn settle(self) -> Env {
        match &self.top {
            Some(top) if top.vars.is_empty() => Env {
                top: top.parent.clone(),
            },
            _ => self,
        }
    }

    /// The values themselves travel in Factory::variables. Preserve the source
    /// of each captured alias, including a literal shadowing a built-in name.
    pub(crate) fn capture_channels(&self, vars: &mut FactoryVars, factory: &crate::tree::Factory) {
        for name in factory.variables.keys() {
            let bits = self.variable(name).map_or(0, |var| var.channels);
            if bits != Self::implicit_channels(name) {
                vars.channels.insert(name.clone(), Value::from(bits));
            }
        }
    }

    /// Every variable in frames above `root`, nearest first per name.
    pub(crate) fn above(&self, root: &Env) -> FactoryVars {
        let stop = root.top.as_ref().map(Arc::as_ptr);
        let mut vars = FactoryVars::default();
        let mut frame = self.top.as_ref();
        while let Some(current) = frame
            && Some(Arc::as_ptr(current)) != stop
        {
            for (name, var) in &current.vars {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    vars.values.entry(name.clone())
                {
                    entry.insert(var.value.clone());
                    if var.channels != Self::implicit_channels(name) {
                        vars.channels
                            .insert(name.clone(), Value::from(var.channels));
                    }
                }
            }
            frame = current.parent.as_ref();
        }
        vars
    }
}

/// `key` with every `$name` in it replaced once by its text; an unset one stays as written.
/// A name runs to the next `@`, `$` or the end, so it may contain dots and spaces.
pub(crate) fn expand_key<'a>(key: &'a str, env: &Env) -> Cow<'a, str> {
    let mut parts = key.split('$');
    let literal = parts.next().unwrap_or_default();
    if literal.len() == key.len() {
        return Cow::Borrowed(key);
    }
    let mut out = literal.to_owned();
    for part in parts {
        let (name, rest) = part.split_at(part.find('@').unwrap_or(part.len()));
        match env.key_text(name) {
            Some(text) => out.push_str(text),
            None => {
                out.push('$');
                out.push_str(name);
            }
        }
        out.push_str(rest);
    }
    Cow::Owned(out)
}

/// Field evaluation: a string starting with `$` reads that variable
/// (a `__string` wrapper yields its `value`, raw text skipping expressions); a
/// string starting with `(` is replaced by its value while it evaluates without
/// runtime bindings. Anything else, or a lookup that finds nothing, stays as written.
pub fn evaluate(value: &Value, env: &Env) -> Value {
    let Value::String(text) = value else {
        return value.clone();
    };
    let mut current = value.clone();
    if let Some(name) = text.strip_prefix('$') {
        let Some(found) = env.get(name) else {
            return value.clone();
        };
        match found {
            Value::Object(wrapper) if wrapper.get("__string") == Some(&Value::Bool(true)) => {
                let raw = wrapper.get("__rawtext") == Some(&Value::Bool(true));
                current = wrapper.get("value").cloned().unwrap_or(Value::Null);
                if raw {
                    return if current.is_null() {
                        value.clone()
                    } else {
                        current
                    };
                }
            }
            found => current = found.clone(),
        }
    }
    // A result that is itself an expression evaluates again.
    for _ in 0..MAX_FOLDS {
        let Value::String(expression) = &current else {
            break;
        };
        if !expression.starts_with('(') {
            break;
        }
        match crate::predicate::eval_scalar(expression, env, &crate::predicate::NoBindings) {
            Some(crate::predicate::Scalar::Json(_)) | None => break,
            Some(result) => current = result.to_json(),
        }
    }
    if current.is_null() {
        value.clone()
    } else {
        current
    }
}

/// How many times a folded expression's result may fold again.
const MAX_FOLDS: usize = 8;

/// A property value as its consumer reads it: strings evaluate, arrays and
/// objects evaluate member by member, and an expression still needing runtime
/// bindings gets its `$vars` written in as operands for the binder.
pub fn substitute(value: &Value, env: &Env, unresolved: &mut Vec<String>) -> Value {
    substitute_within(value, env, unresolved, 0)
}

/// How deep structured variable values are followed into.
const MAX_SUBSTITUTION_DEPTH: usize = 8;

fn substitute_within(
    value: &Value,
    env: &Env,
    unresolved: &mut Vec<String>,
    depth: usize,
) -> Value {
    match value {
        Value::String(text) => {
            let evaluated = evaluate(value, env);
            match &evaluated {
                Value::String(result) if result.starts_with('(') => {
                    Value::String(bind_operands(result, env))
                }
                Value::String(result) if result == text && text.starts_with('$') => {
                    unresolved.push(text[1..].to_owned());
                    evaluated
                }
                Value::Array(_) | Value::Object(_)
                    if text.starts_with('$') && depth < MAX_SUBSTITUTION_DEPTH =>
                {
                    substitute_within(&evaluated, env, unresolved, depth + 1)
                }
                _ => evaluated,
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substitute_within(item, env, unresolved, depth))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), substitute_within(item, env, unresolved, depth)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Write each `$var` operand of a binding expression in as the literal token its
/// value makes: a string quoted (a `#name` stays a binding), numbers and bools
/// spelled out, an unset variable `null`-like `''`. Quoted text is left alone.
fn bind_operands(expression: &str, env: &Env) -> String {
    let bytes = expression.as_bytes();
    let mut out = String::with_capacity(expression.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"') => {
                let end = bytes[i + 1..]
                    .iter()
                    .position(|&byte| byte == quote)
                    .map_or(bytes.len(), |offset| i + 2 + offset);
                out.push_str(&expression[i..end]);
                i = end;
            }
            b'$' => {
                let start = i;
                i += 1;
                while i < bytes.len() && !is_operand_end(bytes[i]) {
                    i += 1;
                }
                let name = &expression[start + 1..i];
                match env.get(name) {
                    Some(value) => out.push_str(&operand_token(value)),
                    None => out.push_str(&expression[start..i]),
                }
            }
            _ => {
                let ch = expression[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

fn is_operand_end(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t'
            | b'\n'
            | b'\r'
            | b'$'
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b'-'
            | b'/'
            | b'<'
            | b'='
            | b'>'
            | b'\''
            | b'"'
    )
}

fn operand_token(value: &Value) -> String {
    match value {
        Value::String(text) if text.starts_with('#') => text.clone(),
        Value::String(text) if !text.contains('\'') => format!("'{text}'"),
        Value::String(text) => format!("\"{text}\""),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match Operand::from_json(value) {
            Operand::Float(real) => float_token(real),
            _ => number.to_string(),
        },
        _ => "''".to_owned(),
    }
}

/// A leading digit parses as an integer prefix, and an exponent sign splits
/// the token. Write a JSON float like `0.5` as `.5` and `12.5` as `.125e2`.
fn float_token(value: f32) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let text = value.abs().to_string();
    if let Some(fraction) = text.strip_prefix("0.") {
        return format!("{sign}.{fraction}");
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    if fraction.is_empty() {
        let digits = whole.trim_end_matches('0');
        if digits.is_empty() {
            return format!("{sign}.0");
        }
        return format!("{sign}.{digits}e{}", whole.len());
    }
    format!("{sign}.{whole}{fraction}e{}", whole.len())
}

#[cfg(test)]
mod tests {
    use super::{Env, evaluate, expand_key, substitute};
    use serde_json::json;
    use std::borrow::Cow;

    #[test]
    fn keys_expand_every_variable_once_and_keep_unset_ones() {
        let mut env = Env::new();
        env.set("ns", json!("common."));
        env.set("name", json!("button"));
        env.set("button.a", json!("dotted"));
        env.set("nested", json!("$name"));
        for (key, expanded) in [
            ("x@$ns$name", "x@common.button"),
            ("$name@ns.$name", "button@ns.button"),
            ("prefix$name", "prefixbutton"),
            ("$button.a@ns.b", "dotted@ns.b"),
            ("$nested", "$name"),
            ("$unset@ns.$name", "$unset@ns.button"),
            ("$@$$name", "$@$button"),
        ] {
            assert_eq!(expand_key(key, &env), expanded, "{key}");
        }
        assert!(matches!(
            expand_key("a@ns.b", &env),
            Cow::Borrowed("a@ns.b")
        ));
    }

    // Keys read strings; only a default of another type is converted.
    #[test]
    fn non_string_variables_follow_the_key_rules() {
        let mut outer = Env::new();
        outer.set("shadowed", json!("outer"));
        let mut env = outer.child();
        env.set("shadowed", json!(3));
        env.set("number", json!(3));
        env.set("flag", json!(true));
        env.set("fallback", json!(3));
        env.set("fallback|default", json!("text"));
        env.set("default_flag|default", json!(false));
        env.set("default_number|default", json!(3));
        for (key, expanded) in [
            ("a$shadowed", "aouter"),
            ("a$number", "a$number"),
            ("a$flag", "a$flag"),
            ("a$fallback", "atext"),
            ("a$default_flag", "afalse"),
            ("a$default_number", "a"),
        ] {
            assert_eq!(expand_key(key, &env), expanded, "{key}");
        }
    }

    #[test]
    fn dotted_controller_variables_resolve_labels_and_button_targets() {
        // Vanilla global resources declares `$button.remove` and `$button.move_left`.
        let mut env = Env::new();
        env.set("button.remove", json!("resourcePack.selected.remove"));
        env.set("button.move_left", json!("button.move_left_global"));
        let mut missing = Vec::new();
        assert_eq!(
            substitute(&json!("$button.remove"), &env, &mut missing),
            json!("resourcePack.selected.remove")
        );
        assert_eq!(
            substitute(&json!("$button.move_left"), &env, &mut missing),
            json!("button.move_left_global")
        );
        assert!(missing.is_empty());
    }

    fn env() -> Env {
        let mut env = Env::new();
        env.set("title_size", json!(["100% - 15px", 10]));
        env.set("name", json!("#title_text"));
        env
    }

    // A child frame shares its parent until it declares; settling drops an empty one.
    #[test]
    fn frames_share_their_parent_until_they_declare() {
        let parent = env();
        let empty = parent.child().settle();
        assert!(std::ptr::eq(
            empty.top.as_deref().unwrap(),
            parent.top.as_deref().unwrap()
        ));
        let mut child = parent.child();
        child.set("name", json!("child"));
        let child = child.settle();
        assert_eq!(child.get("name"), Some(&json!("child")));
        assert_eq!(parent.get("name"), Some(&json!("#title_text")));
        assert_eq!(child.get("title_size"), parent.get("title_size"));
        assert_eq!(child.above(&parent).values.len(), 1);
    }

    // Any concrete value beats every default; among defaults the nearest wins.
    #[test]
    fn concrete_values_beat_defaults_at_any_depth() {
        let mut outer = Env::new();
        outer.set("x", json!("concrete"));
        outer.set("y|default", json!("outer"));
        let mut inner = outer.child();
        inner.set("x|default", json!("fallback"));
        inner.set("y|default", json!("inner"));
        assert_eq!(inner.get("x"), Some(&json!("concrete")));
        assert_eq!(inner.get("y"), Some(&json!("inner")));
        assert_eq!(inner.get("y|default"), Some(&json!("inner")));
        inner.set("z|weird", json!(1));
        assert_eq!(inner.get("z"), None);
    }

    #[test]
    fn exact_reference_preserves_array_type() {
        assert_eq!(
            substitute(&json!("$title_size"), &env(), &mut Vec::new()),
            json!(["100% - 15px", 10])
        );
    }

    #[test]
    fn arithmetic_strings_are_left_symbolic() {
        let out = substitute(&json!("100% - 15px"), &env(), &mut Vec::new());
        assert_eq!(out, json!("100% - 15px"));
    }

    #[test]
    fn unknown_variable_is_reported_and_kept() {
        let mut missing = Vec::new();
        let out = substitute(&json!("$nope"), &env(), &mut missing);
        assert_eq!(out, json!("$nope"));
        assert_eq!(missing, vec!["nope".to_owned()]);
    }

    #[test]
    fn parenthesised_expressions_fold_and_runtime_ones_bind_their_operands() {
        let mut env = Env::new();
        env.set("dropdown_name", json!("custom_dropdown"));
        env.set("selected", json!("#is_selected_slot"));
        env.set("boxes", json!("@mineville/boxes"));
        assert_eq!(
            evaluate(&json!("('#' + $dropdown_name)"), &env),
            json!("#custom_dropdown")
        );
        assert_eq!(evaluate(&json!("(Beta)"), &env), json!("Beta"));
        let runtime = json!("(not #enabled)");
        assert_eq!(substitute(&runtime, &env, &mut Vec::new()), runtime);
        assert_eq!(
            substitute(&json!("(not $selected)"), &env, &mut Vec::new()),
            json!("(not #is_selected_slot)")
        );
        assert_eq!(
            substitute(&json!("(not ((#t - $boxes) = #t))"), &env, &mut Vec::new()),
            json!("(not ((#t - '@mineville/boxes') = #t))")
        );
    }

    // A structured value's nested `$vars` resolve where it is consumed.
    #[test]
    fn a_substituted_value_has_its_own_variables_replaced() {
        let mut env = Env::new();
        env.set(
            "visible_binding",
            json!([{ "binding_type": "view", "source_property_name": "$condition" }]),
        );
        env.set("condition", json!("(#a = '')"));
        let out = substitute(&json!("$visible_binding"), &env, &mut Vec::new());
        assert_eq!(out[0]["source_property_name"], json!("(#a = '')"));
    }
}
