use super::*;

#[test]
fn positional_tokens_index_the_arguments_left_after_sequential_tokens() {
    let arguments = ["fox".into(), "owl".into(), "bee".into()];
    for (template, expected) in [
        ("%s: %1$s / %2$s", "fox: owl / bee"),
        ("%1 / %s / %2", "owl / fox / bee"),
        ("§a%2$s§r / %s / %1$s", "§abee§r / fox / owl"),
        ("%1$s %d %s %1$s", "bee fox owl bee"),
        ("%s:%3$s", "fox:%3"),
        ("%1$s: %%s", "fox: %s"),
        ("%1$s: %.2f", "owl: fox"),
    ] {
        assert_eq!(
            format_translation(template, &arguments),
            expected,
            "{template}"
        );
    }
}

#[test]
fn mixed_numbered_forms_share_the_same_remaining_arguments() {
    let arguments = ["Alex".into(), "41".into()];
    assert_eq!(
        format_translation("hello %s, you hold %2 coins (%%)", &arguments),
        "hello Alex, you hold %2 coins (%)"
    );
    assert_eq!(
        format_translation("%2$s / %1 / %s / %1$s / %2", &arguments),
        "%2 / 41 / Alex / 41 / %2"
    );
}

#[test]
fn positional_lookahead_skips_unreachable_empty_arguments() {
    let prefix = "%2".repeat(MAX_FORMATTED_PREFIX_BYTES + 1);
    let template = prefix
        .chars()
        .chain(std::iter::once_with(|| panic!("read discarded suffix")));
    assert_eq!(
        format_translation_chars(template, &["".into(), "x".into()]),
        "x".repeat(MAX_FORMATTED_PREFIX_BYTES)
    );
}

#[test]
fn empty_substitutions_cannot_exhaust_an_unbounded_stream() {
    let consumed = Cell::new(0);
    let template = "%1".chars().cycle().inspect(|_| {
        consumed.set(consumed.get() + 1);
        assert!(consumed.get() <= 2 * MAX_RAW_TEXT_EXPANSION_BYTES);
    });
    assert_eq!(format_translation_chars(template, &[String::new()]), "");
}

#[test]
fn positional_lookahead_preserves_reachable_empty_arguments() {
    let template = format!("{}%s", "%2".repeat(MAX_FORMATTED_PREFIX_BYTES + 1));
    assert_eq!(
        format_translation(&template, &["a".into(), "x".into(), "".into()]),
        "a"
    );
}

#[test]
fn positional_lookahead_stops_at_the_literal_output_budget() {
    let prefix = format!("%1$s{}", "x".repeat(MAX_FORMATTED_PREFIX_BYTES));
    let template = prefix
        .chars()
        .chain(std::iter::once_with(|| panic!("read discarded suffix")));
    let text = format_translation_chars(template, &["start".into()]);
    assert_eq!(text.len(), MAX_FORMATTED_PREFIX_BYTES);
    assert!(text.starts_with("start"));
}

#[test]
fn positional_lookahead_is_bounded_for_repeated_references() {
    let prefix = "%1$s".repeat(MAX_FORMATTED_PREFIX_BYTES + 1);
    let template = prefix
        .chars()
        .chain(std::iter::once_with(|| panic!("read discarded suffix")));
    assert_eq!(
        format_translation_chars(template, &["x".into()]),
        "x".repeat(MAX_FORMATTED_PREFIX_BYTES)
    );
}

#[test]
fn lazy_template_stops_consumption_at_the_existing_output_budget() {
    let consumed = Cell::new(0);
    let characters = std::iter::repeat_n('a', MAX_FORMATTED_PREFIX_BYTES * 2).inspect(|_| {
        consumed.set(consumed.get() + 1);
    });
    let (formatted, allocations) =
        test_alloc::measure(|| format_translation_chars(characters, &[]));
    assert_eq!(formatted, "a".repeat(MAX_FORMATTED_PREFIX_BYTES));
    assert_eq!(consumed.get(), MAX_FORMATTED_PREFIX_BYTES);
    assert!(allocations.bytes <= MAX_FORMATTED_PREFIX_BYTES * 2);
}

#[test]
fn lazy_template_preserves_substitutions_and_malformed_specifiers() {
    let arguments = ["1.25".into(), "A".into()];
    for (template, expected) in [
        ("%s|%d|%s", "1.25|A|"),
        ("%2$s/%1$d/%9$s/%1$x/%12", "A/1.25/%9/1.25x/1.252"),
        ("%.2f", "1.25"),
        ("%.2x|%.2|%.f|%.x|%.%s", "%.2x|%.2|%.f|%.x|%.1.25"),
        ("%%|%|%0|%🌍", "%|%|%0|%🌍"),
    ] {
        // Each scalar may come from a different localization chunk.
        let mut scalars = template.chars();
        let characters = std::iter::from_fn(move || scalars.next());
        assert_eq!(
            format_translation_chars(characters, &arguments),
            expected,
            "{template:?}"
        );
    }
}

#[test]
fn repeated_translation_argument_has_a_bounded_intermediate_prefix() {
    let template = "%1".repeat(128);
    let argument = "a".repeat(MAX_RAW_TEXT_OUTPUT_BYTES);
    let formatted = format_translation(&template, &[argument]);
    assert!(formatted.len() <= MAX_RAW_TEXT_OUTPUT_BYTES + 4);
    assert_eq!(
        &formatted[..MAX_RAW_TEXT_OUTPUT_BYTES],
        "a".repeat(MAX_RAW_TEXT_OUTPUT_BYTES)
    );
}

#[test]
fn formatted_prefix_retention_is_bounded_and_stops_after_truncation() {
    let mut prefix = TranslationPrefix::new(0, MAX_FORMATTED_PREFIX_BYTES);
    for _ in 0..(MAX_FORMATTED_PREFIX_BYTES + 32) {
        prefix.push('a');
        // Observed String capacity is not a physical allocator/RSS guarantee.
        assert!(prefix.text.capacity() <= MAX_FORMATTED_PREFIX_BYTES);
    }
    assert_eq!(prefix.text.len(), MAX_FORMATTED_PREFIX_BYTES);
    prefix.push_str("Z");
    assert_eq!(prefix.text.len(), MAX_FORMATTED_PREFIX_BYTES);
}

#[test]
fn formatted_prefix_seals_at_the_first_omitted_scalar() {
    for scalar in ["é", "世", "🌍"] {
        for remaining in 0..scalar.len() {
            let initial = "a".repeat(MAX_FORMATTED_PREFIX_BYTES - remaining);
            let template = format!("{initial}{scalar}Z");
            assert_eq!(format_translation(&template, &[]), initial);
        }
    }
}

#[test]
fn finite_fixed_precision_uses_the_same_standard_formatting() {
    let values = [
        f64::MAX,
        -f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        -f64::from_bits(1),
        0.0,
        -0.0,
        9.9999999999,
        -9.9999999999,
        1.5,
        2.5,
    ];
    for precision in 0..=9 {
        for value in values {
            let expected = format!("{value:.precision$}");
            assert!(expected.len() <= MAX_FIXED_FLOAT_BYTES);
            assert_eq!(
                format_translation(&format!("%.{precision}f"), &[value.to_string()]),
                expected
            );
        }
        for argument in ["NaN", "inf", "-inf", "not a number"] {
            assert_eq!(
                format_translation(&format!("%.{precision}f"), &[argument.into()]),
                argument
            );
        }
    }
}

#[test]
fn fixed_float_buffer_refuses_overflow_without_mutating_its_prefix() {
    use std::fmt::Write as _;
    let mut number = FixedFloatText::default();
    number
        .write_str(&"a".repeat(MAX_FIXED_FLOAT_BYTES))
        .unwrap();
    assert!(number.write_str("b").is_err());
    assert_eq!(number.as_str().len(), MAX_FIXED_FLOAT_BYTES);
    assert_eq!(number.as_str(), "a".repeat(MAX_FIXED_FLOAT_BYTES));
}
