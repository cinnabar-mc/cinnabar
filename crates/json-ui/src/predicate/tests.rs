use std::collections::BTreeMap;

use serde_json::json;

use super::{
    Bindings, MAX_BYTES, MAX_NESTING, Scalar, eval, eval_bool, eval_rewritten, eval_scalar,
};
use crate::env::{Env, substitute};

struct Map(BTreeMap<String, Scalar>);

impl Bindings for Map {
    fn get(&self, name: &str) -> Option<Scalar> {
        self.0.get(name).cloned()
    }
}

fn bindings(entries: &[(&str, Scalar)]) -> Map {
    Map(entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect())
}

fn env() -> Env {
    let mut env = Env::new();
    env.set("desktop_screen", json!(true));
    env.set("pocket_screen", json!(false));
    env.set("use_custom_title_control", json!(false));
    env.set("show_close_button", json!(true));
    env.set("banner_text_binding_name", json!(""));
    env
}

/// The audit's fixture bag.
fn bag() -> Map {
    bindings(&[
        ("#a", Scalar::Int(2)),
        ("#b", Scalar::Int(3)),
        ("#x", Scalar::Text("hello".into())),
        ("#custom:flag", Scalar::Bool(true)),
    ])
}

fn value(expression: &str) -> Option<Scalar> {
    eval_scalar(expression, &env(), &bag())
}

fn text(value: &str) -> Option<Scalar> {
    Some(Scalar::Text(value.into()))
}

#[test]
fn surplus_closing_groups_preserve_following_operators() {
    assert_eq!(value("(true))"), Some(Scalar::Bool(true)));
    assert_eq!(value("(false)))  "), Some(Scalar::Bool(false)));
    assert_eq!(value("(true)) and false"), Some(Scalar::Bool(false)));
    assert_eq!(value("(false)) or true"), Some(Scalar::Bool(true)));
    assert_eq!(value("(true)) (false)"), Some(Scalar::Json(json!(null))));
    for expression in [")", ") (true)"] {
        assert_eq!(value(expression), None, "{expression}");
    }
    assert_eq!(value("((true"), Some(Scalar::Bool(true)));
    assert_eq!(value("(true +)"), Some(Scalar::Json(json!(null))));
}

#[test]
fn completed_marker_group_keeps_the_following_visibility_condition() {
    let mut env = Env::new();
    env.set("marker", json!("@modal"));
    let expression = "(not ((#title - $marker) = #title))) and ((#title - '@hidden') = #title))";
    for (title, expected) in [
        ("Ordinary title", false),
        ("@modalRound finished", true),
        ("@modal@hiddenRound finished", false),
    ] {
        let scope = bindings(&[("#title", Scalar::Text(title.into()))]);
        assert_eq!(
            eval_bool(expression, &env, &scope),
            Some(expected),
            "{title}"
        );
    }
}

#[test]
fn surplus_closing_token_obeys_its_delimiter_and_eof_boundaries() {
    for (expression, expected) in [
        ("(true))", Scalar::Bool(true)),
        ("(true)) ", Scalar::Bool(true)),
        ("(true))discarded", Scalar::Json(json!(null))),
        ("(true))discarded ", Scalar::Bool(true)),
        ("(true))discarded and false", Scalar::Bool(false)),
        ("(true))and false", Scalar::Json(json!(null))),
        ("(false))or true", Scalar::Json(json!(null))),
        ("(true))and(false)", Scalar::Json(json!(null))),
        ("(true))discarded$desktop_screen", Scalar::Json(json!(null))),
        ("(true))discarded+#b", Scalar::Int(4)),
        ("((true))discarded) and false", Scalar::Bool(false)),
    ] {
        assert_eq!(value(expression), Some(expected), "{expression}");
    }
}

// A variable holding an expression evaluates it; a self-reference stays undecidable.
#[test]
fn expression_variables_evaluate() {
    let mut env = Env::new();
    env.set("a", json!(false));
    env.set("b", json!(true));
    env.set("both", json!("($a and $b)"));
    env.set("loop", json!("(not $loop)"));
    assert_eq!(eval("(not $both)", &env), Some(true));
    assert_eq!(eval("$loop", &env), None);
    assert_eq!(eval("($a = '')", &env), Some(true));
}

#[test]
fn predicates_over_variables() {
    assert_eq!(eval("(not $use_custom_title_control)", &env()), Some(true));
    assert_eq!(eval("$use_custom_title_control", &env()), Some(false));
    assert_eq!(eval("(not $show_close_button)", &env()), Some(false));
    assert_eq!(
        eval("$desktop_screen and (not $pocket_screen)", &env()),
        Some(true)
    );
    assert_eq!(
        eval("($pocket_screen or $desktop_screen)", &env()),
        Some(true)
    );
    assert_eq!(eval("($banner_text_binding_name = '')", &env()), Some(true));
}

// An unbound `$var` is null as in vanilla; with no bag a `#name`
// is undecidable.
#[test]
fn unbound_variable_is_null_and_bagless_binding_undecidable() {
    assert_eq!(eval("$never_set", &env()), Some(false));
    assert_eq!(eval("(not $never_set)", &env()), Some(true));
    assert_eq!(
        eval("($desktop_screen and $never_set)", &env()),
        Some(false)
    );
    assert_eq!(eval("($never_set = '')", &env()), Some(true));
    assert_eq!(eval("($never_set = 0)", &env()), Some(true));
    assert_eq!(eval("(not #visible)", &env()), None);
}

// A property missing from the bag reads null, never undecidable.
#[test]
fn missing_property_reads_null() {
    let scope = bindings(&[("#other", Scalar::Bool(true))]);
    assert_eq!(
        eval_bool("(not (#texture = ''))", &env(), &scope),
        Some(false)
    );
    assert_eq!(
        eval_scalar("#texture", &env(), &scope),
        Some(Scalar::Json(json!(null)))
    );
}

#[test]
fn view_binding_drives_visibility() {
    let present = bindings(&[("#texture", Scalar::Text("textures/x".into()))]);
    let empty = bindings(&[("#texture", Scalar::Text(String::new()))]);
    let loading = bindings(&[("#texture", Scalar::Text("loading".into()))]);
    let expr = "(not ((#texture = '') or (#texture = 'loading')))";
    assert_eq!(eval_bool(expr, &env(), &present), Some(true));
    assert_eq!(eval_bool(expr, &env(), &empty), Some(false));
    assert_eq!(eval_bool(expr, &env(), &loading), Some(false));
}

#[test]
fn string_subtraction_detects_and_strips_markers() {
    let scope = bindings(&[("#t", Scalar::Text("@mineville/boxes:Spirit Bundle".into()))]);
    let strip = eval_scalar("(#t - '@mineville/boxes' - ':')", &env(), &scope);
    assert_eq!(strip, text("Spirit Bundle"));
    let found = "(not ((#t - '@mineville/boxes') = #t))";
    assert_eq!(eval_bool(found, &env(), &scope), Some(true));
    let absent = "(not ((#t - '§j' - '§z') = #t))";
    assert_eq!(eval_bool(absent, &env(), &scope), Some(false));
}

// E01, E12, E13, E24, E25: grouping, one and/or level, binary precedence,
// division by zero keeping the left side, integer text.
#[test]
fn precedence_and_numeric_basics() {
    let scope = bindings(&[("#n", Scalar::Num(7.0))]);
    let eval = |expression| eval_scalar(expression, &env(), &scope);
    assert_eq!(eval("(#n - 1) * 2 + 3"), Some(Scalar::Num(15.0)));
    assert_eq!(eval("true or false and false"), Some(Scalar::Bool(false)));
    assert_eq!(eval("-2 + #n"), Some(Scalar::Num(5.0)));
    assert_eq!(eval("#n / 0"), Some(Scalar::Num(7.0)));
    assert_eq!(value("('v' + 12)"), text("v12"));
    assert_eq!(value("(#a + #b)"), Some(Scalar::Int(5)));
}

// E06, E17: int32 and float32 literal types; integer division; a literal parses
// its leading integer as `strtol` does.
#[test]
fn numeric_types_follow_int32_and_float32() {
    assert_eq!(value("(5 / 2)"), Some(Scalar::Int(2)));
    assert_eq!(value("(5 / .5)"), Some(Scalar::Num(10.0)));
    assert_eq!(value("(1.5)"), Some(Scalar::Int(1)));
    assert_eq!(value("100%"), Some(Scalar::Int(100)));
    assert_eq!(value("(2147483647 + 1)"), Some(Scalar::Int(-2147483648)));
}

// A decimal with a leading digit types as its integer prefix (`0.01` is int 0);
// only `.01` is a float. Int-by-int arithmetic, division included, stays integral.
#[test]
fn leading_digit_decimals_read_their_integer_prefix() {
    let scope = bindings(&[("#f", Scalar::Num(250.0)), ("#i", Scalar::Int(7))]);
    let eval = |expression| eval_scalar(expression, &env(), &scope);
    assert_eq!(eval("(#f * 0.01)"), Some(Scalar::Num(0.0)));
    assert_eq!(eval("(#f * .01)"), Some(Scalar::Num(2.5)));
    assert_eq!(eval("(#i * 0.5)"), Some(Scalar::Int(0)));
    assert_eq!(eval("(#i * 1.0)"), Some(Scalar::Int(7)));
    assert_eq!(eval("(#i / 2)"), Some(Scalar::Int(3)));
    assert_eq!(eval("(#i / 2.0)"), Some(Scalar::Int(3)));
    assert_eq!(eval("(#i / .5)"), Some(Scalar::Num(14.0)));
    assert_eq!(eval("(#f / 8)"), Some(Scalar::Num(31.25)));
    assert_eq!(value("(10.25)"), Some(Scalar::Int(10)));
    assert_eq!(value("(-0.5)"), Some(Scalar::Int(0)));
    assert_eq!(value("(-1.5)"), Some(Scalar::Int(-1)));
    assert_eq!(value("(-.25)"), Some(Scalar::Num(-0.25)));
}

// A control's variables are substituted before its property bag is available.
#[test]
fn deferred_bindings_keep_json_number_types() {
    let scope = bindings(&[("#count", Scalar::Int(7))]);
    for (scale, expression, expected) in [
        (json!(0.5), "(#count * $scale)", Scalar::Num(3.5)),
        (json!(-0.25), "(#count - $scale)", Scalar::Num(7.25)),
        (json!(12.5), "(#count * $scale)", Scalar::Num(87.5)),
        (json!(2.0), "(#count / $scale)", Scalar::Num(3.5)),
        (json!(2), "(#count / $scale)", Scalar::Int(3)),
        (
            json!(1e-7),
            "(#count * $scale)",
            Scalar::Num(f64::from(7.0 * 1e-7_f32)),
        ),
    ] {
        let mut vars = Env::new();
        vars.set("scale", scale);
        let deferred = substitute(&json!(expression), &vars, &mut Vec::new());
        let text = deferred.as_str().expect("still needs #count");
        let direct = eval_scalar(expression, &vars, &scope);
        assert_eq!(direct, Some(expected));
        assert_eq!(eval_scalar(text, &Env::new(), &scope), direct, "{text}");
    }
}

#[test]
fn repeated_large_floats_stay_within_the_binding_byte_budget() {
    let mut vars = Env::new();
    vars.set("scale", json!(2147483648.0));
    let expression = format!("(#n{})", "+$scale".repeat(4700));
    let value = substitute(&json!(expression), &vars, &mut Vec::new());
    let deferred = value.as_str().unwrap();
    assert!(deferred.len() <= MAX_BYTES);
    let scope = bindings(&[("#n", Scalar::Int(0))]);
    let direct = eval_scalar(&expression, &vars, &scope);
    assert!(direct.is_some());
    assert_eq!(eval_scalar(deferred, &Env::new(), &scope), direct);
}

// E14: numeric comparison is float32.
#[test]
fn numeric_comparison_is_float32() {
    assert_eq!(value("(16777216 = 16777217)"), Some(Scalar::Bool(true)));
    assert_eq!(value("(2 < 3)"), Some(Scalar::Bool(true)));
    assert_eq!(value("('b' > 'a')"), Some(Scalar::Bool(true)));
}

// E11: logical operators read JSON truthiness.
#[test]
fn logical_operators_use_json_truthiness() {
    assert_eq!(value("('abc' and true)"), Some(Scalar::Bool(true)));
    assert_eq!(value("(not 'false')"), Some(Scalar::Bool(false)));
    assert_eq!(value("(not '')"), Some(Scalar::Bool(true)));
}

// E15, E16: mixed-type equality and ordering.
#[test]
fn mixed_type_comparisons() {
    assert_eq!(value("('2' = 2)"), Some(Scalar::Bool(false)));
    assert_eq!(value("(true = 'true')"), Some(Scalar::Bool(false)));
    assert_eq!(value("('' = 0)"), Some(Scalar::Bool(true)));
    assert_eq!(value("(true = 1)"), Some(Scalar::Bool(true)));
    assert_eq!(value("(true < 2)"), Some(Scalar::Bool(true)));
    assert_eq!(value("('a' > false)"), Some(Scalar::Bool(true)));
}

// E08, E10: prefix operators reduce as soon as their operand arrives.
#[test]
fn prefix_operators_bind_tightest() {
    assert_eq!(value("(not 1 < 2)"), Some(Scalar::Bool(true)));
    assert_eq!(value("(-#a)"), Some(Scalar::Int(-2)));
    assert_eq!(value("(+2)"), Some(Scalar::Int(2)));
    assert_eq!(value("(-(1 + 2))"), Some(Scalar::Int(-3)));
    assert_eq!(value("(-.5)"), Some(Scalar::Num(-0.5)));
    assert_eq!(value("(1 - -2)"), Some(Scalar::Int(3)));
}

// E18: bools add as integers.
#[test]
fn boolean_arithmetic_is_integral() {
    assert_eq!(value("(true + true)"), Some(Scalar::Int(2)));
}

// E03, E07: double quotes and case-insensitive bool words.
#[test]
fn literal_spellings() {
    assert_eq!(value("(\"ab\" + \"cd\")"), text("abcd"));
    assert_eq!(value("(not TRUE)"), Some(Scalar::Bool(false)));
    assert_eq!(value("(not yes)"), Some(Scalar::Bool(false)));
    assert_eq!(value("(No)"), Some(Scalar::Bool(false)));
}

// E19-E23: string operators, float text reading empty, full reparse.
#[test]
fn string_operators_follow_the_vanilla_rules() {
    assert_eq!(value("('v=' + 1.5)"), text("v=1"));
    assert_eq!(value("('v=' + .5)"), text("v="));
    assert_eq!(value("(('x-1' - 'x') = -1)"), Some(Scalar::Bool(true)));
    assert_eq!(value("('ye' + 's')"), Some(Scalar::Bool(true)));
    assert_eq!(value("('#' + 'x')"), text("hello"));
    assert_eq!(value("(('aaa' / 'a') / 2)"), Some(Scalar::Int(1)));
    assert_eq!(value("(2 * 'abc')"), Some(Scalar::Int(2)));
    assert_eq!(value("('%.2s' * 'éé')"), text("é"));
    assert_eq!(value("('%.3s' * 'abcdef')"), text("abc"));
    assert_eq!(value("('a-b-a' / 'a')"), Some(Scalar::Int(2)));
    assert_eq!(value("('x12' - 'x')"), Some(Scalar::Int(12)));
    assert_eq!(value("('ab' - 3)"), text("ab"));
    assert_eq!(value("('abc' * 'xyz')"), text("xyz"));
}

// E05: any non-delimiter byte belongs to a property token.
#[test]
fn property_alphabet_includes_punctuation() {
    assert_eq!(value("(#custom:flag)"), Some(Scalar::Bool(true)));
    let scope = bindings(&[("#naïve", Scalar::Int(1))]);
    assert_eq!(
        eval_scalar("(#naïve + 1)", &env(), &scope),
        Some(Scalar::Int(2))
    );
}

// E27: `<=` is two operators, an ill-formed expression that reads null.
#[test]
fn no_combined_comparison_operators() {
    assert_eq!(value("(1 <= 2)"), Some(Scalar::Json(json!(null))));
}

// E26: nesting well past 64 still evaluates; server-supplied depth stays bounded.
#[test]
fn nesting_bounds() {
    let deep = format!("{}true{}", "(".repeat(65), ")".repeat(65));
    assert_eq!(eval(&deep, &env()), Some(true));
    let nots = format!("{}true", "not ".repeat(10_000));
    assert_eq!(eval(&nots, &env()), Some(true));
    let parens = format!("{}true{}", "(".repeat(20_000), ")".repeat(20_000));
    assert_eq!(eval(&parens, &env()), None);
    let within = MAX_NESTING - 1;
    let parens = format!("{}true{}", "(".repeat(within), ")".repeat(within));
    assert_eq!(eval(&parens, &env()), Some(true));
    let long = format!("'{}' = ''", "x".repeat(MAX_BYTES + 1));
    assert_eq!(eval(&long, &env()), None);
}

// A quoted `$` stays text.
#[test]
fn quoted_dollar_is_literal() {
    assert_eq!(value("('$5' + '!')"), text("$5!"));
}

// A global binding's expression reads the property it writes.
#[test]
fn rewritten_expression_reads_the_target() {
    let scope = bindings(&[("#visible", Scalar::Bool(true))]);
    let result = eval_rewritten("(not #x)", 1, "#visible", &env(), &scope);
    assert_eq!(result, Some(Scalar::Bool(false)));
    let both = eval_rewritten(
        "(#a and #b)",
        1,
        "#t",
        &env(),
        &bindings(&[("#t", Scalar::Bool(true))]),
    );
    assert_eq!(both, Some(Scalar::Bool(false)));
}

#[test]
fn review_oversized_expression_is_never_retained_in_the_parse_cache() {
    let expression = "x".repeat(MAX_BYTES + 1);
    assert!(super::parsed(&expression).is_none());
    super::CACHE.with(|cache| assert!(!cache.borrow().contains_key(&expression)));
}

/// Packs written against JavaScript-style logical operators use `&&` and `||`
/// for the same `and` and `or` tokens.
#[test]
fn symbolic_logical_operators_alias_and_or() {
    assert_eq!(value("(true && false)"), Some(Scalar::Bool(false)));
    assert_eq!(value("(false || true)"), Some(Scalar::Bool(true)));
    assert_eq!(value("(true && true)"), Some(Scalar::Bool(true)));
    assert_eq!(value("(false || false)"), Some(Scalar::Bool(false)));
    assert_eq!(value("true || false && false"), Some(Scalar::Bool(false)));
    let scope = bindings(&[("#s", Scalar::Text("java_pvp.lddXYZ".into()))]);
    let cooldown = "(('%.9s' * #s) = 'java_pvp.') && ((('%.12s' * #s) - ('%.11s' * #s)) = 'd')";
    assert_eq!(eval_bool(cooldown, &env(), &scope), Some(true));
    let wrong_mode = bindings(&[("#s", Scalar::Text("java_pvp.ldhXYZ".into()))]);
    assert_eq!(eval_bool(cooldown, &env(), &wrong_mode), Some(false));
    let other_prefix = bindings(&[("#s", Scalar::Text("other.lddXYZ".into()))]);
    assert_eq!(eval_bool(cooldown, &env(), &other_prefix), Some(false));
    assert_eq!(value("(true & false)"), Some(Scalar::Json(json!(null))));
}
